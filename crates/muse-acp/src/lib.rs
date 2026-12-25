//! ACP (Agent Client Protocol) adapter for a local Muse gadget bridge.
//!
//! Fidget spawns Harnesses as child processes and speaks ACP JSON-RPC over
//! stdio. The Muse gadget bridge is not an ACP agent: it is a raw TCP socket
//! on the same machine that takes one JSON line
//! (`{"message": ..., "wait": <seconds>, "session_id": ...}`) and answers
//! one JSON line (`{"ok": true, "reply": "..."}`). This crate is the
//! translation layer between the two, so Fidget can attach Muse as a
//! first-class Harness preset (`muse`) with the adapter built into the app
//! binary (`fidget --muse-acp`), the same way `--mcp-stdio` embeds the MCP
//! shim.
//!
//! Configuration never lives in this code. The bridge address defaults to
//! `127.0.0.1:18766`; the side-chat `session_id` is read from
//! `muse-bridge.json` in `FIDGET_DATA_DIR` (or the path in
//! `MUSE_BRIDGE_CONFIG`), and every field can be overridden by environment:
//! `MUSE_BRIDGE_ADDR`, `MUSE_BRIDGE_SESSION`, `MUSE_BRIDGE_WAIT_SECS`.
//!
//! The MCP servers Fidget hands to `session/new` are accepted and
//! ignored, so Fidget's action tools (`play_behavior`, `move`, ...) do
//! not reach Muse through this adapter yet. The character still idles,
//! perches and reacts locally; it just cannot be steered by tool calls
//! from the Muse side.
//!
//! Perception lives in [`perception`]: image attachments on a prompt,
//! a daytime screen peek, Ctrl+Alt+A, and files dropped on the pet all
//! reach the bridge as an `image` field, and the reply is spoken as an
//! inbound chunk outside any turn. `MUSE_ACP_PERCEPTION=0` turns the
//! background threads off.

mod imaging;
mod perception;
mod selection;

use imaging::{decode_base64, prepare_image, BridgeImage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Where the gadget bridge listens when nothing overrides it.
pub const DEFAULT_ADDR: &str = "127.0.0.1:18766";

/// How long one turn may wait on the bridge by default. Long tasks on the
/// Muse side can run for hours and the bridge pushes the reply when it
/// lands, so the default is an hour, not the two minutes a chat reply
/// needs. `muse-bridge.json` (`wait_secs`) or `MUSE_BRIDGE_WAIT_SECS`
/// raises it; Fidget's own turn timeout (`FIDGET_HARNESS_TURN_TIMEOUT`)
/// must be at least this large or Fidget cancels first.
pub const DEFAULT_WAIT_SECS: u64 = 3600;

/// Resolved bridge configuration for one adapter process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub addr: String,
    pub session_id: Option<String>,
    pub wait_secs: u64,
    /// Fidget's data directory (`FIDGET_DATA_DIR`): where perception
    /// reads `settings.json`, watches for inbox files and writes its
    /// status. `None` disables perception; chat still works.
    pub data_dir: Option<PathBuf>,
    /// Background perception threads (peek, hotkey, inbox). On unless
    /// `MUSE_ACP_PERCEPTION` says otherwise.
    pub perception: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            addr: DEFAULT_ADDR.to_string(),
            session_id: None,
            wait_secs: DEFAULT_WAIT_SECS,
            data_dir: None,
            perception: true,
        }
    }
}

impl Config {
    /// Environment wins over the config file, which wins over defaults.
    /// `env` is injected so tests do not touch the process environment.
    pub fn resolve(env: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut config = Self::default();
        if let Some(path) = config_path(env) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(file) = serde_json::from_str::<Value>(&text) {
                    config.apply_file(&file);
                } else {
                    eprintln!(
                        "muse-acp: {} is not valid JSON, ignoring it",
                        path.display()
                    );
                }
            }
        }
        if let Some(addr) = env("MUSE_BRIDGE_ADDR").filter(|v| !v.trim().is_empty()) {
            config.addr = addr.trim().to_string();
        }
        if let Some(session) = env("MUSE_BRIDGE_SESSION").filter(|v| !v.trim().is_empty()) {
            config.session_id = Some(session.trim().to_string());
        }
        if let Some(wait) = env("MUSE_BRIDGE_WAIT_SECS")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v > 0)
        {
            config.wait_secs = wait;
        }
        config.data_dir = env("FIDGET_DATA_DIR")
            .filter(|v| !v.trim().is_empty())
            .map(|dir| PathBuf::from(dir.trim()));
        if let Some(switch) = env("MUSE_ACP_PERCEPTION") {
            config.perception = !matches!(
                switch.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            );
        }
        config
    }

    fn apply_file(&mut self, file: &Value) {
        if let Some(addr) = file.get("addr").and_then(Value::as_str) {
            if !addr.trim().is_empty() {
                self.addr = addr.trim().to_string();
            }
        }
        if let Some(session) = file.get("session_id").and_then(Value::as_str) {
            if !session.trim().is_empty() {
                self.session_id = Some(session.trim().to_string());
            }
        }
        if let Some(wait) = file.get("wait_secs").and_then(Value::as_u64) {
            if wait > 0 {
                self.wait_secs = wait;
            }
        }
    }
}

