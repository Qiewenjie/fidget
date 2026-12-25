//! Perception: the pet occasionally sees the screen, or a file dropped
//! on it, and says something about it.
//!
//! Four triggers, one delivery path. A background thread peeks at the
//! screen every 12–30 minutes during the day (Windows only, gated by
//! the `screen_peek` setting); a foreground-window watcher greets a
//! newly opened known app (same setting); Ctrl+Alt+A opens a region
//! selection on demand; and
//! the app drops `perception-inbox-*.json` request files into the data
//! directory for drag-and-drop and its own peek button. Every trigger
//! dials the bridge with an image (or text, for dropped text files),
//! then speaks the reply as an inbound `agent_message_chunk` outside
//! any turn.
//!
//! That inbound chunk makes the app wake the Director, which sends a
//! proactive `session/prompt` back here. Answering that prompt by
//! dialing the bridge again would make Muse speak twice, so the reply
//! is cached and the prompt handler in `lib.rs` replays the cache
//! instead (see `Shared::take_cached_reply`).
//!
//! All bridge dials — prompt turns and perception alike — share one
//! lock, so the side chat never sees two requests at once. Peeking is
//! the only trigger that yields: if a turn is in flight it defers two
//! minutes rather than queueing a stale screenshot behind a long task.
//! Manual triggers queue; the person asked, so they wait their turn.

use crate::imaging::{prepare_image, BridgeImage};
use crate::{ask_bridge, inbound_chunk, lock_bridge, Pending, Shared};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Perception dials wait at most this long, whatever the turn wait is:
/// a peek that takes longer than two minutes is answering a screen
/// that no longer exists.
const PERCEPTION_WAIT_CAP_SECS: u64 = 120;

/// How long a peek defers when a prompt turn is in flight.
#[cfg(windows)]
const PEEK_DEFER: Duration = Duration::from_secs(120);

/// Dropped text files are read up to this many bytes.
const MAX_DROP_TEXT_BYTES: usize = 64 * 1024;

// Perception prompts read as plain events in her own voice: no reply
// contract, no behavior tag to report — the adapter adds a local
// companion action when the reply comes back (see `with_action`).
#[cfg_attr(not(windows), allow(dead_code))]
fn peek_prompt() -> String {
    "【偷看屏幕】这是文杰现在的屏幕截图，你刚偷偷瞄了一眼。看清他在干什么，\
     像桌面小人一样主动搭一句话：一到两句口语俏皮，带一点具体细节。\
     不要念客户姓名电话，不要逐字复述，不要说这是截图，不要用 emoji。"
        .to_string()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn manual_peek_prompt(origin: ManualOrigin) -> String {
    let how = match origin {
        ManualOrigin::Inbox => "文杰让你看一眼他现在的屏幕",
    };
    format!("【文杰发来截图】{how}，附图就是他现在的屏幕。")
}

/// Where a manual peek request came from; only the wording differs.
#[derive(Clone, Copy)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum ManualOrigin {
    Inbox,
}

impl ManualOrigin {
    fn label(self) -> &'static str {
        match self {
            ManualOrigin::Inbox => "inbox peek_now",
        }
    }
}

/// Start the perception threads. Needs the data directory: settings,
/// inbox files and the status file all live there, and without it
/// there is nowhere for the app to talk to us. The peek and hotkey
/// threads are Windows-only; the inbox thread runs everywhere, so
/// drag-and-drop works (and is testable) on any platform, while a
/// `peek_now` off Windows just logs that it cannot screenshot.
pub(crate) fn start(shared: Arc<Shared>) {
    if !shared.config.perception {
        eprintln!("muse-acp: perception disabled (MUSE_ACP_PERCEPTION)");
        return;
    }
    let Some(data_dir) = shared.config.data_dir.clone() else {
        eprintln!("muse-acp: perception off, FIDGET_DATA_DIR is not set");
        return;
    };
    {
        let shared = shared.clone();
        let data_dir = data_dir.clone();
        std::thread::spawn(move || inbox_loop(shared, data_dir));
    }
    {
        let shared = shared.clone();
        std::thread::spawn(move || say_loop(shared));
    }
    start_voice_standby(&data_dir);
    #[cfg(windows)]
    {
        let (shared, data_dir) = (shared.clone(), data_dir.clone());
        std::thread::spawn(move || win::hotkey_loop(shared, data_dir));
    }
    #[cfg(windows)]
    {
        let (shared, data_dir) = (shared.clone(), data_dir.clone());
        std::thread::spawn(move || peek_loop(shared, data_dir));
    }
    #[cfg(windows)]
    std::thread::spawn(move || app_awareness_loop(shared, data_dir));
}

/// Dial the bridge for one perception trigger and speak the reply.
/// The caller holds the bridge lock. Failures only log: nobody is
/// waiting on a turn, so there is no one to hand an error to, and a
/// peek that fails must never take the adapter down with it.
fn dial_and_deliver(shared: &Shared, label: &str, message: &str, image: Option<&BridgeImage>) {
    // Cold start: no ACP session opened yet (Fidget opens them lazily
    // on the first prompt). Address `muse-1`, the id the first
    // `session/new` will mint, instead of skipping — the bridge
    // session is configured all along, and skipping here is what made
    // perception silently dead after every restart until first chat.
    let session_id = shared.session().unwrap_or_else(|| "muse-1".to_string());
    let mut config = (*shared.config).clone();
    config.wait_secs = config.wait_secs.min(PERCEPTION_WAIT_CAP_SECS);
    eprintln!(
        "muse-acp: {label} dialing bridge{}",
        match image {
            Some(image) => format!(" with image ({} base64 chars)", image.data_base64.len()),
            None => String::new(),
        }
    );
    match ask_bridge(&config, message, image, &Pending::new()) {
        Ok(reply) => {
            eprintln!(
                "muse-acp: {label} reply {} chars, delivering inbound",
                reply.chars().count()
            );
            inbound_chunk(&shared.out, &session_id, &reply);
            shared.cache_reply(&reply);
        }
        Err(why) => eprintln!("muse-acp: {label} failed: {why}"),
    }
}