/// `MUSE_BRIDGE_CONFIG`, else `muse-bridge.json` inside `FIDGET_DATA_DIR`.
/// With neither set there is no file to read; the session id then has to
/// come from the environment or the bridge's own default.
fn config_path(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(path) = env("MUSE_BRIDGE_CONFIG").filter(|v| !v.trim().is_empty()) {
        return Some(PathBuf::from(path.trim()));
    }
    env("FIDGET_DATA_DIR")
        .filter(|v| !v.trim().is_empty())
        .map(|dir| PathBuf::from(dir.trim()).join("muse-bridge.json"))
}

/// One in-flight prompt, so `session/cancel` can reach it. The bridge
/// socket is shut down on cancel: the bridge may keep working server-side,
/// but this turn stops waiting and answers `cancelled`, which is the
/// stopReason Fidget's turn lock waits for after it sends a cancel.
struct Pending {
    cancelled: Arc<AtomicBool>,
    stream: Mutex<Option<TcpStream>>,
}

impl Pending {
    fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            stream: Mutex::new(None),
        }
    }
}

type Out = Arc<Mutex<Box<dyn Write + Send>>>;

/// How long a perception reply stays replayable for the Director wake
/// it triggers. The wake follows the inbound chunk within seconds;
/// three minutes is generous headroom without letting a stale reply
/// answer some later, unrelated proactive prompt.
const PERCEPTION_CACHE_TTL: Duration = Duration::from_secs(180);

/// State shared by the stdio loop, prompt threads and perception
/// threads.
pub(crate) struct Shared {
    pub(crate) out: Out,
    pub(crate) config: Arc<Config>,
    pending: Mutex<HashMap<String, Arc<Pending>>>,
    /// Serializes every bridge dial, prompt turns and perception
    /// alike: the side chat takes one request at a time, and two
    /// in-flight requests would interleave replies.
    pub(crate) bridge_lock: Mutex<()>,
    /// The most recent ACP session, which is where inbound perception
    /// chunks are addressed. Fidget opens sessions lazily (first prompt
    /// or wake), so before that this stays `None` and `session()` falls
    /// back to `muse-1` — the id the first `session/new` will mint —
    /// once `initialize` has landed. Without the fallback a hotkey
    /// press right after a restart was skipped as "no session yet"
    /// even though the bridge session was configured all along.
    latest_session: Mutex<Option<String>>,
    /// `initialize` has been answered; inbound chunks sent before that
    /// would race the handshake.
    initialized: AtomicBool,
    /// The last perception reply, held for the proactive prompt the
    /// inbound chunk triggers. See `take_cached_reply`.
    perception_cache: Mutex<Option<(Instant, String)>>,
    /// A manual peek is queued or dialing; extra presses are ignored.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) manual_peek_busy: AtomicBool,
}

impl Shared {
    fn new(out: Out, config: Arc<Config>) -> Self {
        Self {
            out,
            config,
            pending: Mutex::new(HashMap::new()),
            bridge_lock: Mutex::new(()),
            latest_session: Mutex::new(None),
            initialized: AtomicBool::new(false),
            perception_cache: Mutex::new(None),
            manual_peek_busy: AtomicBool::new(false),
        }
    }

    pub(crate) fn session(&self) -> Option<String> {
        if let Some(session) = self
            .latest_session
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            return Some(session);
        }
        // No session opened yet: address the id the first
        // `session/new` will mint, so perception works from a cold
        // start instead of waiting for the first chat prompt.
        self.initialized
            .load(Ordering::SeqCst)
            .then(|| "muse-1".to_string())
    }

    fn set_session(&self, session_id: &str) {
        *self
            .latest_session
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(session_id.to_string());
    }

    fn clear_session(&self, session_id: &str) {
        let mut guard = self
            .latest_session
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if guard.as_deref() == Some(session_id) {
            *guard = None;
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn prompt_in_flight(&self) -> bool {
        !self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
    }

    pub(crate) fn cache_reply(&self, reply: &str) {
        *self
            .perception_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), reply.to_string()));
    }

    /// The cached perception reply, if this prompt is the Director
    /// wake the inbound chunk triggered. That wake is a proactive
    /// moment, which `rewrite_prompt` renders as exactly
    /// `PROACTIVE_PROMPT`; anything else — the person speaking, a
    /// poke — must dial the bridge for real and must not eat the
    /// cache, which the wake may still be coming for. The cache is
    /// single-use: replaying it twice would double-speak.
    fn take_cached_reply(&self, prompt: &str, now: Instant) -> Option<String> {
        if prompt != PROACTIVE_PROMPT {
            return None;
        }
        let mut guard = self
            .perception_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        match guard.take() {
            Some((at, reply)) if now.saturating_duration_since(at) <= PERCEPTION_CACHE_TTL => {
                Some(reply)
            }
            _ => None,
        }
    }
}