/// A manual peek (hotkey or the app's button): queue for the bridge
/// lock like any other dial, screenshot once we hold it so the picture
/// is current, and ignore extra presses while one is already queued —
/// mashing the hotkey should not stack up five screenshots.
pub(crate) fn manual_peek(shared: &Arc<Shared>, origin: ManualOrigin) {
    #[cfg(not(windows))]
    {
        let _ = shared;
        eprintln!(
            "muse-acp: {} ignored, screenshots are Windows-only",
            origin.label()
        );
    }
    #[cfg(windows)]
    {
        if shared.manual_peek_busy.swap(true, Ordering::SeqCst) {
            eprintln!(
                "muse-acp: {} ignored, a peek is already queued",
                origin.label()
            );
            return;
        }
        let shared = shared.clone();
        std::thread::spawn(move || {
            let _guard = lock_bridge(&shared, None);
            match win::screenshot() {
                Ok(image) => dial_and_deliver(
                    &shared,
                    origin.label(),
                    &manual_peek_prompt(origin),
                    Some(&image),
                ),
                Err(why) => eprintln!("muse-acp: {} screenshot failed: {why}", origin.label()),
            }
            shared.manual_peek_busy.store(false, Ordering::SeqCst);
        });
    }
}

/// Ctrl+Alt+A: freeze the screen, let the person drag a region and
/// confirm (the old pet's Flameshot flow), then send just that region
/// with their optional note. Runs the modal selection on the hotkey
/// thread; the bridge dial spawns so the hotkey loop is free again
/// while she answers. Extra presses while selecting or dialing are
/// ignored, same as manual peeks.
#[cfg(windows)]
pub(crate) fn hotkey_select(shared: &Arc<Shared>) {
    use crate::imaging::prepare_rgb;
    use crate::selection::{capture_frame, crop_bgra_to_rgb, select_region, selection_prompt};
    if shared.manual_peek_busy.swap(true, Ordering::SeqCst) {
        eprintln!("muse-acp: hotkey ignored, a peek/selection is already in flight");
        return;
    }
    let outcome = (|| -> Option<(crate::imaging::BridgeImage, String)> {
        let frame = match capture_frame() {
            Ok(frame) => frame,
            Err(why) => {
                eprintln!("muse-acp: selection capture failed: {why}");
                return None;
            }
        };
        let (region, note) = select_region(&frame)?;
        let rgb = crop_bgra_to_rgb(&frame.bgra, frame.width, frame.height, region)?;
        let image = prepare_rgb(
            region.width() as u32,
            region.height() as u32,
            rgb,
            "selection.jpg",
        )?;
        eprintln!(
            "muse-acp: selection {}x{} confirmed, note {} chars",
            region.width(),
            region.height(),
            note.trim().chars().count()
        );
        Some((image, selection_prompt(&note)))
    })();
    match outcome {
        Some((image, prompt)) => {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let _guard = lock_bridge(&shared, None);
                dial_and_deliver(&shared, "selection", &prompt, Some(&image));
                shared.manual_peek_busy.store(false, Ordering::SeqCst);
            });
        }
        None => {
            eprintln!("muse-acp: selection cancelled, nothing sent");
            shared.manual_peek_busy.store(false, Ordering::SeqCst);
        }
    }
}

/// The daytime peek thread (Windows only; see `start`).
#[cfg(windows)]
fn peek_loop(shared: Arc<Shared>, data_dir: PathBuf) {
    let mut rng = seed_rng();
    loop {
        std::thread::sleep(peek_delay(next_rand(&mut rng)));
        // A deferred peek retries in two minutes instead of waiting
        // out a fresh random interval; every other outcome ends the
        // round and the next interval is rolled from scratch.
        while peek_once(&shared, &data_dir) == PeekOutcome::Deferred {
            std::thread::sleep(PEEK_DEFER);
        }
    }
}

#[cfg(windows)]
#[derive(PartialEq, Eq)]
enum PeekOutcome {
    /// Spoke, or skipped this round for a reason that will not clear
    /// in two minutes (night, setting off, locked, screensaver).
    Done,
    /// A prompt turn is in flight; try again shortly.
    Deferred,
}

#[cfg(windows)]
fn peek_once(shared: &Shared, data_dir: &Path) -> PeekOutcome {
    if !in_peek_window(win::local_hour()) || !screen_peek_enabled(data_dir) {
        return PeekOutcome::Done;
    }
    if shared.session().is_none() {
        return PeekOutcome::Done;
    }
    if shared.prompt_in_flight() {
        return PeekOutcome::Deferred;
    }
    // Try, never queue: a peek behind a manual dial or a turn that
    // started a moment ago is a stale screenshot by the time it runs.
    let Some(_guard) = shared.bridge_lock.try_lock().ok() else {
        return PeekOutcome::Deferred;
    };
    if let Some(reason) = win::screen_blocked() {
        eprintln!("muse-acp: peek skipped, {reason}");
        return PeekOutcome::Done;
    }
    match win::screenshot() {
        Ok(image) => dial_and_deliver(shared, "peek", &peek_prompt(), Some(&image)),
        Err(why) => eprintln!("muse-acp: peek screenshot failed: {why}"),
    }
    PeekOutcome::Done
}

/// Apps she greets when they come to the front, the old pet's list.
/// The window title is matched locally and never sent: she hears only
/// the app name.
const KNOWN_APPS: &[&str] = &[
    "链家",
    "微信",
    "Steam",
    "Google Chrome",
    "Microsoft Edge",
    "剪映",
    "Excel",
    "Word",
    "PowerPoint",
    "Visual Studio",
    "网易云音乐",
    "QQ音乐",
    "哔哩哔哩",
    "抖音",
];

#[cfg_attr(not(windows), allow(dead_code))]
fn known_app(title: &str) -> Option<&'static str> {
    let lower = title.to_lowercase();
    KNOWN_APPS
        .iter()
        .find(|app| lower.contains(&app.to_lowercase()))
        .copied()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn app_open_prompt(app: &str) -> String {
    format!(
        "【桌面小人主动搭话】文杰刚打开了「{app}」。用一句话俏皮地跟他搭话，\
         一到两句口语，不要提系统提醒，不要用 emoji。"
    )
}

/// How long a captured app-open may wait for a busy bridge before
/// the greeting would land stale and is dropped instead.
#[cfg_attr(not(windows), allow(dead_code))]
const APP_OPEN_PENDING_TTL: Duration = Duration::from_secs(2 * 60);

#[cfg_attr(not(windows), allow(dead_code))]
fn app_open_pending_expired(age: Duration) -> bool {
    age > APP_OPEN_PENDING_TTL
}

/// Foreground-window watcher, the old pet's app awareness: every 20
/// seconds, a title change landing on a known app earns one line,
/// at most one per 10 minutes, daytime only, under the same
/// `screen_peek` switch as the peek. A busy bridge does not consume
/// the opening: it stays pending and retries each round, expiring
/// after two minutes so a greeting never lands stale behind a long
/// task. No session gate: from a cold start the dial addresses
/// `muse-1` (see `dial_and_deliver`), so opening an app right after
/// a restart greets without waiting for a first chat.
#[cfg(windows)]
fn app_awareness_loop(shared: Arc<Shared>, data_dir: PathBuf) {
    let mut last_title: Option<String> = None;
    let mut last_line: Option<std::time::Instant> = None;
    let mut pending: Option<(&'static str, std::time::Instant)> = None;
    loop {
        std::thread::sleep(Duration::from_secs(20));
        if !in_peek_window(win::local_hour()) || !screen_peek_enabled(&data_dir) {
            pending = None;
            continue;
        }
        let Some(title) = win::foreground_title() else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        // The first title seen is the baseline, not an opening.
        let changed = last_title.as_deref() != Some(title.as_str());
        let first = last_title.is_none();
        last_title = Some(title.clone());
        if changed && !first {
            match known_app(&title) {
                Some(app)
                    if !last_line.is_some_and(|at| at.elapsed() < Duration::from_secs(10 * 60)) =>
                {
                    pending = Some((app, std::time::Instant::now()));
                }
                // Moved on to something else (or still cooling down):
                // a pending greeting for the previous window is stale.
                _ => pending = None,
            }
        }
        let Some((app, captured)) = pending else {
            continue;
        };
        if app_open_pending_expired(captured.elapsed()) {
            eprintln!("muse-acp: app-open {app} dropped, pending too long");
            pending = None;
            continue;
        }
        if shared.prompt_in_flight() {
            continue;
        }
        let Some(_guard) = shared.bridge_lock.try_lock().ok() else {
            continue;
        };
        pending = None;
        last_line = Some(std::time::Instant::now());
        eprintln!("muse-acp: app-open {app}, greeting");
        dial_and_deliver(&shared, "app-open", &app_open_prompt(app), None);
    }
}

/// Daytime only, 09:00–21:00 local. The pet does not watch the screen
/// at night, whatever the machine is doing.
#[cfg_attr(not(windows), allow(dead_code))]
fn in_peek_window(hour: u32) -> bool {
    (9..21).contains(&hour)
}

/// A random 12–30 minute interval from one random draw. Split out so
/// the range is testable without sleeping.
#[cfg_attr(not(windows), allow(dead_code))]
fn peek_delay(draw: u64) -> Duration {
    Duration::from_secs(12 * 60 + draw % (18 * 60 + 1))
}

#[cfg(windows)]
fn seed_rng() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ (std::process::id() as u64) << 32 | 1
}

#[cfg(windows)]
fn next_rand(state: &mut u64) -> u64 {
    // xorshift64*: plenty for picking a sleep interval, no dependency.
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// `screen_peek` in the app's `settings.json`, re-read before every
/// peek so toggling it in settings takes effect without a restart.
/// Missing file, missing field or junk all mean on: the setting is an
/// opt-out, and a settings file we cannot parse is the app's problem
/// to surface, not a reason to silently stop peeking.
#[cfg_attr(not(windows), allow(dead_code))]
fn screen_peek_enabled(data_dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(data_dir.join("settings.json")) else {
        return true;
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|settings| settings.get("screen_peek").and_then(Value::as_bool))
        .unwrap_or(true)
}

/// Record the hotkey registration outcome where the app (and a human
/// reading logs) can see it: `{"hotkey": "ok"}` or
/// `{"hotkey": "conflict: <reason>"}`.
#[cfg_attr(not(windows), allow(dead_code))]
fn write_status(data_dir: &Path, hotkey: &str) {
    let path = data_dir.join("perception-status.json");
    let body = json!({"hotkey": hotkey}).to_string();
    if let Err(why) = std::fs::write(&path, body) {
        eprintln!("muse-acp: cannot write {}: {why}", path.display());
    }
}

/// One request file from the app.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InboxRequest {
    PeekNow,
    Drop { paths: Vec<PathBuf> },
    VoiceToggle,
}

pub(crate) fn parse_inbox(text: &str) -> Result<InboxRequest, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|why| format!("not valid JSON: {why}"))?;
    match value.get("kind").and_then(Value::as_str) {
        Some("peek_now") => Ok(InboxRequest::PeekNow),
        Some("voice_toggle") => Ok(InboxRequest::VoiceToggle),
        Some("drop") => {
            let paths = value
                .get("paths")
                .and_then(Value::as_array)
                .ok_or("drop request has no paths array")?
                .iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect::<Vec<_>>();
            if paths.is_empty() {
                return Err("drop request has no usable paths".to_string());
            }
            Ok(InboxRequest::Drop { paths })
        }
        other => Err(format!("unknown inbox kind: {other:?}")),
    }
}