/// Take the bridge lock, polling so a cancelled turn queued behind a
/// perception dial can still answer `cancelled` promptly instead of
/// waiting out the dial. `None` means cancelled while waiting.
pub(crate) fn lock_bridge<'a>(
    shared: &'a Shared,
    cancelled: Option<&AtomicBool>,
) -> Option<MutexGuard<'a, ()>> {
    loop {
        match shared.bridge_lock.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                return Some(poisoned.into_inner());
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                if cancelled.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn say(out: &Out, value: &Value) {
    let mut guard = out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = writeln!(guard, "{value}");
    let _ = guard.flush();
}

fn result(out: &Out, id: &Value, result: Value) {
    say(out, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn error(out: &Out, id: &Value, code: i64, message: &str) {
    say(
        out,
        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    );
}

/// A reply on its way back to Fidget, with a local companion action
/// attached. Muse is never asked to report a `behavior:` tag — the
/// adapter picks one at random from the companion set and prepends
/// it here, where the Director's parser consumes it, plays the
/// action, and shows only her words. A reply that already carries a
/// tag (old habit) passes through; the parser eats that too.
fn with_action(reply: &str) -> String {
    let reply = reply.trim();
    if reply.is_empty() || reply.to_ascii_lowercase().starts_with("behavior:") {
        return reply.to_string();
    }
    const COMPANION: [&str; 4] = ["陪聊", "打招呼", "比心", "思考"];
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let pick = COMPANION[(SEQ.fetch_add(1, Ordering::SeqCst) as usize
        + std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0))
        % COMPANION.len()];
    format!("behavior: {pick}\n{reply}")
}

pub(crate) fn chunk(out: &Out, session_id: &str, text: &str) {
    chunk_with_id(out, session_id, &with_action(text), None);
}

fn chunk_with_id(out: &Out, session_id: &str, text: &str, message_id: Option<&str>) {
    let mut update = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": text},
    });
    if let Some(id) = message_id {
        update["messageId"] = json!(id);
    }
    say(
        out,
        &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": update,
        }}),
    );
}

/// Speak a perception reply outside any turn. Fidget holds between-turn
/// agent text in an accumulator and only flushes it as an inbound wake
/// at a boundary — a prompt, an ask, or a chunk whose `messageId`
/// differs from the one held. A lone chunk with no id is held forever
/// (the hotkey fired, the bridge answered, and nothing ever bubbled),
/// so the reply carries a fresh id and an empty chunk with the next
/// id follows at once to flush it. The empty chunk is then the held
/// message; its dialogue is empty, so the next boundary emits no wake
/// for it.
pub(crate) fn inbound_chunk(out: &Out, session_id: &str, text: &str) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(2, Ordering::SeqCst);
    chunk_with_id(out, session_id, &with_action(text), Some(&format!("muse-perception-{n}")));
    chunk_with_id(
        out,
        session_id,
        "",
        Some(&format!("muse-perception-{}", n + 1)),
    );
}

/// The proactive moment after rewriting; also the exact prompt the
/// perception cache answers (see `Shared::take_cached_reply`).
const PROACTIVE_PROMPT: &str =
    "【桌面小人主动搭话】过了一会儿。用一句话俏皮地跟他搭话，一到两句口语，不要提系统提醒，不要用 emoji。";

/// Fidget's prompt, rewritten for the Muse side chat. Fidget sends
/// every wake as an English state dump led by the instance id and a
/// `behavior:` reply contract — plumbing for harness tools that do
/// not reach Muse through this adapter. What crosses the bridge is
/// one short Chinese event in the old pet's format; a typed chat
/// line crosses verbatim, and anything without Fidget's moment
/// marker is not Fidget's to rewrite.
pub fn rewrite_prompt(text: &str) -> String {
    let Some(moment) = moment_of(text) else {
        // Layers without a moment still carry the contract; never
        // leak the dump, fall back to a plain event.
        if text.contains("Your instance_id is") || text.contains("Reply with behavior:") {
            return event_prompt("桌面上有点小动静");
        }
        return text.to_string();
    };
    let (happened, streak) = match moment.split_once(" (") {
        Some((word, rest)) => (
            word,
            rest.strip_suffix(" in a row)")
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(1),
        ),
        None => (moment, 1),
    };
    let event = match happened {
        "spoken to" => {
            return typed_line_of(text).unwrap_or_else(|| event_prompt("文杰跟你说话了"));
        }
        "poked" if streak > 1 => format!("文杰连着戳了你{streak}下"),
        "poked" => "文杰戳了你一下".to_string(),
        "picked up" => "文杰把你拎起来了".to_string(),
        "thrown" => "文杰把你扔出去了".to_string(),
        "summoned" => "文杰把你叫过来了".to_string(),
        "placed on a perch" => "文杰把你放到窗口边上了".to_string(),
        "time passed" => return PROACTIVE_PROMPT.to_string(),
        "possessed" => "文杰附身操控你动了动".to_string(),
        "released from possession" => "文杰放开你了".to_string(),
        _ => "桌面上有点小动静".to_string(),
    };
    event_prompt(&event)
}