/// Read and delete every pending inbox file, oldest name first. Files
/// are deleted even when they do not parse: a poison file left behind
/// would be retried every second forever, and the app can always
/// write a fresh one.
pub(crate) fn scan_inbox(data_dir: &Path) -> Vec<Result<InboxRequest, String>> {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("perception-inbox-") && name.ends_with(".json")
                })
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let text =
                std::fs::read_to_string(&path).map_err(|why| format!("{}: {why}", path.display()));
            let _ = std::fs::remove_file(&path);
            text.and_then(|text| parse_inbox(&text))
        })
        .collect()
}

fn inbox_loop(shared: Arc<Shared>, data_dir: PathBuf) {
    loop {
        for request in scan_inbox(&data_dir) {
            match request {
                Ok(InboxRequest::PeekNow) => manual_peek(&shared, ManualOrigin::Inbox),
                // Inline, not spawned: drops queue behind each other
                // and behind turns on the bridge lock, in file order.
                Ok(InboxRequest::Drop { paths }) => handle_drop(&shared, &paths),
                Ok(InboxRequest::VoiceToggle) => voice_toggle(&data_dir),
                Err(why) => eprintln!("muse-acp: inbox request dropped: {why}"),
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Voice call, transitional: the menu toggle lands here and we own
/// the old pet's voice process (`bridge.py voice`, musegadget
/// cmd_voice_call: no wake word, 120s idle hangup, 1800s cap — all
/// inside that process). Her spoken lines come back on the old pet
/// command port as `{"say": ...}` and bubble through `say_loop`;
/// `{"voice_ready": true}` on the same port marks the transport
/// being up, which flips the status file from connecting to on.
/// The call itself lives on the account's main thread, separate from
/// the text side chat; that is the existing arrangement.
///
/// Cold-starting that process on click cost ~42s to connected
/// (2026-12-25, twice): Python start, imports and the first VM
/// fetch through a cold proxy dominate, the Noise handshake is
/// ~2s. So a standby child (`bridge.py voice-standby`) is kept
/// warm: it imports, warms the VM lookup, then waits on stdin
/// without opening the mic or dialing. A click writes one line
/// and it goes straight into cmd_voice_call. After any call ends
/// a fresh standby replaces it. `MUSE_ACP_VOICE_STANDBY=0` opts
/// out and clicks cold-start as before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoicePhase {
    Off,
    Standby,
    Connecting,
    On,
}

static VOICE_CHILD: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);
static VOICE_PHASE: std::sync::Mutex<VoicePhase> = std::sync::Mutex::new(VoicePhase::Off);
static VOICE_DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
static VOICE_CLICKED_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn voice_phase() -> VoicePhase {
    *VOICE_PHASE.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_voice_phase(phase: VoicePhase) {
    *VOICE_PHASE.lock().unwrap_or_else(|e| e.into_inner()) = phase;
}

fn voice_paths() -> (PathBuf, PathBuf) {
    let python = std::env::var_os("MUSE_ACP_VOICE_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(r"D:\Qieziii\Tools\QieziiiDesktopPet\brain\venv\Scripts\pythonw.exe")
        });
    let bridge = std::env::var_os("MUSE_ACP_VOICE_BRIDGE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"D:\Qieziii\Tools\QieziiiDesktopPet\gadget\bridge.py"));
    (python, bridge)
}

fn write_voice_status(data_dir: &Path, state: &str) {
    let path = data_dir.join("voice-status.json");
    let body = json!({"voice": state}).to_string();
    if let Err(why) = std::fs::write(&path, body) {
        eprintln!("muse-acp: cannot write {}: {why}", path.display());
    }
}

fn standby_wanted() -> bool {
    std::env::var("MUSE_ACP_VOICE_STANDBY").map_or(true, |value| value != "0")
}

/// Spawn the voice process, either warm-and-waiting (`standby`) or
/// dialing immediately. Caller holds no locks; on success the child
/// is in VOICE_CHILD, the phase is set, and a watcher owns noticing
/// its exit.
fn spawn_voice(data_dir: &Path, standby: bool) -> bool {
    let (python, bridge) = voice_paths();
    let mut command = std::process::Command::new(&python);
    command
        .arg(&bridge)
        .arg(if standby { "voice-standby" } else { "voice" })
        .stdin(std::process::Stdio::piped());
    if let Some(cwd) = bridge.parent() {
        command.current_dir(cwd);
    }
    match command.spawn() {
        Ok(child) => {
            let pid = child.id();
            eprintln!(
                "muse-acp: voice {} starting (pid {pid})",
                if standby { "standby" } else { "call" }
            );
            *VOICE_CHILD.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
            set_voice_phase(if standby {
                VoicePhase::Standby
            } else {
                VoicePhase::Connecting
            });
            watch_voice_child(data_dir.to_path_buf(), pid);
            true
        }
        Err(why) => {
            eprintln!("muse-acp: voice process failed to start: {why}");
            set_voice_phase(VoicePhase::Off);
            false
        }
    }
}

/// Notice the voice child exiting: a call that ends on its own
/// (idle hangup, cap, crash) flips the status file off so the menu
/// and sprite follow, then a fresh standby warms up for next time.
/// A standby that dies is replaced after a pause, so a bridge.py
/// that crashes on import cannot spin.
fn watch_voice_child(data_dir: PathBuf, pid: u32) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let exited = {
            let mut slot = VOICE_CHILD.lock().unwrap_or_else(|e| e.into_inner());
            match slot.as_mut() {
                // Replaced or hung up from the menu: not ours anymore.
                None => return,
                Some(child) if child.id() != pid => return,
                Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            }
        };
        if !exited {
            continue;
        }
        *VOICE_CHILD.lock().unwrap_or_else(|e| e.into_inner()) = None;
        match voice_phase() {
            VoicePhase::Connecting | VoicePhase::On => {
                set_voice_phase(VoicePhase::Off);
                write_voice_status(&data_dir, "off");
                eprintln!("muse-acp: voice call ended");
                if standby_wanted() {
                    spawn_voice(&data_dir, true);
                }
            }
            VoicePhase::Standby => {
                set_voice_phase(VoicePhase::Off);
                eprintln!("muse-acp: voice standby exited, respawning in 30s");
                std::thread::sleep(Duration::from_secs(30));
                if voice_phase() == VoicePhase::Off && standby_wanted() {
                    spawn_voice(&data_dir, true);
                }
            }
            VoicePhase::Off => {}
        }
        return;
    });
}

/// Warm the standby child at adapter start. The status file is
/// reset to off first: a previous adapter may have died mid-call
/// and left it saying on.
fn start_voice_standby(data_dir: &Path) {
    let _ = VOICE_DATA_DIR.set(data_dir.to_path_buf());
    write_voice_status(data_dir, "off");
    if standby_wanted() && voice_phase() == VoicePhase::Off {
        spawn_voice(data_dir, true);
    }
}

fn voice_toggle(data_dir: &Path) {
    let _ = VOICE_DATA_DIR.set(data_dir.to_path_buf());
    match voice_phase() {
        VoicePhase::Connecting | VoicePhase::On => {
            if let Some(mut child) = VOICE_CHILD.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            set_voice_phase(VoicePhase::Off);
            write_voice_status(data_dir, "off");
            eprintln!("muse-acp: voice call hung up from menu");
            if standby_wanted() {
                spawn_voice(data_dir, true);
            }
        }
        VoicePhase::Standby => {
            *VOICE_CLICKED_AT.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(std::time::Instant::now());
            let signalled = {
                let mut slot = VOICE_CHILD.lock().unwrap_or_else(|e| e.into_inner());
                match slot.as_mut().and_then(|child| child.stdin.as_mut()) {
                    Some(stdin) => {
                        use std::io::Write;
                        stdin.write_all(b"start\n").is_ok() && stdin.flush().is_ok()
                    }
                    None => false,
                }
            };
            if signalled {
                set_voice_phase(VoicePhase::Connecting);
                write_voice_status(data_dir, "connecting");
                eprintln!("muse-acp: voice call starting from standby");
            } else {
                // Standby died under us; cold-start instead of
                // leaving the click unanswered.
                eprintln!("muse-acp: voice standby unreachable, cold-starting");
                if let Some(mut child) =
                    VOICE_CHILD.lock().unwrap_or_else(|e| e.into_inner()).take()
                {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                set_voice_phase(VoicePhase::Off);
                if spawn_voice(data_dir, false) {
                    write_voice_status(data_dir, "connecting");
                } else {
                    write_voice_status(data_dir, "off");
                }
            }
        }
        VoicePhase::Off => {
            *VOICE_CLICKED_AT.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(std::time::Instant::now());
            if spawn_voice(data_dir, false) {
                write_voice_status(data_dir, "connecting");
            } else {
                write_voice_status(data_dir, "off");
            }
        }
    }
}

/// The transport is up (or her first line arrived, which proves
/// it): connecting becomes on, in the status file the app polls.
fn voice_ready() {
    if voice_phase() != VoicePhase::Connecting {
        return;
    }
    set_voice_phase(VoicePhase::On);
    if let Some(data_dir) = VOICE_DATA_DIR.get() {
        write_voice_status(data_dir, "on");
    }
    let waited = VOICE_CLICKED_AT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|at| at.elapsed().as_secs_f64())
        .unwrap_or_default();
    eprintln!("muse-acp: voice call connected ({waited:.1}s after click)");
}

pub(crate) fn parse_voice_ready(line: &str) -> bool {
    serde_json::from_str::<Value>(line.trim())
        .ok()
        .and_then(|value| value.get("voice_ready").and_then(Value::as_bool))
        .unwrap_or(false)
}

/// Her spoken words arrive here from the voice process, one JSON
/// line per utterance, on the old pet's command port. Bubble them
/// like any perception reply (and cache for the Director wake).
fn say_loop(shared: Arc<Shared>) {
    use std::io::{BufRead, BufReader};
    // 18768 is the old pet's command port; a ghost listener can hold
    // it after the old pet exits, so fall back to 18769 (bridge.py
    // tries both).
    let listener = match std::net::TcpListener::bind(("127.0.0.1", 18768))
        .or_else(|_| std::net::TcpListener::bind(("127.0.0.1", 18769)))
    {
        Ok(listener) => listener,
        Err(why) => {
            eprintln!("muse-acp: voice say ports unavailable: {why}");
            return;
        }
    };
    eprintln!(
        "muse-acp: voice say listener on {}",
        listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_default()
    );
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let shared = shared.clone();
        std::thread::spawn(move || {
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_err() {
                return;
            }
            if parse_voice_ready(&line) {
                voice_ready();
                return;
            }
            if let Some(text) = parse_say(&line) {
                // A spoken line proves the transport is up even if
                // the ready signal was lost.
                voice_ready();
                if let Some(session_id) = shared.session() {
                    eprintln!(
                        "muse-acp: voice line {} chars, delivering inbound",
                        text.chars().count()
                    );
                    inbound_chunk(&shared.out, &session_id, &text);
                    shared.cache_reply(&text);
                }
            }
        });
    }
}