fn event_prompt(event: &str) -> String {
    format!("【桌面小人互动】{event}。用一句话俏皮地回他，一到两句口语，不要提系统提醒，不要用 emoji。")
}

/// The `what just happened:` value of a Fidget wake, if this is one.
/// The marker must open a line: the personality layer may quote it.
fn moment_of(text: &str) -> Option<&str> {
    const MARKER: &str = "what just happened: ";
    text.match_indices(MARKER)
        .map(|(at, _)| at)
        .find(|&at| at == 0 || text[..at].ends_with('\n'))
        .map(|at| {
            let rest = &text[at + MARKER.len()..];
            rest.lines().next().unwrap_or("").trim()
        })
}

/// The typed chat line of a spoken-to wake, verbatim.
fn typed_line_of(text: &str) -> Option<String> {
    let label = "\nthey said: ";
    let line = &text[text.find(label)? + label.len()..];
    let line = line.strip_suffix('\n').unwrap_or(line);
    (!line.trim().is_empty()).then(|| line.to_string())
}

/// An ACP prompt split for the bridge: the text to send, and the one
/// image the bridge can carry alongside it.
pub struct PromptParts {
    pub text: String,
    pub image: Option<BridgeImage>,
}

/// Split an ACP prompt. Text blocks join; the first image block (or
/// image resource) is decoded and prepared for the bridge's `image`
/// field, further images are named in the text; text resources are
/// quoted (capped, so a dropped log cannot flood the side chat);
/// anything else is named so Muse knows something was attached
/// instead of it silently vanishing.
pub fn prompt_parts(params: &Value) -> PromptParts {
    const MAX_RESOURCE_TEXT_CHARS: usize = 4000;
    let mut parts: Vec<String> = Vec::new();
    let mut image: Option<BridgeImage> = None;
    let mut attach =
        |bytes: &[u8], parts: &mut Vec<String>| match prepare_image(bytes, "attachment") {
            Some(prepared) if image.is_none() => image = Some(prepared),
            Some(_) => parts.push("[还有一张图片，没能一起发过去]".to_string()),
            None => parts.push("[图片附件没能读出来]".to_string()),
        };
    if let Some(blocks) = params.get("prompt").and_then(Value::as_array) {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        parts.push(rewrite_prompt(text));
                    }
                }
                Some("image") => {
                    let bytes = block
                        .get("data")
                        .and_then(Value::as_str)
                        .and_then(decode_base64)
                        .or_else(|| {
                            block
                                .get("uri")
                                .and_then(Value::as_str)
                                .and_then(file_uri_path)
                                .and_then(|path| std::fs::read(path).ok())
                        });
                    match bytes {
                        Some(bytes) => attach(&bytes, &mut parts),
                        None => parts.push("[图片附件没能读出来]".to_string()),
                    }
                }
                Some("resource") => {
                    let resource = block.get("resource").cloned().unwrap_or(Value::Null);
                    let uri = resource
                        .get("uri")
                        .and_then(Value::as_str)
                        .unwrap_or("附件");
                    let mime = resource
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(text) = resource.get("text").and_then(Value::as_str) {
                        let quoted: String = text.chars().take(MAX_RESOURCE_TEXT_CHARS).collect();
                        let note = if text.chars().count() > MAX_RESOURCE_TEXT_CHARS {
                            "（太长了，只截了前面一部分）"
                        } else {
                            ""
                        };
                        parts.push(format!("[附件 {uri}]{note}\n{quoted}"));
                    } else if mime.starts_with("image/") {
                        match resource
                            .get("blob")
                            .and_then(Value::as_str)
                            .and_then(decode_base64)
                        {
                            Some(bytes) => attach(&bytes, &mut parts),
                            None => parts.push("[图片附件没能读出来]".to_string()),
                        }
                    } else {
                        parts.push(format!("[附件 {uri}]"));
                    }
                }
                Some("resource_link") => {
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .or_else(|| block.get("uri").and_then(Value::as_str))
                        .unwrap_or("附件");
                    parts.push(format!("[附件：{name}]"));
                }
                Some(other) => parts.push(format!("[attached {other} content]")),
                None => {}
            }
        }
    }
    let mut text = parts.join("\n");
    if image.is_some() && text.trim().is_empty() {
        // An image with no words still needs a message: the bridge
        // rejects an empty one, and Muse should know who sent it.
        text = "（文杰发了一张图片给你看）".to_string();
    }
    PromptParts { text, image }
}

/// The text of an ACP prompt, attachments aside. Kept for callers that
/// only need the words (the cache check, tests).
pub fn prompt_text(params: &Value) -> String {
    prompt_parts(params).text
}

/// A `file://` URI as a local path, for image blocks that reference a
/// file instead of carrying base64. Only the plain forms Fidget would
/// produce: no percent-decoding beyond the common escapes.
fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if path.is_empty() {
        return None;
    }
    // Windows drive form file:///C:/... loses one slash.
    let path = match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &path[1..],
        _ => path,
    };
    Some(PathBuf::from(path.replace("%20", " ")))
}