pub(crate) fn parse_say(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let text = value.get("say")?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn handle_drop(shared: &Shared, paths: &[PathBuf]) {
    if shared.session().is_none() {
        eprintln!("muse-acp: drop skipped, no session yet");
        return;
    }
    // Read and compress before taking the lock: a big image takes a
    // moment, and a typed turn should not wait behind the encoding.
    let (message, image) = build_drop_message(paths);
    let _guard = lock_bridge(shared, None);
    dial_and_deliver(shared, "drop", &message, image.as_ref());
}

/// The bridge message for dropped files. The first image that decodes
/// rides the `image` field (the bridge takes one); further images and
/// unreadable files are named so Muse can react to the whole drop,
/// and text files are quoted up to 64 KiB each.
pub(crate) fn build_drop_message(paths: &[PathBuf]) -> (String, Option<BridgeImage>) {
    let mut image: Option<BridgeImage> = None;
    let mut parts: Vec<String> = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        match classify(path) {
            DropKind::Image => match std::fs::read(path) {
                Ok(bytes) => match prepare_image(&bytes, &name) {
                    Some(prepared) if image.is_none() => image = Some(prepared),
                    Some(_) => parts.push(format!("【图片 {name}】（还有这张，没能一起发过去）")),
                    None => parts.push(format!("【图片 {name}】（没能读出来）")),
                },
                Err(_) => parts.push(format!("【图片 {name}】（没找到这个文件）")),
            },
            DropKind::Text => match read_text_capped(path) {
                Some((content, truncated)) => {
                    let note = if truncated {
                        "（太长了，只截了前面一部分）"
                    } else {
                        ""
                    };
                    parts.push(format!("【文件 {}】{note}\n{content}", path.display()));
                }
                None => parts.push(format!("【文件 {}】（没找到这个文件）", path.display())),
            },
            DropKind::Other => {
                parts.push(format!(
                    "【文件 {}】（不是图片也不是文本，没法直接打开看）",
                    path.display()
                ));
            }
        }
    }
    let head = if image.is_some() {
        "【文杰发来图片】文杰把图片拖给你看，附图就是。"
    } else {
        "【文杰发来文件】文杰把文件拖给你看，内容在下面。"
    };
    let mut message = head.to_string();
    if !parts.is_empty() {
        message.push('\n');
        message.push_str(&parts.join("\n"));
    }
    (message, image)
}

enum DropKind {
    Image,
    Text,
    Other,
}

fn classify(path: &Path) -> DropKind {
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => DropKind::Image,
        "txt" | "md" | "markdown" | "log" | "json" | "csv" | "toml" | "yaml" | "yml" | "xml"
        | "html" | "htm" | "rs" | "py" | "js" | "ts" | "css" | "ini" | "cfg" | "text" => {
            DropKind::Text
        }
        _ => DropKind::Other,
    }
}