/// The bridge request line for one turn. `session_id` is omitted entirely
/// when unconfigured, so the bridge falls back to its own default session
/// rather than being handed an empty string to reject. `image` is the
/// verified attachment shape, present only when there is one.
pub fn bridge_request(config: &Config, message: &str, image: Option<&BridgeImage>) -> Value {
    let mut request = json!({"message": message, "wait": config.wait_secs});
    if let Some(session_id) = &config.session_id {
        request["session_id"] = json!(session_id);
    }
    if let Some(image) = image {
        request["image"] = image.to_json();
    }
    request
}

/// Read a bridge reply line into the text to speak. The verified shape is
/// `{"ok": bool, "reply": string}` (read from the existing desktop pet's
/// `brain.py`); `error` is honoured when present, and a couple of obvious
/// aliases are accepted so a bridge variant does not read as silence.
pub fn bridge_reply(line: &str) -> Result<String, String> {
    let value: Value =
        serde_json::from_str(line.trim()).map_err(|why| format!("bridge sent non-JSON: {why}"))?;
    let reply = ["reply", "text", "message"]
        .iter()
        .find_map(|key| value.get(key).and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let ok = value
        .get("ok")
        .and_then(Value::as_bool)
        .unwrap_or(!reply.is_empty());
    if ok && !reply.is_empty() {
        return Ok(reply);
    }
    let detail = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .unwrap_or("empty reply");
    Err(format!("Muse bridge: {detail}"))
}

/// One round trip to the bridge. The socket gets a read timeout a little
/// past `wait`, because the bridge answers at `wait` with whatever it has;
/// a socket that outlives that by minutes is a hung bridge, not a long task.
pub(crate) fn ask_bridge(
    config: &Config,
    message: &str,
    image: Option<&BridgeImage>,
    pending: &Pending,
) -> Result<String, String> {
    let stream = TcpStream::connect(&config.addr)
        .map_err(|why| format!("cannot reach Muse bridge at {}: {why}", config.addr))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(config.wait_secs + 30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    if let Ok(clone) = stream.try_clone() {
        *pending.stream.lock().unwrap_or_else(|p| p.into_inner()) = Some(clone);
    }
    if pending.cancelled.load(Ordering::SeqCst) {
        return Err("cancelled".to_string());
    }
    let mut writer = stream
        .try_clone()
        .map_err(|why| format!("Muse bridge socket: {why}"))?;
    let line = format!("{}\n", bridge_request(config, message, image));
    writer
        .write_all(line.as_bytes())
        .and_then(|()| writer.flush())
        .map_err(|why| format!("writing to Muse bridge: {why}"))?;
    // One JSON line back. Read to the newline (or EOF) rather than a fixed
    // buffer: replies can be long.
    let mut reader = BufReader::new(stream);
    let mut data = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                data.push(byte[0]);
            }
            Err(why) => {
                if pending.cancelled.load(Ordering::SeqCst) {
                    return Err("cancelled".to_string());
                }
                return Err(format!("reading from Muse bridge: {why}"));
            }
        }
    }
    if pending.cancelled.load(Ordering::SeqCst) {
        return Err("cancelled".to_string());
    }
    if data.is_empty() {
        return Err("Muse bridge closed without a reply".to_string());
    }
    bridge_reply(&String::from_utf8_lossy(&data))
}

/// Run the adapter on stdio until stdin closes. Prompt turns run on their
/// own threads so `session/cancel` (and a second Instance's session) are
/// read while a long Muse task is still running.
pub fn run(config: Config) {
    let out: Out = Arc::new(Mutex::new(Box::new(std::io::stdout())));
    let shared = Arc::new(Shared::new(out.clone(), Arc::new(config)));
    perception::start(shared.clone());
    let next_session = AtomicU64::new(1);
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let has_id = message.get("id").is_some();
        match message.get("method").and_then(Value::as_str) {
            Some("initialize") => {
                shared.initialized.store(true, Ordering::SeqCst);
                result(
                    &out,
                    &id,
                    json!({
                        "protocolVersion": 1,
                        "agentInfo": {"name": "muse", "version": env!("CARGO_PKG_VERSION")},
                        // loadSession: the conversation lives in the Muse
                        // side chat, so any id Fidget saved can be resumed.
                        // No HTTP MCP: v1 ignores the MCP servers it is
                        // handed either way (see the crate docs).
                        "agentCapabilities": {
                            "loadSession": true,
                            // Image blocks are forwarded to the bridge;
                            // embedded text resources are quoted.
                            "promptCapabilities": {"image": true, "embeddedContext": true},
                            "mcpCapabilities": {"http": false, "sse": false},
                        },
                        "authMethods": [],
                    }),
                );
            }
            Some("session/new") => {
                let n = next_session.fetch_add(1, Ordering::SeqCst);
                let session_id = format!("muse-{n}");
                shared.set_session(&session_id);
                result(&out, &id, json!({"sessionId": session_id}));
            }
            // Nothing to replay: history is in the Muse side chat, and
            // replaying it here would make the pet re-speak old turns.
            // Load and close still track which session perception
            // should address.
            Some("session/load") => {
                if let Some(session_id) =
                    message.pointer("/params/sessionId").and_then(Value::as_str)
                {
                    shared.set_session(session_id);
                }
                result(&out, &id, json!({}));
            }
            Some("session/close") => {
                if let Some(session_id) =
                    message.pointer("/params/sessionId").and_then(Value::as_str)
                {
                    shared.clear_session(session_id);
                }
                result(&out, &id, json!({}));
            }
            Some("authenticate") => {
                result(&out, &id, json!({}));
            }
            Some("session/set_config_option") => {
                // No model/effort options are advertised, so Fidget does
                // not send this; answer with the empty list if it does.
                result(&out, &id, json!({"configOptions": []}));
            }
            Some("session/prompt") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("muse-1")
                    .to_string();
                shared.set_session(&session_id);
                let PromptParts { text, image } = prompt_parts(&params);
                let turn = Arc::new(Pending::new());
                shared
                    .pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(session_id.clone(), turn.clone());
                let (out, shared) = (out.clone(), shared.clone());
                std::thread::spawn(move || {
                    // The Director wake a perception chunk triggers has
                    // no typed line; answer it from the cache instead
                    // of dialing again and speaking twice.
                    let outcome =
                        if let Some(reply) = shared.take_cached_reply(&text, Instant::now()) {
                            Ok(reply)
                        } else if text.trim().is_empty() && image.is_none() {
                            Err("empty prompt".to_string())
                        } else {
                            match lock_bridge(&shared, Some(&turn.cancelled)) {
                                Some(_guard) => {
                                    ask_bridge(&shared.config, &text, image.as_ref(), &turn)
                                }
                                None => Err("cancelled".to_string()),
                            }
                        };
                    shared
                        .pending
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&session_id);
                    if turn.cancelled.load(Ordering::SeqCst) {
                        result(&out, &id, json!({"stopReason": "cancelled"}));
                        return;
                    }
                    match outcome {
                        Ok(reply) => {
                            chunk(&out, &session_id, &reply);
                            result(&out, &id, json!({"stopReason": "end_turn"}));
                        }
                        Err(why) => {
                            // Not -32000: that is ACP's auth-required code
                            // and would send Fidget down a sign-in flow
                            // that does not exist for this bridge.
                            error(&out, &id, -32603, &why);
                        }
                    }
                });
            }
            Some("session/cancel") => {
                let session_id = message
                    .pointer("/params/sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let turn = shared
                    .pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(session_id)
                    .cloned();
                if let Some(turn) = turn {
                    turn.cancelled.store(true, Ordering::SeqCst);
                    if let Some(stream) = turn
                        .stream
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                    {
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                }
            }
            Some(other) if has_id => {
                error(&out, &id, -32601, &format!("method not supported: {other}"));
            }
            Some(_) => {}
            // A response to a request we never send, or noise. Ignore.
            None => {}
        }
    }
}