/// Up to 64 KiB of a text file, lossy UTF-8, and whether it was cut.
fn read_text_capped(path: &Path) -> Option<(String, bool)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_DROP_TEXT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let truncated = bytes.len() > MAX_DROP_TEXT_BYTES;
    bytes.truncate(MAX_DROP_TEXT_BYTES);
    Some((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

/// Win32 side: screenshot, screen-state checks, the global hotkey.
/// The only unsafe code in the crate, scoped to this module.
#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use super::write_status;
    use crate::imaging::{prepare_rgb, BridgeImage};
    use crate::Shared;
    use std::path::PathBuf;
    use std::ptr::null_mut;
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC,
        HGDIOBJ, SRCCOPY,
    };
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS, UOI_NAME,
    };
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowTextW, SystemParametersInfoW,
        SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        SPI_GETSCREENSAVERRUNNING, WM_HOTKEY,
    };

    /// Ctrl+Alt+A, chosen because nothing common claims it. If another
    /// app already owns it, registration fails and we say so in the
    /// status file instead of silently having no hotkey.
    const HOTKEY_ID: i32 = 1;
    const VK_A: u32 = 0x41;

    pub fn hotkey_loop(shared: Arc<Shared>, data_dir: PathBuf) {
        // SAFETY: RegisterHotKey with a null window posts WM_HOTKEY to
        // this thread's queue; the modifiers and id are constants.
        let registered = unsafe {
            RegisterHotKey(
                null_mut(),
                HOTKEY_ID,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_A,
            )
        };
        if registered == 0 {
            // SAFETY: GetLastError reads this thread's last error.
            let code = unsafe { GetLastError() };
            let reason = format!("conflict: RegisterHotKey failed, error {code}");
            eprintln!("muse-acp: Ctrl+Alt+A unavailable: {reason}");
            write_status(&data_dir, &reason);
            return;
        }
        write_status(&data_dir, "ok");
        eprintln!("muse-acp: Ctrl+Alt+A registered");
        loop {
            // SAFETY: msg is a plain out-parameter; a null window means
            // this thread's queue, which is where WM_HOTKEY lands.
            let mut msg = unsafe { std::mem::zeroed() };
            let got = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
            if got <= 0 {
                // 0 is WM_QUIT, -1 an error; either way the loop is over.
                eprintln!("muse-acp: hotkey message loop ended ({got})");
                return;
            }
            if msg.message == WM_HOTKEY && msg.wParam as i32 == HOTKEY_ID {
                eprintln!("muse-acp: Ctrl+Alt+A pressed, opening selection");
                super::hotkey_select(&shared);
            }
        }
    }

    /// The foreground window's title, for local matching only. The
    /// caller never sends it anywhere; only a matched app name leaves
    /// this process.
    pub fn foreground_title() -> Option<String> {
        // SAFETY: GetForegroundWindow may return null; GetWindowTextW
        // writes at most the buffer length we pass and reports how
        // many UTF-16 units it wrote.
        unsafe {
            let foreground = GetForegroundWindow();
            if foreground.is_null() {
                return None;
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(foreground, buf.as_mut_ptr(), buf.len() as i32);
            if len <= 0 {
                return None;
            }
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    pub fn local_hour() -> u32 {
        // SAFETY: GetLocalTime fills the SYSTEMTIME out-parameter.
        let mut now = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut now) };
        now.wHour as u32
    }

    /// Why the screen should not be peeked at right now, if it should
    /// not: locked (the input desktop is not the user's) or the
    /// screensaver running. A fullscreen check used to live here; it
    /// read a maximized window as fullscreen on the user's machine
    /// (auto-hide taskbar / DPI), so nearly every peek was skipped.
    /// The old pet had no such gate either.
    pub fn screen_blocked() -> Option<&'static str> {
        if input_desktop_locked() {
            return Some("screen locked");
        }
        // SAFETY: SPI_GETSCREENSAVERRUNNING writes a BOOL through the
        // pointer; `running` outlives the call.
        let mut running: i32 = 0;
        unsafe {
            SystemParametersInfoW(
                SPI_GETSCREENSAVERRUNNING,
                0,
                &mut running as *mut i32 as *mut core::ffi::c_void,
                0,
            );
        }
        if running != 0 {
            return Some("screensaver running");
        }
        None
    }

    fn input_desktop_locked() -> bool {
        // SAFETY: OpenInputDesktop returns a handle we close below, or
        // null when the input desktop is the secure (logon) desktop.
        let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
        if desktop.is_null() {
            return true;
        }
        let mut name = [0u16; 64];
        let mut needed: u32 = 0;
        // SAFETY: name/needed are out-parameters sized as passed.
        let ok = unsafe {
            GetUserObjectInformationW(
                desktop,
                UOI_NAME,
                name.as_mut_ptr() as *mut core::ffi::c_void,
                (name.len() * 2) as u32,
                &mut needed,
            )
        };
        // SAFETY: desktop came from OpenInputDesktop above.
        unsafe { CloseDesktop(desktop) };
        if ok == 0 {
            return true;
        }
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..end]) != "Default"
    }

    /// RAII for the GDI objects a screenshot borrows, so an early
    /// return cannot leak a DC or bitmap into a long-lived process.
    struct Capture {
        screen_dc: HDC,
        mem_dc: HDC,
        bitmap: HBITMAP,
        previous: HGDIOBJ,
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            // SAFETY: every handle came from the matching create/get
            // call in `screenshot`, and is released exactly once here.
            unsafe {
                if !self.previous.is_null() {
                    SelectObject(self.mem_dc, self.previous);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                if !self.mem_dc.is_null() {
                    DeleteDC(self.mem_dc);
                }
                if !self.screen_dc.is_null() {
                    ReleaseDC(null_mut(), self.screen_dc);
                }
            }
        }
    }

    /// The whole virtual screen (all monitors) as a bridge-ready JPEG.
    /// BitBlt with CAPTUREBLT so layered windows are in the picture;
    /// the cursor is not, which is fine.
    pub fn screenshot() -> Result<BridgeImage, String> {
        // SAFETY: GetSystemMetrics takes an index constant and returns
        // a plain integer.
        let (x, y, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        if width <= 0 || height <= 0 {
            return Err(format!("virtual screen is {width}x{height}"));
        }
        // SAFETY: the DC/bitmap chain is the textbook compatible-bitmap
        // capture; handles are checked before use and released by
        // `Capture` on every path out.
        let bgra = unsafe {
            let screen_dc = GetDC(null_mut());
            if screen_dc.is_null() {
                return Err("GetDC failed".to_string());
            }
            let mut capture = Capture {
                screen_dc,
                mem_dc: CreateCompatibleDC(screen_dc),
                bitmap: null_mut(),
                previous: null_mut(),
            };
            if capture.mem_dc.is_null() {
                return Err("CreateCompatibleDC failed".to_string());
            }
            capture.bitmap = CreateCompatibleBitmap(screen_dc, width, height);
            if capture.bitmap.is_null() {
                return Err("CreateCompatibleBitmap failed".to_string());
            }
            capture.previous = SelectObject(capture.mem_dc, capture.bitmap);
            if BitBlt(
                capture.mem_dc,
                0,
                0,
                width,
                height,
                screen_dc,
                x,
                y,
                SRCCOPY | CAPTUREBLT,
            ) == 0
            {
                return Err("BitBlt failed".to_string());
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
            info.bmiHeader.biWidth = width;
            // Negative height: top-down rows, matching image order.
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            // biCompression stays 0 = BI_RGB.
            let mut bgra = vec![0u8; width as usize * height as usize * 4];
            let lines = GetDIBits(
                capture.mem_dc,
                capture.bitmap,
                0,
                height as u32,
                bgra.as_mut_ptr() as *mut core::ffi::c_void,
                &mut info,
                DIB_RGB_COLORS,
            );
            if lines != height {
                return Err(format!("GetDIBits returned {lines} of {height} lines"));
            }
            bgra
        };
        let rgb: Vec<u8> = bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0]])
            .collect();
        prepare_rgb(width as u32, height as u32, rgb, "screen.jpg")
            .ok_or_else(|| "screenshot did not compress".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("muse-acp-perception-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn known_apps_match_titles_case_insensitively() {
        assert_eq!(known_app("链家房源系统 - Google Chrome"), Some("链家"));
        assert_eq!(known_app("微信"), Some("微信"));
        assert_eq!(known_app("STEAM"), Some("Steam"));
        assert_eq!(known_app("报告.docx - Word"), Some("Word"));
        assert_eq!(known_app("记事本"), None);
        assert_eq!(known_app(""), None);
    }

    #[test]
    fn app_open_prompt_names_only_the_app() {
        let prompt = app_open_prompt("链家");
        assert!(prompt.contains("刚打开了「链家」"));
        assert!(!prompt.contains("behavior"));
    }

    #[test]
    fn app_open_pending_expires_after_two_minutes() {
        assert!(!app_open_pending_expired(Duration::ZERO));
        assert!(!app_open_pending_expired(Duration::from_secs(20)));
        assert!(!app_open_pending_expired(APP_OPEN_PENDING_TTL));
        assert!(app_open_pending_expired(
            APP_OPEN_PENDING_TTL + Duration::from_secs(1)
        ));
    }

    #[test]
    fn peek_window_is_daytime_only() {
        assert!(!in_peek_window(0));
        assert!(!in_peek_window(8));
        assert!(in_peek_window(9));
        assert!(in_peek_window(20));
        assert!(!in_peek_window(21));
        assert!(!in_peek_window(23));
    }

    #[test]
    fn peek_delay_stays_between_twelve_and_thirty_minutes() {
        for draw in [0, 1, 42, 1079, 1080, 1081, u64::MAX] {
            let delay = peek_delay(draw);
            assert!(
                (Duration::from_secs(12 * 60)..=Duration::from_secs(30 * 60)).contains(&delay),
                "draw {draw} gave {delay:?}"
            );
        }
        assert_eq!(peek_delay(0), Duration::from_secs(12 * 60));
        assert_eq!(peek_delay(1080), Duration::from_secs(30 * 60));
    }

    #[test]
    fn screen_peek_defaults_on_and_reads_the_setting() {
        let dir = temp_dir("settings");
        assert!(screen_peek_enabled(&dir), "no file means on");
        std::fs::write(dir.join("settings.json"), r#"{"screen_peek": false}"#).unwrap();
        assert!(!screen_peek_enabled(&dir));
        std::fs::write(dir.join("settings.json"), r#"{"screen_peek": true}"#).unwrap();
        assert!(screen_peek_enabled(&dir));
        std::fs::write(dir.join("settings.json"), r#"{"unrelated": 1}"#).unwrap();
        assert!(screen_peek_enabled(&dir), "missing field means on");
        std::fs::write(dir.join("settings.json"), "not json").unwrap();
        assert!(screen_peek_enabled(&dir), "junk means on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_parses_both_kinds_and_rejects_junk() {
        assert_eq!(
            parse_inbox(r#"{"kind":"peek_now"}"#).unwrap(),
            InboxRequest::PeekNow
        );
        assert_eq!(
            parse_inbox(r#"{"kind":"drop","paths":["C:\\a.png","C:\\b.txt"]}"#).unwrap(),
            InboxRequest::Drop {
                paths: vec![PathBuf::from(r"C:\a.png"), PathBuf::from(r"C:\b.txt")]
            }
        );
        assert!(parse_inbox(r#"{"kind":"drop","paths":[]}"#).is_err());
        assert_eq!(
            parse_inbox(r#"{"kind":"voice_toggle"}"#).unwrap(),
            InboxRequest::VoiceToggle
        );
        assert!(parse_inbox(r#"{"kind":"mystery"}"#).is_err());
        assert!(parse_inbox("not json").is_err());
    }

    #[test]
    fn scan_inbox_reads_in_name_order_and_deletes() {
        let dir = temp_dir("inbox");
        std::fs::write(
            dir.join("perception-inbox-b.json"),
            r#"{"kind":"peek_now"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("perception-inbox-a.json"),
            r#"{"kind":"drop","paths":["x.txt"]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("perception-inbox-poison.json"), "junk").unwrap();
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        let requests = scan_inbox(&dir);
        assert_eq!(requests.len(), 3);
        assert!(matches!(requests[0], Ok(InboxRequest::Drop { .. })));
        assert!(matches!(requests[1], Ok(InboxRequest::PeekNow)));
        assert!(requests[2].is_err());
        // Everything consumed, including the poison file; settings stay.
        assert!(scan_inbox(&dir).is_empty());
        assert!(dir.join("settings.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_file_carries_the_hotkey_outcome() {
        let dir = temp_dir("status");
        write_status(&dir, "ok");
        let text = std::fs::read_to_string(dir.join("perception-status.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"hotkey": "ok"})
        );
        write_status(&dir, "conflict: error 1409");
        let text = std::fs::read_to_string(dir.join("perception-status.json")).unwrap();
        assert!(text.contains("conflict: error 1409"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_message_quotes_text_and_names_the_rest() {
        let dir = temp_dir("drop");
        let note = dir.join("note.txt");
        std::fs::write(&note, "hello from a dropped file").unwrap();
        let big = dir.join("big.log");
        std::fs::write(&big, "x".repeat(MAX_DROP_TEXT_BYTES + 10)).unwrap();
        let (message, image) =
            build_drop_message(&[note, big, dir.join("missing.png"), dir.join("archive.zip")]);
        assert!(image.is_none());
        assert!(message.contains("hello from a dropped file"));
        assert!(message.contains("只截了前面一部分"), "truncation is noted");
        assert!(message.contains("missing.png"));
        assert!(message.contains("archive.zip"));
        assert!(!message.contains("behavior:"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn say_lines_parse_and_junk_does_not() {
        assert_eq!(
            parse_say(r#"{"say": "喂，听得到吗"}"#).unwrap(),
            "喂，听得到吗"
        );
        assert!(parse_say(r#"{"say": "  "}"#).is_none());
        assert!(parse_say("not json").is_none());
        assert!(parse_say(r#"{"other": 1}"#).is_none());
        assert!(parse_voice_ready(r#"{"voice_ready": true}"#));
        assert!(!parse_voice_ready(r#"{"say": "喂"}"#));
        assert!(!parse_voice_ready("not json"));
    }

    #[test]
    fn prompts_are_short_and_ask_for_no_behavior() {
        for prompt in [peek_prompt(), manual_peek_prompt(ManualOrigin::Inbox)] {
            assert!(!prompt.contains("behavior:"), "{prompt}");
            assert!(!prompt.contains("隐私"), "{prompt}");
        }
        assert!(peek_prompt().starts_with("【偷看屏幕】"));
        assert!(manual_peek_prompt(ManualOrigin::Inbox).starts_with("【文杰发来截图】"));
    }
}