/// Entry point shared by the standalone binary and `fidget --muse-acp`.
/// `--version` is what Fidget's launcher probe runs before attaching.
pub fn main_from_args(args: &[String]) {
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("fidget-muse-acp {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let config = Config::resolve(&|key| std::env::var(key).ok());
    eprintln!(
        "muse-acp: bridge {} session {} wait {}s",
        config.addr,
        if config.session_id.is_some() {
            "configured"
        } else {
            "bridge default"
        },
        config.wait_secs
    );
    run(config);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn defaults_point_at_the_local_bridge() {
        let config = Config::resolve(&env_of(&[]));
        assert_eq!(config.addr, "127.0.0.1:18766");
        assert_eq!(config.session_id, None);
        assert_eq!(config.wait_secs, DEFAULT_WAIT_SECS);
    }

    #[test]
    fn environment_overrides_every_field() {
        let config = Config::resolve(&env_of(&[
            ("MUSE_BRIDGE_ADDR", "127.0.0.1:9999"),
            ("MUSE_BRIDGE_SESSION", "side-chat-id"),
            ("MUSE_BRIDGE_WAIT_SECS", "86400"),
        ]));
        assert_eq!(config.addr, "127.0.0.1:9999");
        assert_eq!(config.session_id.as_deref(), Some("side-chat-id"));
        assert_eq!(config.wait_secs, 86400);
    }

    #[test]
    fn config_file_supplies_the_session() {
        let dir = std::env::temp_dir().join(format!("muse-acp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("muse-bridge.json");
        std::fs::write(
            &path,
            r#"{"addr":"127.0.0.1:18766","session_id":"from-file","wait_secs":7200}"#,
        )
        .unwrap();
        let config = Config::resolve(&env_of(&[("MUSE_BRIDGE_CONFIG", path.to_str().unwrap())]));
        assert_eq!(config.session_id.as_deref(), Some("from-file"));
        assert_eq!(config.wait_secs, 7200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn request_omits_an_unconfigured_session() {
        let bare = bridge_request(&Config::default(), "hi", None);
        assert_eq!(bare["message"], json!("hi"));
        assert!(bare.get("session_id").is_none());
        assert!(bare.get("image").is_none());
        let configured = bridge_request(
            &Config {
                session_id: Some("abc".into()),
                ..Config::default()
            },
            "hi",
            None,
        );
        assert_eq!(configured["session_id"], json!("abc"));
    }

    #[test]
    fn request_carries_the_image_in_the_verified_shape() {
        let image = BridgeImage {
            mime_type: "image/jpeg".into(),
            data_base64: "aGVsbG8=".into(),
            filename: "screen.jpg".into(),
        };
        let request = bridge_request(&Config::default(), "look", Some(&image));
        assert_eq!(
            request["image"],
            json!({
                "mime_type": "image/jpeg",
                "data_base64": "aGVsbG8=",
                "filename": "screen.jpg",
            })
        );
    }

    #[test]
    fn perception_config_comes_from_the_environment() {
        let config = Config::resolve(&env_of(&[("FIDGET_DATA_DIR", "/data/fidget")]));
        assert_eq!(config.data_dir, Some(PathBuf::from("/data/fidget")));
        assert!(config.perception);
        let off = Config::resolve(&env_of(&[("MUSE_ACP_PERCEPTION", "0")]));
        assert!(!off.perception);
        assert_eq!(off.data_dir, None);
    }

    #[test]
    fn reply_reads_the_verified_shape() {
        assert_eq!(
            bridge_reply(r#"{"ok":true,"reply":"  hello  "}"#).unwrap(),
            "hello"
        );
        assert!(bridge_reply(r#"{"ok":false,"error":"bridge down"}"#)
            .unwrap_err()
            .contains("bridge down"));
        assert!(bridge_reply(r#"{"ok":true,"reply":""}"#).is_err());
        assert!(bridge_reply("not json").is_err());
    }

    /// A real 1x1 PNG, so attachment extraction exercises the decode
    /// and passthrough path rather than a placeholder.
    const TINY_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII=";

    #[test]
    fn prompt_parts_forward_the_image_and_drop_the_placeholder() {
        let params = json!({"sessionId": "muse-1", "prompt": [
            {"type": "text", "text": "first"},
            {"type": "image", "data": TINY_PNG_BASE64, "mimeType": "image/png"},
            {"type": "text", "text": "second"},
        ]});
        let parts = prompt_parts(&params);
        assert_eq!(parts.text, "first\nsecond");
        assert!(!parts.text.contains("[attached image content]"));
        let image = parts.image.expect("image forwarded");
        assert_eq!(image.mime_type, "image/png");
        assert_eq!(image.data_base64, TINY_PNG_BASE64);
    }

    #[test]
    fn prompt_parts_name_extra_and_broken_images() {
        let params = json!({"prompt": [
            {"type": "image", "data": TINY_PNG_BASE64, "mimeType": "image/png"},
            {"type": "image", "data": TINY_PNG_BASE64, "mimeType": "image/png"},
            {"type": "image", "data": "not!base64", "mimeType": "image/png"},
        ]});
        let parts = prompt_parts(&params);
        assert!(parts.image.is_some());
        assert!(parts.text.contains("还有一张图片"), "{}", parts.text);
        assert!(parts.text.contains("没能读出来"), "{}", parts.text);
    }

    #[test]
    fn an_image_only_prompt_still_has_a_message() {
        let params = json!({"prompt": [
            {"type": "image", "data": TINY_PNG_BASE64, "mimeType": "image/png"},
        ]});
        let parts = prompt_parts(&params);
        assert!(parts.image.is_some());
        assert!(!parts.text.trim().is_empty());
    }

    #[test]
    fn prompt_parts_quote_text_resources_and_name_links() {
        let params = json!({"prompt": [
            {"type": "resource", "resource": {
                "uri": "file:///tmp/note.txt", "mimeType": "text/plain",
                "text": "quoted words",
            }},
            {"type": "resource_link", "uri": "file:///tmp/a.zip", "name": "a.zip"},
        ]});
        let parts = prompt_parts(&params);
        assert!(parts.image.is_none());
        assert!(parts.text.contains("quoted words"), "{}", parts.text);
        assert!(parts.text.contains("a.zip"), "{}", parts.text);
    }


    #[test]
    fn state_dump_rewrites_to_one_chinese_event() {
        let dump = "Your instance_id is 1a7c7916-2131-4c56-a22a-840f778877e4. \
                    Pass it to every Fidget tool you call.\n\n\
                    what just happened: picked up\nwas: idle\n\
                    recent: 打哈欠, 打招呼, 散步\ntime: Fri 15:51\nstate: held\n\
                    caffeinate: off\nlately: 打招呼 → 打哈欠 → held\n\
                    standing on: nothing\nfront: explorer 0m\n\
                    displays: 1; on display: 0; placement: (1469.8, 810); frame: 1536x864\n";
        let out = rewrite_prompt(dump);
        assert_eq!(
            out,
            "【桌面小人互动】文杰把你拎起来了。用一句话俏皮地回他，一到两句口语，不要提系统提醒，不要用 emoji。"
        );
        for leak in ["instance_id", "behavior:", "what just happened", "placement"] {
            assert!(!out.contains(leak), "{leak} leaked: {out}");
        }
        // Opening layers (personality, roster, contract) go too.
        let opening = format!(
            "安静陪伴。\n\nYou may propose one of these behaviors: 陪聊, 打招呼\n\
             Reply with behavior: <name> on the first line.\n\n{dump}"
        );
        assert_eq!(rewrite_prompt(&opening), out);
        // Streaks and unknown events stay short Chinese, never English.
        let poked = "what just happened: poked (3 in a row)\nstate: idle\n";
        assert!(rewrite_prompt(poked).contains("连着戳了你3下"));
        let odd = "what just happened: teleported\nstate: idle\n";
        let out = rewrite_prompt(odd);
        assert!(out.contains("桌面上有点小动静") && !out.contains("teleported"));
    }

    #[test]
    fn typed_chat_crosses_verbatim() {
        let wake = "Your instance_id is x. Pass it to every Fidget tool you call.\n\n\
                    what just happened: spoken to\nrecent: 陪聊\ntime: Fri 13:17\n\
                    state: idle\nstanding on: nothing\nthey said: 中午好，吃了吗\n";
        assert_eq!(rewrite_prompt(wake), "中午好，吃了吗");
        // No Fidget marker: not ours to rewrite.
        assert_eq!(rewrite_prompt("中午好"), "中午好");
        assert_eq!(
            rewrite_prompt("what just happened: time passed\nstate: idle\n"),
            PROACTIVE_PROMPT
        );
    }

    #[test]
    fn replies_get_a_local_action_not_a_reported_one() {
        let out = with_action("在呢文杰，听得到。");
        assert!(out.starts_with("behavior: "), "{out}");
        assert!(out.ends_with("在呢文杰，听得到。"));
        // Her old habit passes through for the parser to eat.
        assert_eq!(with_action("behavior: 打招呼\n在呢"), "behavior: 打招呼\n在呢");
        assert_eq!(with_action("  "), "");
    }

    fn shared_for_test() -> Shared {
        Shared::new(
            Arc::new(Mutex::new(Box::new(std::io::sink()))),
            Arc::new(Config::default()),
        )
    }

    #[test]
    fn cached_reply_answers_only_the_wake_and_only_once() {
        let shared = shared_for_test();
        shared.cache_reply("看到你了");
        // The person typing is not the wake, and must not eat the cache.
        assert_eq!(shared.take_cached_reply("中午好", Instant::now()), None);
        assert_eq!(
            shared.take_cached_reply(PROACTIVE_PROMPT, Instant::now()),
            Some("看到你了".to_string())
        );
        // Single use: a second wake dials the bridge for real.
        assert_eq!(shared.take_cached_reply(PROACTIVE_PROMPT, Instant::now()), None);
    }

    #[test]
    fn cached_reply_expires() {
        let shared = shared_for_test();
        shared.cache_reply("stale");
        let later = Instant::now() + PERCEPTION_CACHE_TTL + Duration::from_secs(1);
        assert_eq!(shared.take_cached_reply(PROACTIVE_PROMPT, later), None);
    }

    /// Fidget holds between-turn text until a boundary; a chunk whose
    /// messageId differs from the held one is that boundary. The reply
    /// must carry an id and be followed by an empty chunk with the
    /// next id, or it is held forever and never bubbles.
    #[test]
    fn inbound_chunk_flushes_itself() {
        #[derive(Clone, Default)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let capture = Capture::default();
        let out: Out = Arc::new(Mutex::new(Box::new(capture.clone())));
        inbound_chunk(&out, "muse-1", "behavior: wave\n看到你了");
        let text = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        let first = &lines[0]["params"]["update"];
        let second = &lines[1]["params"]["update"];
        assert_eq!(first["content"]["text"], "behavior: wave\n看到你了");
        assert_eq!(second["content"]["text"], "");
        let first_id = first["messageId"].as_str().unwrap();
        let second_id = second["messageId"].as_str().unwrap();
        assert_ne!(first_id, second_id);
    }

    #[test]
    fn session_tracking_follows_open_and_close() {
        let shared = shared_for_test();
        // Before `initialize`, perception has nowhere to address.
        assert_eq!(shared.session(), None);
        // After it, the cold-start fallback is the id the first
        // `session/new` will mint, so a hotkey press before any chat
        // prompt still dials instead of skipping as "no session yet".
        shared.initialized.store(true, Ordering::SeqCst);
        assert_eq!(shared.session().as_deref(), Some("muse-1"));
        shared.set_session("muse-2");
        assert_eq!(shared.session().as_deref(), Some("muse-2"));
        shared.clear_session("muse-1");
        assert_eq!(shared.session().as_deref(), Some("muse-2"));
        shared.clear_session("muse-2");
        assert_eq!(shared.session().as_deref(), Some("muse-1"));
    }
}
