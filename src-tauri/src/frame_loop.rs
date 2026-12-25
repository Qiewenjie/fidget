use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fidget_core::character::IdleBeat;
use fidget_core::director::{self, Context, Happened, Lately, Wake};
use fidget_core::dispatch::{
    dispatch, AvailabilityHandle, DenyList, DispatchContext, FeetAt, InstanceInfo, PlacementQuery,
};
use fidget_core::engine::{BehaviorProposal, DigitAnimation, State, Verb};
use fidget_core::input::press_target;
#[cfg(not(target_os = "macos"))]
use fidget_core::overlay::DrawTrail;
use fidget_core::overlay::{
    bubble_owner, display_index_for, drawn_frame, place_sprite, usable_in_overlay,
};
use fidget_core::possession::{digit_animations, Intent};
use fidget_core::quick_message::speaking_for;
use fidget_core::roster::{InstanceId, Roster};
use fidget_core::sensing::{Activity, DesktopSense, SystemClock};
use fidget_core::snapshot::SnapshotAssembler;
use fidget_core::visibility::{fullscreen_displays, Change, Desktop, HideRules};
use fidget_core::window_source::{Rect, WindowSource};
use fidget_core::{scheduler, speech};
use tauri::{Emitter, Manager};

use super::chat::{
    behavior_names_of, cancelled_caret, chat_status, close_chat, emit_chat_notice, open_chat,
    personality_of, push_chat_opening, push_chat_openings, ChatMsg, ChatReply, ChatStatusPush,
};
use super::chat_surface::{CHAT_APPEARANCE_EVENT, CHAT_EVENT, CHAT_STATUS_EVENT, CHAT_UI_EVENT};
use super::doorbell;
use super::instances::{publish_instances, remember_instances, sprite_width, switch_instance};
use super::menu_action::{
    apply_menu_action, bring_roster_off_fullscreen, describe_menu, menu_caffeinate, quit_now,
    set_away, set_do_not_disturb, MenuEffect,
};
use super::overlay_window::{
    apply_keyboard_flips, hover_delay_ms, note_caffeinate_view, overlay_request_focus,
    place_overlays, tracing_cadence,
};
use super::settings::{ChatAppearance, SettingsOp};
use super::{
    caffeinate_frame, chat_label, completer, dev_flags, harness, mcp_http, mcp_resources, menu,
    model, overlay_label, paced, platform, possession, session_log, spawn_live, tray, DirectorRun,
    Drawn, FrameExtras, InstanceState, MenuChannel, MenuHold, MenuSignal, Placed, Placement,
    QuickMessageAside, SpritePlacement, Traced, TrayHandle, WorkArea, ENGINE_TICK, FRAME_EVENT,
    MENU_HOLD_TIMEOUT, SENSE_INTERVAL,
};

/// How long an overlay may go without being told anything.
/// A webview that begins listening mid-silence hears nothing until the sprite
/// next moves. 250ms is under a hide-rule fade, so a launch-hidden Character still goes.
const FRAME_RESEND: Duration = Duration::from_millis(250);

/// Empty a listener's queue. True once its thread has gone.
fn hung_up<T>(mut next: impl FnMut() -> Result<T, mpsc::RecvTimeoutError>) -> bool {
    loop {
        match next() {
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => return false,
            Err(mpsc::RecvTimeoutError::Disconnected) => return true,
        }
    }
}

fn cursor_near_sprite(cursor: Option<(f64, f64)>, sprites: &[(i32, i32, i32, i32)]) -> bool {
    let Some((cx, cy)) = cursor else {
        return false;
    };
    const INFLATE: f64 = 48.0;
    for &(sx, sy, sw, sh) in sprites {
        let left = (sx as f64) - INFLATE;
        let top = (sy as f64) - INFLATE;
        let right = (sx as f64) + (sw as f64) + INFLATE;
        let bottom = (sy as f64) + (sh as f64) + INFLATE;
        if cx >= left && cx <= right && cy >= top && cy <= bottom {
            return true;
        }
    }
    false
}

/// One sprite's part of an X11 input mask: opaque pixels, x, y, mirrored, scale.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
type SpriteMaskParams = (Vec<bool>, i32, i32, bool, i32);

/// One overlay's last applied shape: every sprite's mask, then the hotspot
/// rectangles. Named because clippy's `type_complexity` rejects the tuple
/// inline. Only X11 keeps one: XShape must not rebuild every tick.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
type MaskParams = (Vec<SpriteMaskParams>, Vec<[i32; 4]>);

/// One Windows overlay's last applied region: each sprite's swept ink and the
/// rects the renderer draws outside it. The region is what gets compared, so a
/// trail that settles after a walk still updates it.
#[cfg(any(test, not(unix)))]
type RegionParams = (
    Vec<fidget_core::overlay_region::SpriteArt>,
    Vec<fidget_core::overlay_region::OverlayRect>,
);

/// Every Character whose sprite reaches into `display`'s overlay, in placement
/// order: the X11 input mask and the Windows region hold them all.
#[cfg(not(target_os = "macos"))]
fn characters_on_display(placed: &[Placed], display: Rect) -> Vec<&Placed> {
    fidget_core::overlay_region::characters_on_overlay(
        placed,
        |instance| {
            let local = instance.sprite.in_overlay(display);
            [local.x, local.y, instance.width, instance.height]
        },
        (display.width as i32, display.height as i32),
    )
}

#[derive(Debug, PartialEq, Eq)]
#[cfg(any(test, not(unix)))]
enum OverlayAction {
    ApplyMask,
    ToggleOnly,
    Nothing,
}

#[derive(Debug, PartialEq, Eq)]
#[cfg(any(test, not(unix)))]
enum RegionAction {
    ApplyMask,
    ToggleClickThrough,
    Nothing,
}

/// `region_plan` says whether there is anything to keep; an overlay with nothing
/// passes clicks, and one already doing so needs no call.
#[cfg(any(test, not(unix)))]
fn decide_region_action(
    art: &[fidget_core::overlay_region::SpriteArt],
    rects: &[fidget_core::overlay_region::OverlayRect],
    ignore: bool,
) -> RegionAction {
    use fidget_core::overlay_region::{region_plan, RegionPlan};

    if region_plan(art.iter().flat_map(|sprite| &sprite.rects), rects) != RegionPlan::Clear {
        RegionAction::ApplyMask
    } else if ignore {
        RegionAction::Nothing
    } else {
        RegionAction::ToggleClickThrough
    }
}

#[cfg(any(test, not(unix)))]
fn decide_overlay_action<Shape: PartialEq>(
    last_mask: Option<&Shape>,
    new_mask: &Shape,
    mask_in_flight: bool,
    toggle_in_flight: bool,
    applied_ignoring: Option<bool>,
    new_ignore: bool,
) -> OverlayAction {
    let mask_changed = last_mask != Some(new_mask);
    let ignore_changed = applied_ignoring != Some(new_ignore);

    if mask_changed && !mask_in_flight {
        OverlayAction::ApplyMask
    } else if !mask_changed && ignore_changed && !toggle_in_flight {
        OverlayAction::ToggleOnly
    } else {
        OverlayAction::Nothing
    }
}

/// What one overlay hands the main thread in a turn.
#[derive(Debug, PartialEq, Eq)]
enum OverlayPost {
    Region,
    Frame,
}

/// Region first: the region and the frame share the main thread's queue, and a
/// Windows region clips drawing, so the region holding a frame's art is set
/// before the webview can paint it.
fn overlay_posts(region: bool, frame: bool) -> impl Iterator<Item = OverlayPost> {
    [(region, OverlayPost::Region), (frame, OverlayPost::Frame)]
        .into_iter()
        .filter_map(|(send, post)| send.then_some(post))
}

#[cfg(any(test, not(unix)))]
fn wanted_region(applied: Option<&RegionParams>, newest: &RegionParams) -> Option<RegionParams> {
    (applied != Some(newest)).then(|| newest.clone())
}

/// The main thread can run a region apply a turn late, after that turn's frame
/// went out, so it takes the region queued last rather than the one it was
/// queued with.
#[cfg(any(test, not(unix)))]
fn apply_newest_region(
    queued: Arc<Mutex<Vec<Option<RegionParams>>>>,
    index: usize,
    apply: impl FnOnce(RegionParams) + Send,
) -> impl FnOnce() + Send {
    move || {
        let newest = queued.lock().unwrap().get_mut(index).and_then(Option::take);
        if let Some(region) = newest {
            apply(region);
        }
    }
}

/// A display can go between queueing a callback and running it. The shrink
/// already reset that overlay to resend, so its result is dropped. A regrown
/// slot is the same hidden window, so a late result there still holds.
#[cfg(any(test, not(target_os = "macos")))]
fn record_for_overlay<T>(per_overlay: &Mutex<Vec<T>>, index: usize, value: T) {
    if let Some(slot) = per_overlay.lock().unwrap().get_mut(index) {
        *slot = value;
    }
}

/// The frame loop: assemble a snapshot, tick the Engine, apply the `Frame`.
/// Webview and hit-test share a loop; the hit-test leads by up to one tick (src/interpolate.js).
// One over clippy's cap: Director config belongs here, not mixed with window geometry.
/// Decide which dialogue the Chat surface should show.
/// Returns the Harness's parsed dialogue if available,
/// otherwise falls back to the Engine's frame dialogue.
fn chat_dialogue<'a>(
    parsed_from_harness: Option<&'a str>,
    from_engine_frame: Option<&'a str>,
) -> Option<&'a str> {
    parsed_from_harness.or(from_engine_frame)
}

fn possession_window(roster: &Roster, id: &str, frames: &[Rect]) -> String {
    let index = roster
        .get(id)
        .and_then(|instance| {
            let feet = instance.feet();
            display_index_for((feet.x, feet.y), frames)
        })
        .unwrap_or(0);
    overlay_label(index)
}

fn hold_possession_keyboard(app: &tauri::AppHandle, window: &str, holding: bool) {
    let (flips, process_empty) = super::pill_focus::shared()
        .lock()
        .map(|mut pills| {
            let flips = pills.note_possession(window, holding);
            (flips, !pills.any_open())
        })
        .unwrap_or((Vec::new(), true));
    apply_keyboard_flips(app, flips, process_empty);
}

fn begin_possession(
    app: &tauri::AppHandle,
    session: &mut Option<possession::Session>,
    lives: &mut [InstanceState],
    id: &str,
    window: &str,
) {
    if session
        .as_ref()
        .is_some_and(|session| session.instance == id)
    {
        return;
    }
    if let Some(old) = session.take() {
        hold_possession_keyboard(app, &old.window, false);
    }
    *session = Some(possession::Session::start(id, window));
    if let Some(live) = lives.iter_mut().find(|live| live.id == id) {
        note_happened(&mut live.happened, Happened::PossessionStart);
        live.addressed = true;
    }
    hold_possession_keyboard(app, window, true);
    if let Some(overlay) = app.get_webview_window(window) {
        if let Err(why) = overlay_request_focus(overlay) {
            eprintln!("possession: {window} could not take the keyboard: {why}");
        }
    }
}

/// Only the overlay drawing the card hears keys, so the keyboard moves with the
/// card. A paused session only relabels: the user's app keeps focus.
fn follow_possession_display(
    app: &tauri::AppHandle,
    session: &mut possession::Session,
    window: String,
    now: Instant,
) {
    if session.window == window {
        return;
    }
    hold_possession_keyboard(app, &window, true);
    hold_possession_keyboard(app, &session.window, false);
    if !session.move_to(window.as_str(), now) {
        return;
    }
    if let Some(overlay) = app.get_webview_window(&window) {
        if let Err(why) = overlay_request_focus(overlay) {
            eprintln!("possession: {window} could not take the keyboard: {why}");
        }
    }
}

fn end_possession(
    app: &tauri::AppHandle,
    session: &mut Option<possession::Session>,
    roster: &mut Roster,
    lives: &mut [InstanceState],
    reason: possession::Release,
) {
    let Some(old) = session.take() else {
        return;
    };
    if let Some(instance) = roster.get_mut(old.instance.as_str()) {
        instance.set_possessed(false);
    }
    if let Some(live) = lives.iter_mut().find(|live| live.id == old.instance) {
        note_happened(&mut live.happened, Happened::PossessionEnd);
        live.addressed = true;
    }
    hold_possession_keyboard(app, &old.window, false);
    eprintln!("possession: {}", release_word(reason));
}

fn release_word(reason: possession::Release) -> &'static str {
    match reason {
        possession::Release::Escape => "escape",
        possession::Release::Menu => "release",
        possession::Release::Hide => "hide",
        possession::Release::Quit => "quit",
        possession::Release::FullscreenHide => "fullscreen",
        possession::Release::Removed => "removed",
    }
}

fn take_menu_effect(
    effect: MenuEffect,
    app: &tauri::AppHandle,
    session: &mut Option<possession::Session>,
    roster: &mut Roster,
    lives: &mut [InstanceState],
    id: &str,
    frames: &[Rect],
) {
    match effect {
        MenuEffect::Possession(true) => {
            if session
                .as_ref()
                .is_some_and(|session| session.instance != id)
            {
                end_possession(app, session, roster, lives, possession::Release::Menu);
            }
            let window = possession_window(roster, id, frames);
            begin_possession(app, session, lives, id, &window);
        }
        MenuEffect::Possession(false) => {
            end_possession(app, session, roster, lives, possession::Release::Menu);
        }
        MenuEffect::Hide => end_possession(app, session, roster, lives, possession::Release::Hide),
        MenuEffect::Quit => {
            end_possession(app, session, roster, lives, possession::Release::Quit);
            quit_now();
        }
        MenuEffect::None => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_frame_loop(
    app: tauri::AppHandle,
    mut roster: Roster,
    mut lives: Vec<InstanceState>,
    source: impl WindowSource + Send + Sync + 'static,
    displays: platform::DisplayCache,
    rules: Arc<Mutex<HideRules>>,
    covered: Vec<Rect>,
    director_run: DirectorRun,
    menu_channel: MenuChannel,
    extras: FrameExtras,
) {
    let MenuChannel {
        sender: menu_sender,
        receiver: menu_signals,
        quit_generation,
    } = menu_channel;
    thread::spawn(move || {
        // macOS only. The window-list read there costs milliseconds, so it runs
        // beside this loop and the tick copies the sample when it lands.
        // Other platforms stay inline.
        #[cfg(target_os = "macos")]
        let mut assembler = SnapshotAssembler::new(source).detach_poll();
        #[cfg(not(target_os = "macos"))]
        let mut assembler = SnapshotAssembler::new(source);
        let DirectorRun {
            mut config,
            settings: mut director,
            inspect,
        } = director_run;
        // Set on a first connection, cleared by the first successful wake or a lost
        // configuration, so "现在有东西可以应答了" waits for a Harness that
        // actually spawned.
        let mut pending_first_connection_message = false;
        let FrameExtras {
            settings,
            settings_path,
            characters,
            instances: instance_rows,
            ops,
            chat,
            mcp,
            caffeinate: caffeinate_rx,
        } = extras;
        let mut caffeinate_switch = crate::caffeinate::Caffeinate::new();
        let mut slots = completer::Slots::new();
        publish_instances(&roster, &instance_rows);
        let (mut tray_actions, mut last_menu) = {
            let installed: Vec<String> = characters.keys().cloned().collect();
            let current = lives
                .first()
                .map(|live| live.character.name.clone())
                .unwrap_or_default();
            let id = lives
                .first()
                .map(|live| live.id.clone())
                .unwrap_or_default();
            let settings_now = settings.lock().ok().map(|s| s.clone()).unwrap_or_default();
            let rules_now = rules.lock().ok();
            let description = describe_menu(
                &installed,
                &current,
                &roster,
                &id,
                rules_now.as_deref().unwrap_or(&HideRules::default()),
                menu_caffeinate(&settings_now, None),
                menu::MenuSurface::Tray,
            );
            (description.actions.clone(), Some(description))
        };
        let mut caffeinate_shown = None;
        let mut session: Option<possession::Session> = None;

        // Read once for every Instance: there is one desktop and one user, and
        // asking AppKit how long they have been idle once per character would be
        // the same answer bought several times.
        let mut desktop_sense = DesktopSense::default();
        let activity_source = platform::activity_source();
        let mut since_sense = Duration::ZERO;
        let mut last_activity: Option<Activity> = None;
        // Do Not Disturb and Go away states that availability tools requested.
        // The next tick applies them with the setters the context menu uses.
        let mut queued_switches: Vec<(Switch, bool)> = Vec::new();

        // One click-through flag per overlay, `None` until that overlay's first
        // decision so the first tick always applies.
        let mut ignoring: Vec<Option<bool>> = vec![None; covered.len()];
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut bounding = fidget_core::overlay_region::BoundingShapes::default();

        // Confirmed click-through per overlay, set on main thread when
        // toggle or mask apply succeeds. Frame thread checks to decide
        // when new toggle or mask apply is needed.
        #[cfg(not(unix))]
        let applied_ignoring: Arc<Mutex<Vec<Option<bool>>>> =
            Arc::new(Mutex::new(vec![None; covered.len()]));

        // The last instruction sent to each overlay and when, so a tick that
        // repeats one does not send it again. See the emit site for the
        // measurement that earns this.
        let mut last_frame: Vec<Option<(String, Instant)>> = vec![None; covered.len()];

        // EWMH configure retried until it succeeds: GTK may have no window
        // handle immediately after show(). Shared so the main thread can report.
        let configured = Arc::new(Mutex::new(vec![false; covered.len()]));

        // XShape mask retried until it succeeds. Do not set
        // ignore_cursor_events(false) until then, or the overlay becomes a
        // click-eater. Shared so the main thread can report.
        let mask_applied = Arc::new(Mutex::new(vec![false; covered.len()]));

        // Avoid queuing redundant main-thread posts every 16ms.
        #[cfg(not(target_os = "macos"))]
        let configure_in_flight = Arc::new(Mutex::new(vec![false; covered.len()]));
        #[cfg(not(target_os = "macos"))]
        let mask_in_flight = Arc::new(Mutex::new(vec![false; covered.len()]));
        #[cfg(not(unix))]
        let toggle_in_flight = Arc::new(Mutex::new(vec![false; covered.len()]));
        // The newest region each overlay wants. While an apply is in flight the
        // loop queues no other, so a frame emitted meanwhile would otherwise
        // land after a region older than its art.
        #[cfg(not(unix))]
        let queued_region: Arc<Mutex<Vec<Option<RegionParams>>>> =
            Arc::new(Mutex::new(vec![None; covered.len()]));

        // Cache last applied mask parameters to avoid rebuilding the region
        // every 16ms. Shared with the main thread, which writes the params back
        // here once update_input_region has accepted them.
        #[cfg(all(unix, not(target_os = "macos")))]
        let last_mask: Arc<Mutex<Vec<MaskParams>>> =
            Arc::new(Mutex::new(vec![Default::default(); covered.len()]));
        #[cfg(not(unix))]
        let last_mask: Arc<Mutex<Vec<RegionParams>>> =
            Arc::new(Mutex::new(vec![(Vec::new(), Vec::new()); covered.len()]));
        // Each Instance's draw trail, for a region that clips drawing: Windows
        // always, X11 only with no compositor (`composited` is false on Windows).
        #[cfg(not(target_os = "macos"))]
        let mut trails: std::collections::HashMap<InstanceId, DrawTrail> =
            std::collections::HashMap::new();

        // The displays the overlays cover, as setup left them. Shared with the
        // main thread, which is the only place that can change what they cover
        // and so the only place that knows when this is true again.
        let covered = Arc::new(Mutex::new(covered));

        // An XI2 listener is X11's only button source, and lets the frame loop
        // block when idle instead of polling at 16ms. It runs as long as the
        // loop does, latching button edges while the loop is active or hidden too.
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut input_events = platform::spawn_xi2_listener();
        // macOS: the same channel, fed by a mouse event tap once Input Monitoring is
        // on. Starts `None` so a leftover OS grant cannot listen before the first tick
        // reads the setting, which can flip while the loop runs.
        #[cfg(target_os = "macos")]
        let mut input_events: Option<platform::EventTap> = None;
        #[cfg(not(unix))]
        let mut input_events: Option<mpsc::Receiver<()>> = None;
        // Button edges only. The idle back-off still waits out motion, and a
        // press dragged off the sprite is hit-tested where the hook saw it.
        #[cfg(not(unix))]
        let mut press_wakes = platform::spawn_press_listener();

        let mut button_was_down = false;
        let mut sound_allowed = true;
        let mut do_not_disturb = false;
        let mut chat_ui = String::new();
        let mut chat_appearance = ChatAppearance::default();
        let mut ticks: u32 = 0;
        // Counted apart from `frame:` lines, so the tick rate can be read with
        // FIDGET_TRACE_FRAMES off and its per-tick print ruled out as the cause.
        let counting_ticks = tracing_cadence();

        if dev_flags::TRACE_BUBBLE.is_on() {
            let dnd = settings
                .lock()
                .ok()
                .map(|s| s.do_not_disturb)
                .unwrap_or(false);
            eprintln!("startup: dnd={}", if dnd { "on" } else { "off" });
        }
        let mut counted_ticks: u32 = 0;
        let mut counted_since = Instant::now();
        let mut last_tick = Instant::now();
        let mut turn_started = Instant::now();
        let mut tick_deadline = turn_started;
        let mut moving = true;
        let mut time_since_launch = Duration::ZERO;
        let mut tour_triggered = false;
        // Voice call state as last seen in the adapter's status file;
        // transitions drive the sprite (connected / ended on its own).
        // Seeded from the file so a restart mid-call replays nothing.
        let mut voice_seen = super::perception::voice_state();
        let mut voice_poll_acc = Duration::ZERO;
        let mut schedule_mode = scheduler::ScheduleMode::Active;
        // How long every resting sprite can wait for its next change, from the
        // last turn; `None` while one needs every tick. `armed_rest` is the wait
        // the loop actually slept to it, which the Engines coast across.
        let mut rest_wait: Option<Duration> = None;
        let mut armed_rest: Option<Duration>;
        let mut was_visible = true;
        let mut names_sent: Option<crate::names_hint::NamesHint> = None;

        let mut last_cursor: Option<(f64, f64)> = None;
        let mut last_sprite_rects: Vec<(i32, i32, i32, i32)> = Vec::new();
        let mut turn_plays: HashMap<String, VecDeque<fidget_core::turn_motion::Moment>> =
            HashMap::new();

        loop {
            // The tap follows the setting: checked and granted, it starts here and the
            // arms below block on it; unchecked, Drop stops the tap thread, back to
            // polling with back-off.
            #[cfg(target_os = "macos")]
            {
                let wanted = crate::consent::wanted(crate::consent::CapabilityId::InputMonitoring);
                if !wanted {
                    // Drop stops the tap thread. A grant revoked while the setting stays on is
                    // not caught here; the loop waits out the deadline below, the back-off it
                    // would have had anyway.
                    input_events = None;
                } else if input_events.is_none() && schedule_mode == scheduler::ScheduleMode::Idle {
                    // Idle only: asking TCC 60 times a second would cost more than the tap
                    // saves. With no tap an idle wait is at most 100ms in a rest and 1s
                    // otherwise, so a new grant is picked up about that fast.
                    input_events = platform::spawn_event_tap();
                }
            }

            // The soonest a sleeping Director or the desktop read is due.
            let next_director = lives
                .iter()
                .filter_map(|live| {
                    let remaining = live.pace.wait().saturating_sub(live.since_wake);
                    (!remaining.is_zero()).then_some(remaining)
                })
                .min()
                .unwrap_or(Duration::from_secs(3600));
            let quiet_deadline = next_director.min(SENSE_INTERVAL.saturating_sub(since_sense));

            // Active sleeps 16ms. Hidden sleeps and ignores input. Visible idle
            // waits for the doorbell, so a press, a reply or a chat line ends it,
            // or for a resting sprite's own next change.
            armed_rest = None;
            match (schedule_mode, was_visible) {
                (scheduler::ScheduleMode::Active, _) => {
                    let now = Instant::now();
                    tick_deadline =
                        scheduler::next_tick(ENGINE_TICK, tick_deadline, turn_started, now, moving);
                    // Still ticks keep the coalesced sleep and its slower rate.
                    if moving {
                        platform::sleep_precisely(tick_deadline - now);
                    } else {
                        thread::sleep(tick_deadline - now);
                    }
                }
                (scheduler::ScheduleMode::Idle, false) => thread::sleep(quiet_deadline),
                (scheduler::ScheduleMode::Idle, true) => {
                    let deadline =
                        rest_wait.map_or(quiet_deadline, |rest| rest.min(quiet_deadline));
                    // No motion listener (Wayland, Windows, macOS without Input
                    // Monitoring): poll at 100ms during a rest or within 48px of a
                    // sprite, else 1s, since click-through flips from this read.
                    let deadline = if input_events.is_some() {
                        deadline
                    } else if rest_wait.is_some()
                        || cursor_near_sprite(last_cursor, &last_sprite_rects)
                    {
                        deadline.min(Duration::from_millis(100))
                    } else {
                        deadline.min(Duration::from_secs(1))
                    };
                    armed_rest = rest_wait.map(|_| deadline);
                    // A rest prints no `frame:` lines while it waits, so the
                    // scenario helpers read this as the sprite having settled.
                    if armed_rest.is_some() && dev_flags::TRACE_FRAMES.is_on() {
                        eprintln!("rest: {}", deadline.as_millis());
                    }
                    doorbell::wait(deadline);
                    // Any ring, such as one per motion event, would otherwise turn
                    // the loop at the ring rate; no faster than an Active tick.
                    thread::sleep(
                        (turn_started + ENGINE_TICK).saturating_duration_since(Instant::now()),
                    );
                }
            }

            // After the wait, so a turn that ends early at a `continue` still
            // sleeps a whole tick next time rather than spinning.
            turn_started = Instant::now();

            // The listeners ring the doorbell, so their queues only say they are
            // alive. One that hung up is dropped; on macOS the next turn starts a
            // new tap if the setting is still on.
            if input_events
                .as_ref()
                .is_some_and(|events| hung_up(|| events.recv_timeout(Duration::ZERO)))
            {
                input_events = None;
            }
            #[cfg(not(unix))]
            if press_wakes
                .as_ref()
                .is_some_and(|wakes| hung_up(|| wakes.recv_timeout(Duration::ZERO)))
            {
                press_wakes = None;
            }

            // Read per tick: the Development tab can flip these while the
            // loop runs. Click-through is invisible; this trace is the only
            // way to watch it. Off unless asked; see scripts/verify-overlay.sh.
            let tracing = dev_flags::TRACE_HITTEST.is_on();

            // Likewise for the Frame: where the sprite is and what it is doing
            // is the loop's only output, and a screenshot cannot say whether it
            // got there by falling.
            let tracing_frames = dev_flags::TRACE_FRAMES.is_on();
            // And for what the Engine is playing. The frame line above says
            // which Animation is on screen but not what chose it: a `talk` is a
            // proposed Behavior, a cursor reaction and a Dwell alike.
            let tracing_engine = dev_flags::TRACE_ENGINE.is_on();
            // A click is two edges. The periodic hit-test line only prints on
            // a click-through flip or every two seconds, so a press that did
            // not flip left no record of whether the button was seen.
            let tracing_director = model::tracing();
            let tracing_clicks = tracing || tracing_frames || tracing_director;

            if dev_flags::DEBUG_IPC.is_on() {
                if let Some(live) = lives.first() {
                    let state_str = live
                        .last_state
                        .map(|s| format!("{:?}", s))
                        .unwrap_or_else(|| "None".to_string());
                    crate::debug::check_debug_commands(
                        (live.last_position.x as i32, live.last_position.y as i32),
                        &state_str,
                        &mut roster,
                    );
                }
            }

            let Ok(cursor) = app.cursor_position() else {
                #[cfg(not(unix))]
                platform::cursor_lost();
                continue;
            };

            // The windowing layer reports the global cursor against the
            // primary's scale, so that factor undoes it. From the cache:
            // asking a monitor means `NSScreen`, main-thread only.
            let displays = displays.read();
            let cursor_scale = displays.cursor_scale;

            // The Engine works in points; undoing the cursor's scale puts it in that space.
            // Computed once and reused for both hover detection (last_cursor) and hit tests.
            let cursor_points = fidget_core::engine::Point {
                x: cursor.x / cursor_scale,
                y: cursor.y / cursor_scale,
            };
            last_cursor = Some((cursor_points.x, cursor_points.y));

            ignoring.resize(displays.frames.len(), None);
            #[cfg(all(unix, not(target_os = "macos")))]
            bounding.fit(displays.frames.len());
            last_frame.resize(displays.frames.len(), None);
            configured
                .lock()
                .unwrap()
                .resize(displays.frames.len(), false);
            mask_applied
                .lock()
                .unwrap()
                .resize(displays.frames.len(), false);
            #[cfg(not(unix))]
            applied_ignoring
                .lock()
                .unwrap()
                .resize(displays.frames.len(), None);
            #[cfg(not(target_os = "macos"))]
            configure_in_flight
                .lock()
                .unwrap()
                .resize(displays.frames.len(), false);
            #[cfg(not(target_os = "macos"))]
            mask_in_flight
                .lock()
                .unwrap()
                .resize(displays.frames.len(), false);
            #[cfg(not(unix))]
            toggle_in_flight
                .lock()
                .unwrap()
                .resize(displays.frames.len(), false);
            #[cfg(not(unix))]
            queued_region
                .lock()
                .unwrap()
                .resize(displays.frames.len(), None);
            #[cfg(all(unix, not(target_os = "macos")))]
            last_mask
                .lock()
                .unwrap()
                .resize(displays.frames.len(), Default::default());
            #[cfg(not(unix))]
            last_mask
                .lock()
                .unwrap()
                .resize(displays.frames.len(), Default::default());

            // Wall time since the last tick that reached the Engine, not
            // since the last loop turn. `SnapshotAssembler` caps a long gap
            // so a skipped read or slept machine does not slingshot.
            let elapsed_ms = u32::try_from(last_tick.elapsed().as_millis()).unwrap_or(u32::MAX);
            last_tick = Instant::now();

            // Hit-test in shared space, not an overlay's: every overlay is
            // handed the same sprite in its own coordinates, so one answer
            // instead of one per window that could disagree.
            let cursor_at = (
                cursor_points.x.round() as i32,
                cursor_points.y.round() as i32,
            );

            // Drop a dismissed Instance before hit-testing: a pointer left
            // behind still counts as a gesture, and a mid-drag dismiss would
            // hold every other character's presses for as long as the button stayed down.
            lives.retain(|live| roster.get(&live.id).is_some());
            if session
                .as_ref()
                .is_some_and(|session| roster.get(&session.instance).is_none())
            {
                end_possession(
                    &app,
                    &mut session,
                    &mut roster,
                    &mut lives,
                    possession::Release::Removed,
                );
            }

            // Last tick's art is the one being hit-tested. A Character nobody
            // can see is not there to press, so the click reaches the window underneath.
            let visible = rules.lock().is_ok_and(|rules| rules.presence().visible);

            // Last tick's click-through decided whether the overlay could
            // hear this press. Passing through drops a lost pointerup. macOS
            // has no overlay witness to drop.
            let on_overlay =
                display_index_for((cursor_points.x, cursor_points.y), &displays.frames);
            #[cfg(not(target_os = "macos"))]
            if !visible
                || on_overlay
                    .is_none_or(|index| ignoring.get(index).copied().flatten() == Some(true))
            {
                platform::overlay_passes_clicks_through();
            }
            // A consuming read, once per tick and nowhere else. A second read eats the
            // edge.
            let buttons = platform::buttons_down();
            let held = buttons.primary;
            let secondary_held = buttons.secondary;
            let button_edge = match (button_was_down, held) {
                (false, true) => Some("down"),
                (true, false) => Some("up"),
                _ => None,
            };
            button_was_down = held;
            // A press is hit-tested where it began: a drag started within
            // a tick has moved the cursor off the sprite by now. One the
            // Windows hook kept from every other window goes to the Character
            // it hit, whatever this tick's art says.
            let pressing = button_edge == Some("down") || buttons.secondary;
            let recent = pressing.then(platform::press_point).flatten();
            let kept = pressing.then(platform::kept_press).flatten();
            let began = kept.as_ref().map(|kept| kept.at).or(recent);
            let press_at = began.map_or(cursor_at, |(x, y)| {
                (
                    (f64::from(x) / cursor_scale).round() as i32,
                    (f64::from(y) / cursor_scale).round() as i32,
                )
            });

            // Hover is told to the overlays and outlasts a frame that
            // drops the pixel under a still cursor. A press needs the pixel.
            let pressed: Vec<bool> = lives
                .iter_mut()
                .map(|live| {
                    let (hit, hovering) = live
                        .drawn_last
                        .as_ref()
                        .filter(|_| visible)
                        .and_then(|last| {
                            let art = live.character.draw(
                                last.frame.art_name(),
                                last.frame.animation_ms,
                                last.frame.ring_choice(),
                                last.frame.facing,
                            )?;
                            Some((
                                art.mask
                                    .hit(&last.rect, press_at.0, press_at.1, art.mirrored),
                                art.mask.hovers(
                                    &last.rect,
                                    cursor_at.0,
                                    cursor_at.1,
                                    art.mirrored,
                                    live.hovering,
                                ),
                            ))
                        })
                        .unwrap_or_default();
                    live.hovering = hovering;
                    hit || kept.as_ref().is_some_and(|kept| *kept.on == *live.id)
                })
                .collect();

            // One cursor, several sprites, at most one gesture. Decided
            // across every Instance first: two overlapping sprites would
            // both be picked up by one press.
            let gesturing = lives.iter().position(|live| live.pointer.gesturing());
            let target = press_target(&pressed, gesturing);
            if tracing_clicks {
                if let Some(edge) = button_edge {
                    let sprite = target
                        .and_then(|index| lives.get(index))
                        .and_then(|live| live.drawn_last.as_ref())
                        .map(|last| format!("({},{})", last.rect.x, last.rect.y))
                        .or_else(|| {
                            lives.first().and_then(|live| {
                                live.drawn_last.as_ref().map(|last| {
                                    format!("untargeted({},{})", last.rect.x, last.rect.y)
                                })
                            })
                        })
                        .unwrap_or_else(|| "none".to_string());
                    eprintln!(
                        "click: {edge} hits={pressed:?} target={target:?} \
                         cursor=({:.0},{:.0})->({},{}) press=({},{}) scale={:.1} \
                         visible={visible} sprite={sprite}",
                        cursor.x,
                        cursor.y,
                        cursor_at.0,
                        cursor_at.1,
                        press_at.0,
                        press_at.1,
                        cursor_scale,
                    );
                }
            }

            // Drain every menu signal this tick: a click and the close that
            // follows arrive together, and one-per-frame would leave the
            // Instance held for a tick after the menu was already gone.
            let mut chosen: Vec<String> = Vec::new();
            let mut menu_closed = false;
            loop {
                match menu_signals.try_recv() {
                    Ok(MenuSignal::Chose(id)) => chosen.push(id),
                    Ok(MenuSignal::Closed) => menu_closed = true,
                    Err(mpsc::TryRecvError::Empty) => break,
                    // Channel gone means nobody can pop a menu. End the hold:
                    // Verb::Menu every tick forever never moves again.
                    Err(mpsc::TryRecvError::Disconnected) => {
                        menu_closed = true;
                        break;
                    }
                }
            }

            // Which Instance a click belongs to is decided by which one's menu
            // carries the id, not by which one the cursor is over: the sprite is
            // free to have walked out from under its own menu.
            let mut picked: Vec<(InstanceId, menu::MenuAction)> = chosen
                .iter()
                .filter_map(|id| {
                    lives.iter().find_map(|live| {
                        live.menu_hold
                            .as_ref()
                            .and_then(|hold| hold.actions.get(id))
                            .map(|action| (live.id.clone(), action.clone()))
                    })
                })
                .collect();
            // Tray clicks have no menu_hold: the same ids land here, and the
            // first Instance is the one they apply to when nobody's menu is open.
            if picked.is_empty() {
                let target = lives
                    .first()
                    .map(|live| live.id.clone())
                    .unwrap_or_default();
                for id in &chosen {
                    match tray_actions.get(id) {
                        Some(action) => picked.push((target.clone(), action.clone())),
                        // Tray Quit ids carry a draw generation, so every
                        // Quit lands here. Other ids outlive a rebuild: one
                        // here is a row the current draw no longer has.
                        None => eprintln!("menu: {id} is on no open menu"),
                    }
                }
            }

            for (id, action) in &picked {
                let effect = apply_menu_action(
                    action.clone(),
                    &mut roster,
                    &mut lives,
                    &mut slots,
                    id,
                    &rules,
                    &settings,
                    &settings_path,
                    &characters,
                    &mut config,
                    &director,
                    &inspect,
                    &app,
                    cursor_points,
                    &displays.frames,
                    &displays.usable_frames,
                );
                take_menu_effect(
                    effect,
                    &app,
                    &mut session,
                    &mut roster,
                    &mut lives,
                    id,
                    &displays.frames,
                );
            }
            let any_switch_queued = !queued_switches.is_empty();
            let went_away = apply_switches(
                &mut queued_switches,
                &mut roster,
                &rules,
                &settings,
                &settings_path,
            );
            if went_away {
                // `take_menu_effect` does the same for the menu's Go away.
                end_possession(
                    &app,
                    &mut session,
                    &mut roster,
                    &mut lives,
                    possession::Release::Hide,
                );
            }
            let acted = !picked.is_empty() || any_switch_queued;
            if acted {
                // Sprite and tray share this persist so a rename survives restart.
                remember_instances(&roster, &settings, &settings_path);
            }

            let mut settings_ops = false;
            let mut reload_chat = false;
            while let Ok(op) = ops.try_recv() {
                settings_ops = true;
                match op {
                    SettingsOp::Spawn { character, name } => {
                        spawn_live(
                            &mut roster,
                            &mut lives,
                            &characters,
                            &character,
                            name,
                            &config,
                            &director,
                        );
                    }
                    SettingsOp::Dismiss { id } => {
                        if session
                            .as_ref()
                            .is_some_and(|session| session.instance == id)
                        {
                            end_possession(
                                &app,
                                &mut session,
                                &mut roster,
                                &mut lives,
                                possession::Release::Removed,
                            );
                        }
                        roster.dismiss(&id);
                        lives.retain(|live| live.id != id);
                        slots.abandon(&id);
                        session_log::forget(&app, &id);
                        close_chat(&app, &id);
                    }
                    SettingsOp::SwitchAll { character } => {
                        if let Some(loaded) = characters.get(&character).cloned() {
                            let ids: Vec<_> = lives.iter().map(|live| live.id.clone()).collect();
                            for id in ids {
                                switch_instance(
                                    &mut roster,
                                    &mut lives,
                                    &mut slots,
                                    &id,
                                    Arc::clone(&loaded),
                                    &config,
                                    &director,
                                    &app,
                                );
                                let (chat_ui, chat_appearance) = settings
                                    .lock()
                                    .ok()
                                    .map(|s| (s.chat_ui.clone(), s.chat_appearance))
                                    .unwrap_or_else(|| {
                                        ("minimal".to_string(), ChatAppearance::System)
                                    });
                                if let Ok(inspect) = inspect.lock() {
                                    push_chat_opening(
                                        &app,
                                        &roster,
                                        &id,
                                        &inspect,
                                        &characters,
                                        &chat_ui,
                                        chat_appearance,
                                    );
                                }
                            }
                        } else {
                            eprintln!("settings: no Character named {character}");
                        }
                    }
                    SettingsOp::Retarget {
                        settings,
                        enabled,
                        proactive_allowed,
                        configured,
                        attached,
                    } => {
                        // What every live `Pace` was built from, and the only
                        // way to tell an edited wake interval from a Retarget
                        // that changed the host and left the interval alone.
                        let was_first = config.ambient_first;
                        // Nothing could answer a moment ago, so the session
                        // starting here is the first one rather than a
                        // replacement. Read before `config` is rebuilt.
                        let first_connection = !config.configured && configured;
                        let lost_configuration = config.configured && !configured;
                        director = settings;
                        config = model::config_from(&director, attached);
                        config.enabled = enabled;
                        config.proactive_allowed = proactive_allowed;
                        config.configured = configured;
                        // Nothing can answer anymore, so no first connection is pending.
                        if lost_configuration {
                            pending_first_connection_message = false;
                        }
                        if let Ok(mut inspect) = inspect.lock() {
                            inspect.enabled = config.enabled;
                            inspect.configured = config.configured;
                            inspect.proactive_wakes = config.proactive_allowed;
                            // A Retarget is how the endpoint moves, so it is
                            // also how the Chat header stops naming the old
                            // one.
                            inspect.model = director.model.clone();
                            inspect.host = model::host_of(&director.base_url);
                        }
                        let interval_moved = config.ambient_first != was_first;
                        for live in &mut lives {
                            // `Pace` took the interval at spawn. Back to
                            // `first` with a rebuilt config: the character on a
                            // two-hour wait is the one whose owner asked for shorter.
                            if interval_moved {
                                live.pace = paced(&config, &live.character);
                            }
                            retarget_for_settings(
                                &app,
                                &mut slots,
                                live,
                                &director,
                                configured,
                                first_connection,
                                &mut pending_first_connection_message,
                            );
                        }
                    }
                    SettingsOp::ReloadChat => reload_chat = true,
                    SettingsOp::NewSession => {
                        for live in &mut lives {
                            // Same Completer, same Character, same Blank AI.
                            // The only thing thrown away is the conversation.
                            replace_session(
                                &app,
                                &mut slots,
                                live,
                                &director,
                                config.configured,
                                "已开始新会话",
                                HarnessSession::Drop,
                            );
                        }
                    }
                    SettingsOp::ChatUIChanged { chat_ui } => {
                        crate::glass::wear_all(&app, &chat_ui);
                        for live in &lives {
                            let _ = app.emit_to(chat_label(&live.id), CHAT_UI_EVENT, &chat_ui);
                        }
                    }
                    SettingsOp::ChatAppearanceChanged { chat_appearance } => {
                        for live in &lives {
                            let _ = app.emit_to(
                                chat_label(&live.id),
                                CHAT_APPEARANCE_EVENT,
                                &chat_appearance,
                            );
                        }
                    }
                }
                remember_instances(&roster, &settings, &settings_path);
            }
            publish_instances(&roster, &instance_rows);
            // After publish so the Settings roster reads the post-switch
            // InstanceRow, not the one from last tick. Menu clicks and tool
            // switches never set `settings_ops`.
            if settings_ops || acted {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    platform::refresh_settings(&handle);
                });
            }

            // A Chat line sets `addressed` and `happened` the way a Poke does.
            // No call starts here: the frame loop can never wait on one.
            while let Ok(msg) = chat.try_recv() {
                let line = match msg {
                    ChatMsg::Said(line) => line,
                    ChatMsg::InboundWake(wake) => {
                        // Inbound wake triggers a Director wake so the dialogue participates
                        // in Pace and reaches Chat/bubble/Behaviors.
                        if let Some(live) = lives.iter_mut().find(|live| live.id == wake.instance) {
                            live.addressed = true;
                            live.happened = Happened::Proactive;
                            let _ = app.emit_to(
                                chat_label(&wake.instance),
                                CHAT_EVENT,
                                ChatReply {
                                    said: Some(wake.dialogue),
                                    busy: false,
                                    reacting_to: Some(director::unprompted_ai()),
                                    you: false,
                                    thought: false,
                                    at: Some(
                                        SystemTime::now()
                                            .duration_since(UNIX_EPOCH)
                                            .map_or(0, |since| since.as_millis() as u64),
                                    ),
                                    error: None,
                                    failure: None,
                                    notice: None,
                                    superseded_by: None,
                                    streaming: false,
                                },
                            );
                        }
                        continue;
                    }
                    ChatMsg::Listening(id) => {
                        if let Some(live) = lives.iter_mut().find(|live| live.id == id) {
                            live.status_last = None;
                        }
                        names_sent = None;
                        continue;
                    }
                    // A saved Instance Prompt. Already inside the bound, which
                    // `chat_prompt` is where a refusal can still be read.
                    ChatMsg::Wrote(written) => {
                        if !roster.set_prompt(&written.instance, written.text.clone()) {
                            eprintln!("chat: no Instance {} to write for", written.instance);
                            continue;
                        }
                        // The id this text is keyed to is persisted with it, or
                        // the next launch mints another and loses it (ADR-0012).
                        remember_instances(&roster, &settings, &settings_path);

                        // The Character Prompt is the opening turn. This session
                        // opened without these words, so they take effect at the
                        // next wake rather than by re-asking (ADR-0012).
                        let why = "实例提示词已更改";
                        if let Some(live) =
                            lives.iter_mut().find(|live| live.id == written.instance)
                        {
                            replace_session(
                                &app,
                                &mut slots,
                                live,
                                &director,
                                config.configured,
                                why,
                                HarnessSession::Drop,
                            );
                        } else {
                            // No live Completer to retarget. The transcript still ends.
                            session_log::new_session(&app, &written.instance, why);
                        }
                        // A prompt layer changing is exactly what a user needs
                        // to find later. `chars` rather than the body, as the
                        // `prompt` event already does.
                        crate::action_log::append(
                            &fidget_core::paths::data_dir(),
                            "instance-prompt",
                            serde_json::json!({
                                "instance": written.instance,
                                "chars": written.text.chars().count(),
                            }),
                        );
                        let (chat_ui, chat_appearance) = settings
                            .lock()
                            .ok()
                            .map(|s| (s.chat_ui.clone(), s.chat_appearance))
                            .unwrap_or_else(|| ("minimal".to_string(), ChatAppearance::System));
                        if let Ok(inspect) = inspect.lock() {
                            push_chat_opening(
                                &app,
                                &roster,
                                &written.instance,
                                &inspect,
                                &characters,
                                &chat_ui,
                                chat_appearance,
                            );
                        }
                        continue;
                    }
                };
                let Some(live) = lives.iter_mut().find(|live| live.id == line.instance) else {
                    // Dismissed between the send and this drain. Answered
                    // anyway, so if this beats the window closing it stops a
                    // caret rather than leaving it spinning.
                    eprintln!("chat: no Instance {} to speak to", line.instance);
                    let _ = app.emit_to(
                        chat_label(&line.instance),
                        CHAT_EVENT,
                        ChatReply {
                            said: None,
                            busy: false,
                            reacting_to: None,
                            you: false,
                            thought: false,
                            at: None,
                            error: None,
                            failure: None,
                            notice: None,
                            superseded_by: None,
                            streaming: false,
                        },
                    );
                    continue;
                };

                // Answer an unaskable line here rather than park it:
                // `happened` is one slot only a wake clears. Displays
                // asleep is not this case: a line taken first is asked when they wake.
                let askable = config.enabled && live.model.is_some();
                if !askable {
                    let _ = app.emit_to(
                        chat_label(&live.id),
                        CHAT_EVENT,
                        ChatReply {
                            said: None,
                            busy: false,
                            reacting_to: None,
                            you: false,
                            thought: false,
                            at: None,
                            error: None,
                            failure: None,
                            notice: None,
                            superseded_by: None,
                            streaming: false,
                        },
                    );
                    continue;
                }

                // A second line in the same tick has nowhere to go:
                // `happened` is one slot. Refused rather than overwrite;
                // a wake already on the wire is ADR-0016, not this case.
                if matches!(live.happened, Happened::Chat(_)) {
                    let _ = app.emit_to(
                        chat_label(&line.instance),
                        CHAT_EVENT,
                        ChatReply {
                            said: None,
                            busy: true,
                            reacting_to: None,
                            you: false,
                            thought: false,
                            at: None,
                            error: None,
                            failure: None,
                            notice: None,
                            superseded_by: None,
                            streaming: false,
                        },
                    );
                    continue;
                }
                let at = SystemTime::now();
                session_log::log_you(&app, &live.id, &line.text, at);
                // The Chat surface draws a line it typed itself. A quick
                // message is typed on the overlay, so an open window is told
                // or the question only appears the next time Chat opens.
                if line.echo {
                    let at_ms = at
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |since| since.as_millis() as u64);
                    let _ = app.emit_to(
                        chat_label(&live.id),
                        CHAT_EVENT,
                        ChatReply {
                            said: Some(line.text.clone()),
                            busy: false,
                            reacting_to: None,
                            you: true,
                            thought: false,
                            at: Some(at_ms),
                            error: None,
                            failure: None,
                            notice: None,
                            superseded_by: None,
                            streaming: false,
                        },
                    );
                }
                live.addressed = true;
                live.happened = Happened::Chat(line.text);
                live.chat_said = true;
            }

            // A `tools/call` from the attached Harness, here because the `Roster` and
            // `ExpressionHandle` are. A queued proposal reaches the screen next tick.
            let caffeinate_configured = settings
                .lock()
                .map(|settings| settings.caffeinate_flags())
                .unwrap_or(Err(fidget_core::caffeinate::Empty));
            caffeinate_switch.set_flags(caffeinate_configured);
            while let Ok(call) = mcp.try_recv() {
                let excluded = settings
                    .lock()
                    .map(|settings| settings.excluded_applications.clone())
                    .unwrap_or_default();
                let mut availability = Availability::read(
                    &mut lives,
                    &roster,
                    &rules,
                    &config,
                    last_activity.as_ref(),
                    &mut queued_switches,
                );
                answer_tool_call(
                    call,
                    &mut roster,
                    &characters,
                    assembler.source(),
                    excluded,
                    &displays,
                    Some(&mut caffeinate_switch),
                    Some(&mut availability),
                );
            }
            let (caffeinate_fact, caffeinate_drawn) = {
                let mut requests = Vec::new();
                while let Ok(request) = caffeinate_rx.try_recv() {
                    requests.push(request);
                }
                let fact = caffeinate_switch.tick(&requests).fact;
                let drawn = caffeinate_frame(fact, caffeinate_configured);
                for note in caffeinate_switch.take_notes() {
                    let text = note.text();
                    // scripts/verify-caffeinate-win.ps1 waits on this line.
                    eprintln!("caffeinate: {text}");
                    for live in &lives {
                        emit_chat_notice(&app, &live.id, text.clone());
                    }
                }
                (Some(fact), Some(drawn))
            };
            note_caffeinate_view(
                &app,
                lives.iter().map(|live| live.id.as_str()),
                &mut caffeinate_shown,
                caffeinate_drawn.clone(),
            );

            {
                let installed: Vec<String> = characters.keys().cloned().collect();
                let current = lives
                    .first()
                    .map(|live| live.character.name.clone())
                    .unwrap_or_default();
                let id = lives
                    .first()
                    .map(|live| live.id.clone())
                    .unwrap_or_default();
                let settings_now = settings.lock().ok().map(|s| s.clone()).unwrap_or_default();
                mcp_resources::publish_excluded(&settings_now.excluded_applications);
                let rules_now = rules.lock().ok();
                let description = describe_menu(
                    &installed,
                    &current,
                    &roster,
                    &id,
                    rules_now.as_deref().unwrap_or(&HideRules::default()),
                    menu_caffeinate(&settings_now, caffeinate_drawn.as_ref()),
                    menu::MenuSurface::Tray,
                );
                let notice = crate::names_hint::live();
                if notice.armed() {
                    let push = notice.publish(&settings_now);
                    if names_sent != Some(push.hint) {
                        names_sent = Some(push.hint);
                        for live in &lives {
                            let _ =
                                app.emit_to(chat_label(&live.id), crate::names_hint::EVENT, push);
                        }
                    }
                }
                if let Some(description) = menu::replace_if_changed(&mut last_menu, description) {
                    tray_actions = description.actions.clone();
                    let handle = app.clone();
                    let generation = Arc::clone(&quit_generation);
                    let _ = app.run_on_main_thread(move || {
                        // Bump on this thread, immediately before set_menu: the
                        // teardown click muda fires is then the previous
                        // generation, so a real Quit cannot land in the hop.
                        let next_quit = generation.fetch_add(1, Ordering::SeqCst) + 1;
                        if let Some(state) = handle.try_state::<TrayHandle>() {
                            if let Ok(guard) = state.0.lock() {
                                if let Some(icon) = guard.as_ref() {
                                    if let Err(why) =
                                        tray::refresh(icon, &handle, &description, next_quit)
                                    {
                                        eprintln!("tray: {why}");
                                    }
                                }
                            }
                        }
                    });
                }
            }

            if let Ok(settings) = settings.lock() {
                config.proactive_allowed = settings.proactive_wakes;
                config.apply_switch(settings.director_enabled);
                let dnd = settings.do_not_disturb;
                do_not_disturb = dnd;
                // Reread every tick, like the flags above, so a mute in
                // Settings lands on the next frame and not the next launch.
                sound_allowed = settings.sound_allowed();
                if chat_ui != settings.chat_ui {
                    chat_ui.clone_from(&settings.chat_ui);
                }
                chat_appearance = settings.chat_appearance;
                if let Ok(mut inspect) = inspect.lock() {
                    inspect.enabled = config.enabled;
                    inspect.proactive_wakes = settings.proactive_wakes;
                }
                drop(settings);
                for (id, _) in roster.list() {
                    if let Some(instance) = roster.get_mut(&id) {
                        instance.set_do_not_disturb(dnd);
                    }
                }
            }

            if reload_chat {
                let (chat_ui, chat_appearance) = settings
                    .lock()
                    .ok()
                    .map(|s| (s.chat_ui.clone(), s.chat_appearance))
                    .unwrap_or_else(|| ("minimal".to_string(), ChatAppearance::System));
                if let Ok(mut inspect) = inspect.lock() {
                    inspect.harness = harness::attached().map(|session| session.inspect());
                    push_chat_openings(
                        &app,
                        &roster,
                        &inspect,
                        &characters,
                        &chat_ui,
                        chat_appearance,
                    );
                }
            }

            if menu_closed {
                for live in lives.iter_mut() {
                    live.menu_hold = None;
                }
            }

            // Asked for here, posted after this tick's frames are emitted.
            // The Menu cue is a one-tick pulse, and `popup_menu_at` shares the
            // main thread the webview needs — asking first starves the pulse.
            let mut pending_menus = Vec::new();

            for (index, live) in lives.iter_mut().enumerate() {
                // Only the Instance the press belongs to is told the cursor is
                // over it. The rest still get time: a pointer that stopped
                // being told would measure the next gesture's velocity over the gap.
                let was_gesturing = live.pointer.gesturing();
                // The mask hit used where the button went down. Travel has to
                // start there too, or a drag that finished before this tick
                // looks like a still press.
                if target == Some(index) && button_edge == Some("down") {
                    live.pointer.began_at(fidget_core::engine::Point {
                        x: f64::from(press_at.0),
                        y: f64::from(press_at.1),
                    });
                }
                live.verbs = live.pointer.update(
                    target == Some(index),
                    held,
                    secondary_held,
                    cursor_points,
                    elapsed_ms,
                );
                // A click that lands while paused resumes. It is not a Poke.
                // A drag that keeps going is still a Grab.
                if let Some(session) = session
                    .as_mut()
                    .filter(|session| session.instance == live.id)
                {
                    if !was_gesturing && live.pointer.gesturing() && session.press() {
                        if let Some(overlay) = app.get_webview_window(&session.window) {
                            if let Err(why) = overlay_request_focus(overlay) {
                                eprintln!(
                                    "possession: {} could not take the keyboard: {why}",
                                    session.window
                                );
                            }
                        }
                    }
                    if session.swallow_click {
                        let grabbing = live.verbs.iter().any(|verb| matches!(verb, Verb::Grab));
                        let clicking = live
                            .verbs
                            .iter()
                            .any(|verb| matches!(verb, Verb::Poke | Verb::Summon));
                        if grabbing || clicking {
                            if clicking {
                                live.verbs
                                    .retain(|verb| !matches!(verb, Verb::Poke | Verb::Summon));
                            }
                            live.pointer.discard_unsettled_poke();
                            session.swallow_click = false;
                        }
                    }
                }

                if tracing_clicks && !live.verbs.is_empty() {
                    eprintln!("verbs: {} {:?}", live.id, live.verbs);
                }

                // A menu already open holds the Instance still: Verb::Menu is
                // re-injected every tick. Nothing here waits — blocking would
                // stop every other Instance too.
                if let Some(hold) = live.menu_hold.as_mut() {
                    hold.elapsed += Duration::from_millis(u64::from(elapsed_ms));
                    if hold.elapsed >= MENU_HOLD_TIMEOUT {
                        eprintln!("menu: hold expired without a close, releasing {}", live.id);
                        live.menu_hold = None;
                    } else if !live.verbs.iter().any(|verb| matches!(verb, Verb::Menu)) {
                        live.verbs.push(Verb::Menu);
                    }
                } else if live.verbs.iter().any(|verb| matches!(verb, Verb::Menu)) {
                    // Same names the cache is keyed by. Folder stems (`trump`)
                    // are not Character names (`Trump`); looking up a stem
                    // would silently refuse the switch.
                    let installed: Vec<String> = characters.keys().cloned().collect();

                    // The Engine's own answer rather than a copy of it, so the
                    // checkbox cannot disagree with what the character is doing.
                    let settings_now = settings.lock().ok().map(|s| s.clone()).unwrap_or_default();
                    let rules_now = rules.lock().ok();
                    let description = describe_menu(
                        &installed,
                        &live.character.name,
                        &roster,
                        &live.id,
                        rules_now.as_deref().unwrap_or(&HideRules::default()),
                        menu_caffeinate(&settings_now, caffeinate_drawn.as_ref()),
                        menu::MenuSurface::Sprite,
                    );

                    // The overlay the cursor is on, and where in it the cursor
                    // is. A menu is positioned in a window's coordinates, and
                    // there is one window per display.
                    let on_display =
                        display_index_for((cursor_points.x, cursor_points.y), &displays.frames);

                    match on_display.and_then(|index| {
                        displays
                            .frames
                            .get(index)
                            .map(|frame| (overlay_label(index), *frame))
                    }) {
                        Some((label, frame)) => {
                            let frame = drawn_frame(frame, platform::overlay_origin(&label));
                            let at = tauri::LogicalPosition::new(
                                cursor_points.x - frame.x,
                                cursor_points.y - frame.y,
                            );

                            // The description is owned Strings and bools, which
                            // is what lets it cross to the main thread. Posted
                            // after emit, not here: see `pending_menus`.
                            pending_menus.push((live.id.clone(), description, label, at));
                        }
                        None => eprintln!("menu: the cursor is on no known display"),
                    }
                }

                // Grab is on every held tick. Only the first tick of a hold is a
                // pick-up; the rest would otherwise name every dragging wake a Grab.
                let grab_started = live.verbs.iter().any(|verb| matches!(verb, Verb::Grab))
                    && live.last_state != Some(State::Dragged);
                if let Some(what) = touched(&live.verbs, grab_started, live.pointer.poke_settled())
                {
                    live.recency.heard(&what);
                    note_happened(&mut live.happened, what);
                }

                // Opening the surface is all the Shell adds to a Summon;
                // the verb stays on `live` for the Engine. Here because
                // `std::mem::take` empties the vec below.
                if live.verbs.iter().any(|verb| matches!(verb, Verb::Summon)) {
                    let instance = roster.get(&live.id);
                    let title = instance
                        .map(|instance| instance.name.clone())
                        .unwrap_or_else(|| live.character.name.clone());
                    open_chat(
                        &app,
                        &live.id,
                        title,
                        instance.map(|instance| instance.feet()),
                    );
                }
            }

            // The Director's clock is the same elapsed time the Engine is
            // given, so a stalled loop wakes it once, not in a burst. Firing
            // subtracts one interval rather than zeroing (see `SnapshotAssembler`).
            let elapsed = Duration::from_millis(u64::from(elapsed_ms));
            since_sense += elapsed;
            time_since_launch += elapsed;

            // First-run tour: 25s after launch, a Speech bubble on the first
            // Instance teaching the three gestures. Once, and only if the user
            // has not already Summoned and Do Not Disturb is off.
            if !tour_triggered && time_since_launch.as_secs() >= 25 && !lives.is_empty() {
                let should_show_tour = {
                    let settings_guard = settings.lock();
                    settings_guard
                        .as_ref()
                        .is_ok_and(|s| !s.first_run_tour_shown && !s.do_not_disturb)
                };

                if should_show_tour {
                    if let Some(first_live) = lives.first() {
                        let already_opened = app
                            .get_webview_window(&chat_label(&first_live.id))
                            .is_some();

                        if !already_opened {
                            if let Some(instance) = roster.get_mut(&first_live.id) {
                                instance.enqueue(tour_proposal());
                            }

                            if let Ok(mut settings_guard) = settings.lock() {
                                settings_guard.first_run_tour_shown = true;
                                drop(settings_guard);
                                if let Err(why) =
                                    super::settings::flush_settings(&settings, &settings_path)
                                {
                                    eprintln!("settings: {why}");
                                }
                            }
                            eprintln!("tour: first-run gesture tour shown as Speech bubble");
                        }
                    }
                }
                tour_triggered = true;
            }

            // Voice call transitions, polled from the adapter's status
            // file twice a second. The menu click already played the
            // pick-up / hang-up animation; here only the changes nobody
            // clicked for: transport ready (connecting -> on) and the
            // call ending on its own (idle or cap, -> off).
            voice_poll_acc += elapsed;
            if voice_poll_acc >= Duration::from_millis(500) {
                voice_poll_acc = Duration::ZERO;
                let now = super::perception::voice_state();
                if now != voice_seen {
                    use super::perception::VoiceState;
                    let proposal = match (voice_seen, now) {
                        (VoiceState::Connecting, VoiceState::On) => {
                            Some(("通话中", "接通啦"))
                        }
                        (_, VoiceState::Off)
                            if !super::perception::take_menu_hangup() =>
                        {
                            Some(("挂电话", "挂断了"))
                        }
                        _ => {
                            // Menu-initiated hang-up already animated;
                            // consume its note so a later self-ending
                            // call still animates.
                            if now == VoiceState::Off {
                                super::perception::take_menu_hangup();
                            }
                            None
                        }
                    };
                    if let (Some((behavior, line)), Some(first_live)) =
                        (proposal, lives.first())
                    {
                        if let Some(instance) = roster.get_mut(&first_live.id) {
                            instance.enqueue(BehaviorProposal {
                                behavior: behavior.to_string(),
                                dialogue: Some(line.to_string()),
                                direction: None,
                                source: fidget_core::engine::AnimationSource::UserInvoked,
                            });
                        }
                        eprintln!("voice: {voice_seen:?} -> {now:?}, played {behavior}");
                    }
                    voice_seen = now;
                } else if now != super::perception::VoiceState::Off
                    && !super::perception::menu_hangup_noted()
                {
                    // She holds the phone for the whole connect and the
                    // whole call. The behavior loops itself in the
                    // manifest; re-enqueueing each poll is the guard
                    // that puts the phone back after anything (a poke,
                    // a reply's gesture) briefly took the screen. No
                    // dialogue: the transition lines already spoke.
                    let behavior = match now {
                        super::perception::VoiceState::Connecting => "接电话",
                        _ => "通话中",
                    };
                    if let Some(first_live) = lives.first() {
                        if let Some(instance) = roster.get_mut(&first_live.id) {
                            instance.enqueue(BehaviorProposal {
                                behavior: behavior.to_string(),
                                dialogue: None,
                                direction: None,
                                source: fidget_core::engine::AnimationSource::UserInvoked,
                            });
                        }
                    }
                }
            }

            // One reading of the user for every Instance, taken before any of
            // them is ticked so they all wake against the same desktop. A read
            // per character would be the same two AppKit calls bought N times.
            let sensed = if since_sense >= SENSE_INTERVAL {
                since_sense = since_sense.saturating_sub(SENSE_INTERVAL);
                let mut activity = desktop_sense.read(&activity_source, &SystemClock);
                if let Ok(settings) = settings.lock() {
                    withhold_names(
                        &mut activity,
                        crate::consent::usable(
                            crate::consent::CapabilityId::WindowNames,
                            crate::consent::live(),
                        ),
                        &DenyList {
                            excluded_applications: settings.excluded_applications.clone(),
                        },
                    );
                }
                last_activity = Some(activity.clone());
                Some(activity)
            } else {
                None
            };
            let displays_asleep = last_activity
                .as_ref()
                .is_some_and(|activity| activity.displays_asleep);

            // Assembled once and handed to every Instance. Asking once per
            // Instance would poll the window server N times for one answer.
            let mut world = assembler.assemble(elapsed_ms, cursor_points, Vec::new());
            let tick_ms = world.elapsed_ms;

            // Whole display frames, not the usable ones physics runs in: the
            // reserved strips are the difference between fullscreen and zoomed.
            // Rectangles only; `visibility` has no use for which window it is.
            let rects: Vec<_> = world.windows.iter().map(|window| window.rect).collect();
            let desktop = Desktop {
                fullscreen: fullscreen_displays(&rects, &displays.frames),
            };

            // Visibility before instance ticks, so scheduler::mode gets the real answer.
            let mut possession_release = None;
            let (presence, hide_in_fullscreen) = rules
                .lock()
                .map(|mut rules| {
                    if let Some(change) = rules.update(&desktop) {
                        eprintln!(
                            "presence: {} over {}ms",
                            if change.visible { "shown" } else { "hidden" },
                            change.fade_ms,
                        );
                        if !change.visible {
                            possession_release = Some(if rules.is_away() {
                                possession::Release::Hide
                            } else {
                                possession::Release::FullscreenHide
                            });
                        }
                    }
                    (rules.presence(), rules.hide_in_fullscreen())
                })
                .unwrap_or((
                    Change {
                        visible,
                        fade_ms: 0,
                    },
                    false,
                ));
            if let Some(reason) = possession_release {
                end_possession(&app, &mut session, &mut roster, &mut lives, reason);
            }
            // Already hidden, including a possess clicked while away: the
            // change above does not fire again, and a hidden sprite is not possessed.
            if !presence.visible && session.is_some() {
                let away = rules.lock().map(|rules| rules.is_away()).unwrap_or(false);
                end_possession(
                    &app,
                    &mut session,
                    &mut roster,
                    &mut lives,
                    if away {
                        possession::Release::Hide
                    } else {
                        possession::Release::FullscreenHide
                    },
                );
            }

            let possession_now = Instant::now();
            let possession_edges = possession::take_edges();
            if let Some(session) = session.as_mut() {
                for edge in &possession_edges {
                    session.apply(edge, possession_now);
                }
            }

            // Teleport, as Bring does: a walk would parade the sprite across the app
            // it is leaving. A held sprite stays in the hand until let go.
            if hide_in_fullscreen && desktop.fullscreen.contains(&true) {
                let widths: Vec<(InstanceId, f64)> = lives
                    .iter()
                    .filter(|live| !live.pointer.grabbing())
                    .map(|live| (live.id.clone(), sprite_width(&live.character)))
                    .collect();
                bring_roster_off_fullscreen(
                    &mut roster,
                    &widths,
                    &displays.frames,
                    &displays.usable_frames,
                    &desktop,
                );
            }

            let mut placed: Vec<Placed> = Vec::with_capacity(lives.len());
            last_sprite_rects.clear();
            turn_plays
                .retain(|id, queued| !queued.is_empty() && lives.iter().any(|live| live.id == *id));

            // The window list is re-read at the frame rate while any Instance is
            // riding a moving window. One riding character is reason enough: the
            // others cost nothing extra, the read being shared.
            let mut riding = false;

            // Idle means all visible instances are grounded/perched with no
            // behavior playing, asleep, or hidden.
            let mut any_needs_active = false;
            rest_wait = None;
            let mut any_moving = false;

            // Whether the cursor is over any Instance's art. Click-through is
            // per overlay, so one sprite under the cursor is enough; the press
            // is then routed to that one Instance.
            let mut over_sprite = false;

            if let Some(session) = harness::attached() {
                for (id, moment) in session.take_plays() {
                    turn_plays.entry(id).or_default().push_back(moment);
                }
            }

            for live in lives.iter_mut() {
                let Some(instance) = roster.get_mut(&live.id) else {
                    continue;
                };

                let feet = (live.last_position.x, live.last_position.y);
                let owner_drew = bubble_owner(feet, &displays.frames)
                    .is_some_and(|index| platform::overlay_drew(&overlay_label(index), &live.id));
                let runs = live
                    .first_draw
                    .runs(&live.id, elapsed, owner_drew, presence.visible);
                // Shadowed for the rest of this turn, so every clock below holds
                // with the Engine while the spawn pose waits for its first draw.
                let (elapsed, elapsed_ms) = if runs {
                    (elapsed, elapsed_ms)
                } else {
                    (Duration::ZERO, 0)
                };
                world.elapsed_ms = if elapsed_ms == 0 { 0 } else { tick_ms };
                // A capped tick hands the Engine at most `tick_ms` of a rest the
                // loop slept through to its deadline. The rest of the wait coasts.
                if let Some(armed) = armed_rest.filter(|_| elapsed_ms > 0) {
                    let slept =
                        elapsed_ms.min(u32::try_from(armed.as_millis()).unwrap_or(u32::MAX));
                    instance.coast(slept.saturating_sub(world.elapsed_ms));
                }

                if let Some(moment) = turn_plays
                    .get_mut(&live.id)
                    .and_then(|queued| queued.pop_front())
                {
                    instance.play_moment(moment);
                }

                live.since_wake += elapsed;
                live.since_state += elapsed;
                if !displays_asleep {
                    live.since_proactive += elapsed;
                }

                let mut proposal = None;
                let arrived = match slots.take(&live.id) {
                    Some(completer::Arrived::Answered(answered)) => Some(*answered),
                    // A line with no Behavior, so `talk` plays while it grows.
                    // The reply's own Behavior is applied when it lands. The same
                    // dialogue updates the Chat row so both surfaces stream together.
                    Some(completer::Arrived::Dialogue(line)) => {
                        proposal = Some(streamed_line(line.clone()));
                        let _ = app.emit_to(
                            chat_label(&live.id),
                            CHAT_EVENT,
                            ChatReply {
                                said: Some(line),
                                busy: false,
                                reacting_to: None,
                                you: false,
                                thought: false,
                                at: None,
                                error: None,
                                failure: None,
                                notice: None,
                                superseded_by: None,
                                streaming: true,
                            },
                        );
                        None
                    }
                    None => None,
                };
                let applied = arrived.is_some();

                let answering_chat = arrived
                    .as_ref()
                    .is_some_and(|answered| matches!(answered.context.happened, Happened::Chat(_)));

                // The session Director answered, as against a failed call that
                // left `fallback` running on static weights.
                let responded = arrived
                    .as_ref()
                    .is_some_and(|answered| matches!(answered.wake, Wake::Proposed(_)));

                // Read here because the `Context` is consumed just below and
                // the emit that needs it is further down still.
                let reacting_to = arrived
                    .as_ref()
                    .map(|answered| director::reacting_to(&answered.context.happened));

                // Beside the words rather than in them: a mark written into
                // the line would be spoken as the model's own and pushed back
                // into the session as its last turn (`bubble.js`).
                let mut truncated = false;
                let mut parsed_dialogue = None;
                if let Some(completer::Answered {
                    wake,
                    context,
                    near_miss,
                    truncated: cut_off,
                    peeled_thought,
                }) = arrived
                {
                    truncated = cut_off;
                    // Heuristic peels that are not the Behavior contract itself
                    // join the Thinking row; they must not replace streamed thought.
                    if let Some(thought) = peeled_thought {
                        model::think_more(&live.id, &thought);
                    }
                    // Here rather than in the worker: this is where core's
                    // parse result first reaches I/O. The Harness logs wakes
                    // that never got a reply, so every line here has a prompt to join.
                    harness::note_parsed(
                        &live.id,
                        &wake,
                        director::reactive(&context.happened),
                        near_miss.as_deref(),
                    );
                    if model::tracing() {
                        match &wake {
                            Wake::Proposed(parsed) if !parsed.behavior.is_empty() => eprintln!(
                                "director: {} parsed {}{}",
                                live.id,
                                parsed.behavior,
                                parsed
                                    .dialogue
                                    .as_deref()
                                    .map(|line| format!(" | {line}"))
                                    .unwrap_or_default(),
                            ),
                            Wake::Proposed(_) => {}
                            Wake::Failed => {
                                eprintln!("director: {} failed; Static fallback", live.id)
                            }
                        }
                    }
                    if let Wake::Proposed(ref parsed) = wake {
                        parsed_dialogue = parsed.dialogue.clone();
                    }
                    proposal = director::fallback(wake, &mut live.director, &context);
                    if model::tracing() {
                        match &proposal {
                            Some(playing) if playing.behavior.is_empty() => {
                                eprintln!(
                                    "director: {} saying {}",
                                    live.id,
                                    playing.dialogue.as_deref().unwrap_or("")
                                );
                            }
                            Some(playing) => eprintln!(
                                "director: {} playing {}{}",
                                live.id,
                                playing.behavior,
                                playing
                                    .dialogue
                                    .as_deref()
                                    .map(|line| format!(" | {line}"))
                                    .unwrap_or_default(),
                            ),
                            None => eprintln!("director: {} nothing to play", live.id),
                        }
                    }
                }

                if let Some(activity) = &sensed {
                    let due = director::due(
                        live.since_wake,
                        config.wake_every,
                        activity,
                        live.previous_idle,
                        live.since_state,
                        instance.do_not_disturb(),
                        instance.possessed(),
                    );
                    live.previous_idle = activity.idle;

                    if due {
                        live.since_wake = live.since_wake.saturating_sub(config.wake_every);
                        live.since_state = Duration::ZERO;
                        // Static keeps the free life going. A session call in
                        // flight is the one exception: do not stack a weight pick
                        // on a proposal that is about to land.
                        // No idle pick while she is on the phone: it would
                        // take the deferred slot and drop the handset.
                        if !slots.waiting(&live.id)
                            && !applied
                            && voice_seen == super::perception::VoiceState::Off
                        {
                            proposal = live.director.propose(&Context {
                                activity: activity.clone(),
                                recent: live.recent.clone(),
                                personality: live.character.personality.clone(),
                                instance_prompt: instance.prompt().to_string(),
                                state: live.last_state.unwrap_or(State::Grounded),
                                happened: live.happened.clone(),
                                standing: String::new(),
                                front_title: None,
                                lately: Lately::default(),
                                caffeinate: caffeinate_fact,
                                possessed: instance.possessed(),
                            });
                        }
                    }
                }

                // This Instance's verbs, taken rather than cloned: the snapshot is shared
                // across Instances, so a verb left behind replays next tick, and a
                // neighbour's caret must not stop this one.
                world.composing =
                    platform::overlay_composing().as_deref() == Some(live.id.as_str());
                world.verbs = std::mem::take(&mut live.verbs);
                world.pressed_at = live.pointer.pressed_at();
                world.poke_settled = live.pointer.poke_settled();
                world.proposal = proposal;
                live.qm = platform::qm_draft(&live.id);
                world.speaking_for = speaking_for(&live.speech, live.qm.as_ref(), Instant::now());
                world.chat = std::mem::take(&mut live.chat_said);
                let ending = match session
                    .as_mut()
                    .filter(|session| session.instance == live.id)
                {
                    Some(session) => {
                        let intent = session.tick(elapsed_ms, possession_now);
                        let ending = intent.end_possession;
                        world.possession = intent;
                        ending
                    }
                    None => {
                        world.possession = Intent::default();
                        false
                    }
                };

                let frame = instance.tick(&world);
                if ending {
                    instance.set_possessed(false);
                    note_happened(&mut live.happened, Happened::PossessionEnd);
                    live.addressed = true;
                    if let Some(old) = session.take() {
                        hold_possession_keyboard(&app, &old.window, false);
                        eprintln!("possession: {}", release_word(possession::Release::Escape));
                    }
                }
                riding |= frame.riding;
                live.recency.tick(elapsed, &world.verbs, &frame);

                // The Engine decides whether the user addressed the character;
                // `touched` above only names what the wake says happened.
                if frame.addressed {
                    live.addressed = true;
                }

                // As well as the Speech bubble, not instead of it, and
                // addressed to one window. Every response, not only typed
                // lines: a bubble-only line is the split ADR-0008 prevents.
                if answering_chat {
                    live.chat_turn = false;
                }
                let unasked = responded && !answering_chat && frame.dialogue.is_some();
                // A failed wake is not a Director with nothing to propose,
                // and the Chat surface said it was. Read here because
                // `note_parsed` already logged the same words.
                let error = (applied && !responded).then(harness::last_error).flatten();
                let failure = (applied && !responded)
                    .then(harness::turn_failure)
                    .flatten();
                if answering_chat || unasked {
                    let reacting_to = unasked.then(|| reacting_to.clone()).flatten();
                    // The mark goes into the logged line once, here:
                    // the Chat surface draws the record. The bubble keeps
                    // the model's words; the parser has already read them.
                    let dialogue = chat_dialogue(
                        parsed_dialogue.as_deref(),
                        frame.dialogue.as_ref().map(|line| line.text.as_str()),
                    );
                    let logged = dialogue.map(|line| director::marked(line, truncated));
                    session_log::log_reply(
                        &app,
                        &live.id,
                        logged.clone(),
                        reacting_to.clone(),
                        session_log::Failed {
                            error: error.clone(),
                            failure: failure.clone(),
                        },
                        SystemTime::now(),
                    );
                    let _ = app.emit_to(
                        chat_label(&live.id),
                        CHAT_EVENT,
                        ChatReply {
                            said: logged,
                            busy: false,
                            reacting_to,
                            you: false,
                            thought: false,
                            at: None,
                            error,
                            failure,
                            notice: None,
                            superseded_by: None,
                            streaming: false,
                        },
                    );
                } else if applied {
                    // A wake with no line still thought what its window showed.
                    session_log::log_thinking(&app, &live.id);
                }

                if let Some(what) = landed(live.last_state, frame.state, instance.possessed()) {
                    live.addressed = true;
                    note_happened(&mut live.happened, what);
                }

                if live.last_state != Some(frame.state) {
                    live.last_state = Some(frame.state);
                    live.since_state = Duration::ZERO;
                }
                live.last_position = frame.position;

                // Stay Active while moving, a multi-frame animation still
                // advancing, or awake_ms accruing toward sleep.
                let behavior_playing = frame.playing_behavior.is_some();
                let needs_active_for_motion =
                    scheduler::mode(&frame, presence.visible, behavior_playing)
                        == scheduler::ScheduleMode::Active;

                let art_changes_in =
                    characters
                        .get(instance.character_name())
                        .and_then(|character| {
                            character.art_changes_in(
                                frame.art_name(),
                                frame.animation_ms,
                                frame.ring_choice(),
                                frame.facing,
                            )
                        });
                // Anything this one tick carries needs the next tick too.
                let one_tick_news = turn_plays.contains_key(&live.id)
                    || frame.dialogue.is_some()
                    || frame.cue.is_some()
                    || frame.contact.is_some()
                    || frame.refused.is_some()
                    || frame.addressed;
                let resting = instance
                    .still_for()
                    .filter(|_| !one_tick_news && !needs_active_for_motion)
                    .map(|still| still.min(art_changes_in.unwrap_or(u32::MAX)));
                match resting {
                    Some(ms) => {
                        let wait = Duration::from_millis(u64::from(ms));
                        rest_wait = Some(rest_wait.map_or(wait, |soonest| soonest.min(wait)));
                    }
                    None => any_needs_active = true,
                }

                any_moving |= scheduler::moving(&frame);
                // Windows hears button edges, not motion, so a press that is
                // not yet a Grab or a Poke would otherwise sit on the 1s cap.
                // macOS and X11 already wake on the drag.
                let resolving_press = cfg!(not(unix)) && live.pointer.gesturing();
                if needs_active_for_motion || resolving_press {
                    any_needs_active = true;
                }

                // After the tick so a Throw is already Falling, not still Dragged.
                // Cloned because the wake below resets `live.happened` before
                // the trace at the end of this Instance's turn reads it.
                let happened = live.happened.clone();
                let mut asking = false;
                let reactive_wake =
                    if let (Some(model), Some(activity)) = (&live.model, last_activity.as_ref()) {
                        if director::session_due(
                            live.addressed,
                            live.since_proactive,
                            &live.pace,
                            activity.displays_asleep,
                            instance.do_not_disturb(),
                            config.proactive_allowed,
                            instance.possessed(),
                        ) && config.enabled
                        {
                            let context = Context {
                                activity: activity.clone(),
                                recent: live.recent.clone(),
                                // The two authored layers, the package's and
                                // this Instance's own (ADR-0012). Read off the
                                // roster, which is where a save lands.
                                personality: live.character.personality.clone(),
                                instance_prompt: instance.prompt().to_string(),
                                state: frame.state,
                                happened: live.happened.clone(),
                                lately: live.recency.take(&live.happened),
                                standing: assembler.standing_on(frame.position),
                                front_title: activity
                                    .frontmost_application
                                    .as_deref()
                                    .and_then(|name| assembler.front_title(name)),
                                caffeinate: caffeinate_fact,
                                possessed: instance.possessed(),
                            };
                            let was_addressed = live.addressed;
                            if live.addressed {
                                live.pace.after_reactive();
                            } else {
                                live.pace.after_ambient();
                            }
                            live.addressed = false;
                            live.happened = Happened::Proactive;
                            live.since_proactive = Duration::ZERO;
                            let line = instance
                                .whereabouts(&displays.frames, &displays.usable_frames)
                                .prompt_line();
                            // The panel shows this copy. The worker appends `line`
                            // after `request`, so an in-flight reply can still open
                            // the session before this wake is sent.
                            let reply_language = crate::i18n::reply_language();
                            let mut payload = model.prompt(&context, reply_language);
                            if !payload.ends_with('\n') {
                                payload.push('\n');
                            }
                            payload.push_str(&line);
                            // Read before the `Context` is handed to the slot,
                            // and applied only if the slot took the call.
                            let caret = cancelled_caret(live.chat_turn, &context.happened);
                            let chat_turn = matches!(context.happened, Happened::Chat(_));
                            let touched =
                                director::claim(&context.happened) == director::Claim::Interaction;
                            let cell = director::happened_cell(&context.happened);
                            match slots.wake_with_prompt(
                                &live.id,
                                Arc::clone(model),
                                context,
                                line,
                                reply_language,
                            ) {
                                // The call on the wire is the truer one
                                // (ADR-0016). This wake is dropped, not queued:
                                // the bookkeeping above has already spent it.
                                completer::Woke::Dropped => false,
                                // A touch the character cannot answer yet points at
                                // the question. A Summon already opens Chat, a
                                // typed line is already in it, and a tick is nobody's.
                                completer::Woke::AwaitingUser => {
                                    asking = touched;
                                    false
                                }
                                completer::Woke::Started => {
                                    // One panel for however many Instances are running, so it shows
                                    // the newest call, and the last payload sent is the honest answer.
                                    if let Ok(mut inspect) = inspect.lock() {
                                        inspect.last_payload = Some(payload);
                                        inspect.wake_secs = live.pace.wait().as_secs();
                                    }
                                    // A new call cancels the one before it (ADR-0016). Tell a
                                    // typed line on the wire its caret was cancelled, and by which wake.
                                    if let Some(note) = caret {
                                        let _ = app.emit_to(chat_label(&live.id), CHAT_EVENT, note);
                                    }
                                    session_log::begin_turn(&app, &live.id);
                                    live.chat_turn = chat_turn;
                                    live.happened_last = Some(cell);
                                    // The first successful wake after first connection proves
                                    // the completer works. Emit the deferred "something can
                                    // answer now" message now that we know it's true.
                                    if pending_first_connection_message {
                                        session_log::new_session(
                                            &app,
                                            &live.id,
                                            "现在有东西可以应答了",
                                        );
                                        pending_first_connection_message = false;
                                    }
                                    was_addressed
                                }
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };

                if tracing_clicks && (frame.addressed || reactive_wake || !world.verbs.is_empty()) {
                    let skip = if reactive_wake {
                        "started"
                    } else if live.model.is_none() {
                        "no-model"
                    } else if last_activity.is_none() {
                        "no-activity-yet"
                    } else if instance.do_not_disturb() {
                        "dnd"
                    } else if last_activity
                        .as_ref()
                        .is_some_and(|activity| activity.displays_asleep)
                    {
                        "asleep"
                    } else {
                        "not-due"
                    };
                    eprintln!(
                        "session: {} addressed={} happened={happened:?} {skip}",
                        live.id, live.addressed,
                    );
                }

                let thinking = (reactive_wake || slots.thinking(&live.id))
                    && !live
                        .model
                        .as_ref()
                        .is_some_and(|model| model.awaiting_user());

                // What the user has seen is what the Engine played, not what
                // the Director asked for: a refused proposal never reaches
                // the screen, and suppressing it would silence a Behavior nobody watched.
                if let Some(played) = &frame.behavior {
                    director::remember(&mut live.recent, played.clone());
                    if tracing_frames {
                        eprintln!("director: {} {played}", live.id);
                    }
                }
                // A digit plays an Animation, not a Behavior, so the
                // Director's memory never hears it: it could not propose it.
                if tracing_frames {
                    if let Some(DigitAnimation::Played(played)) = &frame.digit {
                        eprintln!("possession: {} {played}", live.id);
                    }
                }

                // What the State gate refused. Under the Director flag, beside
                // the near-miss line. Names the State, not the reason: the
                // Poke cooldown also refuses, on the sprite's feet.
                if model::tracing() {
                    if let Some(refused) = &frame.refused {
                        eprintln!(
                            "director: {} {refused} refused in {:?}",
                            live.id, frame.state
                        );
                    }
                    if let Some(DigitAnimation::Refused(refused)) = &frame.digit {
                        eprintln!(
                            "possession: {} {refused} refused in {:?}",
                            live.id, frame.state
                        );
                    }
                }

                // On change, not per tick: the loop turns at display rate.
                // Above `draw`, so a Character whose art will not draw still
                // says what its Engine was doing. A dash, not a blank, for Engine-own moments.
                if tracing_engine {
                    let now = Traced {
                        behavior: frame.playing_behavior.clone(),
                        primitive: frame.playing_primitive,
                        animation: frame.animation,
                        state: frame.state,
                    };
                    if live.traced_last.as_ref() != Some(&now) {
                        let at_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map_or(0, |since| since.as_millis());
                        let primitive = match now.primitive {
                            Some(primitive) => format!("{primitive:?}"),
                            None => "-".to_string(),
                        };
                        eprintln!(
                            "engine: {at_ms} behavior({}) primitive({primitive}) animation({}) state({:?}) {}",
                            now.behavior.as_deref().unwrap_or("-"),
                            now.animation,
                            now.state,
                            live.id,
                        );
                        live.traced_last = Some(now);
                    }
                } else {
                    // Forgotten while off, so flipping the switch back on opens
                    // with a line instead of waiting for the next change.
                    live.traced_last = None;
                }

                // The Engine names an Animation and how long it has been
                // playing. Resolve here, not in the webview, so hit-test and
                // the frame the user sees stay the same one.
                let art_name = frame.art_name();
                let Some(drawn) = live.character.draw(
                    art_name,
                    frame.animation_ms,
                    frame.ring_choice(),
                    frame.facing,
                ) else {
                    // No drawable Animation, which a validated package cannot
                    // be. Left out of `placed` and the bar's push; the webview
                    // reads absence as dismissal. Why nothing else in this loop
                    // may skip an Instance silently.
                    continue;
                };
                // Pushed on change, like the trace. `wake_blocker` checks every
                // condition that blocks a proactive wake, so the bar counts down
                // only to a wake that will fire.
                let proactive_coming =
                    wake_blocker(&config, live, instance, last_activity.as_ref()).is_none();
                let wake_ms = proactive_coming.then(|| live.next_wake_in().as_millis() as u64);
                let status = chat_status(&frame, drawn.animation, live.happened_last, thinking);
                // Asks whether the deadline moved — a wake landing, the pace
                // growing under it — not whether it ran down, which it does
                // every tick and which no push has to say.
                let deadline_moved = match (wake_ms, live.status_wake_ms) {
                    (Some(now_ms), Some(was_ms)) => now_ms > was_ms,
                    (now_ms, was_ms) => now_ms.is_some() != was_ms.is_some(),
                };
                if deadline_moved || live.status_last.as_ref() != Some(&status) {
                    let _ = app.emit_to(
                        chat_label(&live.id),
                        CHAT_STATUS_EVENT,
                        ChatStatusPush {
                            status: &status,
                            wake_ms,
                        },
                    );
                    live.status_last = Some(status);
                    live.status_wake_ms = wake_ms;
                }

                let scale = live.character.scale as i32;
                let (width, height) = (
                    drawn.frame_size.0 as i32 * scale,
                    drawn.frame_size.1 as i32 * scale,
                );

                // Placed once, in the space every display shares. Each overlay
                // is handed it in its own coordinates below.
                let sprite =
                    place_sprite((frame.position.x, frame.position.y), (width, height), scale);

                if tracing_frames {
                    // Unix milliseconds so a prop window and this loop share a
                    // clock. Only when tracing: the loop needs elapsed time,
                    // never the time of day.
                    let at_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |since| since.as_millis());

                    // Instance last so everything before it stands where it
                    // did when one character was all there was.
                    // scripts/verify-overlay.sh matches this prefix.
                    let token = match &frame.idle_beat {
                        Some(IdleBeat::IdleGesture(_)) => "gesture",
                        Some(IdleBeat::IdleLoop(_)) => "idle",
                        None => art_name,
                    };
                    eprintln!(
                        "frame: {} {:?} pos({:.0},{:.0}) sprite({},{}) {}#{} {}",
                        at_ms,
                        frame.state,
                        frame.position.x,
                        frame.position.y,
                        sprite.x,
                        sprite.y,
                        token,
                        drawn.index,
                        live.id,
                    );
                }

                // Second hit-test, against the sprite about to be drawn.
                // A cursor that has just arrived must not spend a frame
                // passing clicks to the application underneath.
                over_sprite |= drawn
                    .mask
                    .hit(&sprite, cursor_at.0, cursor_at.1, drawn.mirrored);
                live.drawn_last = Some(Drawn {
                    rect: sprite,
                    frame: frame.clone(),
                });

                let owner = bubble_owner((frame.position.x, frame.position.y), &displays.frames);
                // Tested live on macOS and Windows. On Linux it is speculative:
                // no multi-display Linux machine has run it.
                let possessed_here = session
                    .as_mut()
                    .filter(|session| session.instance == live.id);
                if let (Some(session), Some(index)) = (possessed_here, owner) {
                    follow_possession_display(&app, session, overlay_label(index), Instant::now());
                }
                let listening =
                    owner.is_some_and(|index| platform::overlay_listening(&overlay_label(index)));
                let dialogue = super::draw_response(
                    &mut live.spoken,
                    frame.dialogue.as_ref(),
                    owner,
                    listening,
                    Instant::now(),
                );
                let overlay_drops_the_bubble = !presence.visible && presence.fade_ms == 0;
                speech::note_dialogue(
                    &mut live.speech,
                    Instant::now(),
                    dialogue.as_ref(),
                    asking,
                    presence.visible,
                    overlay_drops_the_bubble,
                );

                last_sprite_rects.push((sprite.x, sprite.y, width, height));

                let (possessed, paused) = match session.as_ref() {
                    Some(session) if session.instance == live.id => (true, session.paused()),
                    _ => (false, false),
                };

                placed.push(Placed {
                    id: live.id.clone(),
                    character: live.character.name.clone(),
                    sprite,
                    width,
                    height,
                    animation: drawn.animation.to_string(),
                    frame_index: drawn.index,
                    mirror: if drawn.mirrored { -1 } else { 1 },
                    // Overlay payloads stay text-only: the source is the
                    // Chat status's, never the bubble's.
                    dialogue_real: dialogue.as_ref().is_some_and(|line| {
                        line.source == fidget_core::engine::AnimationSource::AiRequested
                    }),
                    dialogue: dialogue.map(|line| line.text),
                    thinking,
                    asking,
                    // A pressed or held sprite crossing a seam reaches an
                    // overlay that never saw the press, so the Shell holds
                    // the pill.
                    hovered: live.hovering && !live.pointer.gesturing(),
                    menu_open: live.menu_hold.is_some(),
                    cue: frame.cue,
                    contact: frame.contact,
                    owner,
                    qm: live.qm.clone(),
                    possessed,
                    paused,
                    charge: frame.charge,
                    digits: if possessed {
                        digit_animations(&live.character.animations)
                            .into_iter()
                            .map(|digit| digit.card_label())
                            .collect()
                    } else {
                        Vec::new()
                    },
                    mask: Arc::clone(drawn.mask),
                });
            }

            // What the hook swallows a press on. A hidden Character is not
            // there to press, and while a Character's menu is open a press
            // anywhere has to reach the menu to close it.
            #[cfg(not(unix))]
            {
                let mut art = Vec::new();
                if presence.visible && lives.iter().all(|live| live.menu_hold.is_none()) {
                    art = placed
                        .iter()
                        .map(|instance| platform::DrawnArt {
                            id: instance.id.as_str().into(),
                            mask: Arc::clone(&instance.mask),
                            rect: instance.sprite,
                            mirrored: instance.mirror < 0,
                        })
                        .collect();
                }
                platform::publish_art(art, cursor_scale);
            }

            assembler.poll_fast(riding);

            // Posted: only the main thread may build a window. Record success
            // in the closure, not when queued. Ignore an empty read: a failed
            // desktop read looks the same and tearing down costs two webviews.
            if !displays.frames.is_empty() && *covered.lock().unwrap() != displays.frames {
                let handle = app.clone();
                let frames = displays.frames.clone();
                let placed = Arc::clone(&covered);
                let _ = app.run_on_main_thread(move || match place_overlays(&handle, &frames) {
                    Ok(()) => *placed.lock().unwrap() = frames,
                    Err(why) => eprintln!("overlay: {why}"),
                });
            }

            // Click-through wherever no sprite is drawn, and everywhere while
            // hidden. Exception: a held Character — a drag that outruns the
            // art would drop the sprite in the user's hand.
            let holding = lives.iter().any(|live| live.pointer.grabbing());

            // Second exception: the speech bubble's "Open chat" control,
            // drawn where the mask says no art. `cursor_at` is shared space;
            // the renderer reports overlay coordinates (plus the display origin).
            let over_control = on_overlay.is_some_and(|index| {
                displays.frames.get(index).is_some_and(|display| {
                    let drawn =
                        drawn_frame(*display, platform::overlay_origin(&overlay_label(index)));
                    platform::over_overlay_hotspot(
                        &overlay_label(index),
                        cursor_at.0 - drawn.x.round() as i32,
                        cursor_at.1 - drawn.y.round() as i32,
                    )
                })
            });

            // X11 only traces this. Its input shape is the click-through, and
            // tao's ignore-cursor call would replace that shape with a 1x1 dot.
            let ignore = !(presence.visible && (over_sprite || over_control || holding));
            // macOS and Windows assign this when click-through flips. X11 does not.
            #[cfg_attr(all(unix, not(target_os = "macos")), allow(unused_mut))]
            let mut flipped = false;

            #[cfg(all(unix, not(target_os = "macos")))]
            let composited = platform::overlays_composited();
            #[cfg(not(unix))]
            let composited = false;
            #[cfg(not(target_os = "macos"))]
            if composited {
                trails.clear();
            } else {
                let mut held = std::mem::take(&mut trails);
                for instance in &placed {
                    let at = (instance.sprite.x, instance.sprite.y);
                    let (mask, mirrored, scale) =
                        (&instance.mask, instance.mirror < 0, instance.sprite.scale);
                    let trail =
                        DrawTrail::this_frame(held.remove(&instance.id), at, mask, mirrored, scale);
                    trails.insert(instance.id.clone(), trail);
                }
            }

            let aside = app
                .try_state::<QuickMessageAside>()
                .and_then(|slot| slot.take());

            for (index, frame) in displays.frames.iter().enumerate() {
                let label = overlay_label(index);
                let mut region_apply: Option<Box<dyn FnOnce() + Send>> = None;
                let Some(window) = app.get_webview_window(&label) else {
                    continue;
                };
                // Everything below speaks this overlay's own coordinates, so it
                // measures from where the overlay really is, not where it was asked to go.
                let display = &drawn_frame(*frame, platform::overlay_origin(&label));

                // Retried until it succeeds: GTK has no window handle until the
                // widget is realized (shown and ticked), and `window_handle`
                // must run on the GTK main thread.
                #[cfg(not(target_os = "macos"))]
                if !configured
                    .lock()
                    .unwrap()
                    .get(index)
                    .copied()
                    .unwrap_or(false)
                    && !configure_in_flight
                        .lock()
                        .unwrap()
                        .get(index)
                        .copied()
                        .unwrap_or(false)
                {
                    configure_in_flight.lock().unwrap()[index] = true;
                    let handle = app.clone();
                    let label_clone = label.clone();
                    let configured_clone = Arc::clone(&configured);
                    let configure_in_flight_clone = Arc::clone(&configure_in_flight);
                    let overlay_index = index;
                    let trace = tracing;
                    let _ = app.run_on_main_thread(move || {
                        record_for_overlay(&configure_in_flight_clone, overlay_index, false);
                        if let Some(window) = handle.get_webview_window(&label_clone) {
                            match platform::configure_overlay(&window) {
                                Ok(()) => {
                                    record_for_overlay(&configured_clone, overlay_index, true);
                                    if trace {
                                        eprintln!("overlay: {label_clone} EWMH configured");
                                    }
                                }
                                Err(e) => {
                                    static LOGGED: std::sync::atomic::AtomicBool =
                                        std::sync::atomic::AtomicBool::new(false);
                                    if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                        eprintln!(
                                            "overlay: {label_clone} EWMH config deferred: {e}"
                                        );
                                    }
                                }
                            }
                        }
                    });
                }

                // Hidden sprites always idle. Track visibility for XI2 wake policy.
                if index == 0 {
                    let was = schedule_mode;
                    schedule_mode = if !presence.visible || !any_needs_active {
                        scheduler::ScheduleMode::Idle
                    } else {
                        scheduler::ScheduleMode::Active
                    };
                    trace_schedule_switch(was, schedule_mode);
                    moving = any_moving;
                    was_visible = presence.visible;
                }

                // Every Character, not only the first: the shape hides what it leaves out.
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    let drawn = || {
                        let instances: Vec<_> = placed
                            .iter()
                            .filter_map(|instance| {
                                let local = instance.sprite.in_overlay(*display);
                                Some(fidget_core::overlay_region::DrawnInstance {
                                    id: &instance.id,
                                    trail: trails.get(&instance.id)?,
                                    offset: (
                                        local.x - instance.sprite.x,
                                        local.y - instance.sprite.y,
                                    ),
                                })
                            })
                            .collect();
                        fidget_core::overlay_region::drawn_region(
                            presence.visible,
                            &instances,
                            &platform::overlay_rects_for(&label),
                        )
                    };
                    if !bounding[index]
                        .change_for(composited, drawn)
                        .is_none_or(|change| platform::change_bounding_shape(&label, change))
                    {
                        bounding[index] = Default::default();
                    }
                }

                // Click-through is per-window. Every other overlay passes
                // clicks through, so a click on one display is never swallowed
                // by a sprite on another. X11 uses the input shape instead.
                #[cfg(not(all(unix, not(target_os = "macos"))))]
                let ignore = ignore || on_overlay != Some(index);

                // XShape is the click-through. tao's ignore-cursor call replaces it
                // with a 1x1 dot or the whole window, so the mask stays applied
                // while the overlay is visible and a paused card still takes a click.
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    if presence.visible {
                        let sprites_on_overlay = characters_on_display(&placed, *display);

                        if !sprites_on_overlay.is_empty() {
                            // X11's shape clips clicks, not drawing, so drawn-only rects stay out.
                            let hotspots = fidget_core::overlay_region::clickable_rects(
                                &platform::overlay_rects_for(&label),
                            );
                            let sprite_masks: Vec<SpriteMaskParams> = sprites_on_overlay
                                .iter()
                                .map(|instance| {
                                    let local = instance.sprite.in_overlay(*display);
                                    let (_width, _height, opaque) = instance.mask.raw();
                                    (
                                        opaque.to_vec(),
                                        local.x,
                                        local.y,
                                        instance.mirror < 0,
                                        instance.sprite.scale,
                                    )
                                })
                                .collect();
                            let mask_params: MaskParams = (sprite_masks, hotspots);

                            // `last_mask` skips unchanged sprites. Their x and y
                            // change while walking, so this fires at motion rate
                            // either way; hotspots do not worsen it.
                            if last_mask.lock().unwrap().get(index) != Some(&mask_params)
                                && !mask_in_flight
                                    .lock()
                                    .unwrap()
                                    .get(index)
                                    .copied()
                                    .unwrap_or(false)
                            {
                                mask_in_flight.lock().unwrap()[index] = true;
                                let handle = app.clone();
                                let label_clone = label.clone();
                                let masks: Vec<fidget_core::overlay::AlphaMask> =
                                    sprites_on_overlay
                                        .iter()
                                        .map(|instance| (*instance.mask).clone())
                                        .collect();
                                let mask_applied_clone = Arc::clone(&mask_applied);
                                let last_mask_clone = Arc::clone(&last_mask);
                                let mask_in_flight_clone = Arc::clone(&mask_in_flight);
                                let mask_params_clone = mask_params.clone();
                                let overlay_index = index;
                                let trace = tracing;

                                let _ = app.run_on_main_thread(move || {
                                    record_for_overlay(&mask_in_flight_clone, overlay_index, false);
                                    if let Some(window) = handle.get_webview_window(&label_clone) {
                                        let (sprite_masks, hotspots) = &mask_params_clone;
                                        let sprites: Vec<platform::SpriteMask<'_>> = masks
                                            .iter()
                                            .zip(sprite_masks)
                                            .map(|(mask, &(_, x, y, mirrored, scale))| {
                                                platform::SpriteMask {
                                                    mask,
                                                    x,
                                                    y,
                                                    mirrored,
                                                    scale,
                                                }
                                            })
                                            .collect();
                                        match platform::update_input_region(
                                            &window, &sprites, hotspots, false,
                                        ) {
                                            Ok(()) => {
                                                record_for_overlay(
                                                    &mask_applied_clone,
                                                    overlay_index,
                                                    true,
                                                );
                                                record_for_overlay(
                                                    &last_mask_clone,
                                                    overlay_index,
                                                    mask_params_clone,
                                                );
                                                if trace {
                                                    eprintln!(
                                                        "overlay: {label_clone} input mask applied"
                                                    );
                                                }
                                            }
                                            Err(e) => {
                                                static LOGGED: std::sync::atomic::AtomicBool =
                                                    std::sync::atomic::AtomicBool::new(false);
                                                if !LOGGED
                                                    .swap(true, std::sync::atomic::Ordering::Relaxed)
                                                {
                                                    eprintln!("overlay: {label_clone} update_input_region deferred: {e}");
                                                }
                                            }
                                        }
                                    }
                                });
                            }
                        } else {
                            let mask_params: MaskParams = Default::default();

                            if last_mask.lock().unwrap().get(index) != Some(&mask_params) {
                                let handle = app.clone();
                                let label_clone = label.clone();
                                let last_mask_clone = Arc::clone(&last_mask);
                                let mask_params_clone = mask_params.clone();
                                let overlay_index = index;

                                let _ = app.run_on_main_thread(move || {
                                    if let Some(window) = handle.get_webview_window(&label_clone) {
                                        if platform::update_input_region(&window, &[], &[], true)
                                            .is_ok()
                                        {
                                            record_for_overlay(
                                                &last_mask_clone,
                                                overlay_index,
                                                mask_params_clone,
                                            );
                                        }
                                    }
                                });
                            }
                        }
                    } else {
                        let mask_params: MaskParams = Default::default();

                        if last_mask.lock().unwrap().get(index) != Some(&mask_params) {
                            let handle = app.clone();
                            let label_clone = label.clone();
                            let last_mask_clone = Arc::clone(&last_mask);
                            let mask_params_clone = mask_params.clone();
                            let overlay_index = index;

                            let _ = app.run_on_main_thread(move || {
                                if let Some(window) = handle.get_webview_window(&label_clone) {
                                    if platform::update_input_region(&window, &[], &[], true)
                                        .is_ok()
                                    {
                                        record_for_overlay(
                                            &last_mask_clone,
                                            overlay_index,
                                            mask_params_clone,
                                        );
                                    }
                                }
                            });
                        }
                    }
                }

                #[cfg(not(unix))]
                {
                    if presence.visible {
                        // No sprite here can still leave a bubble straddling the seam.
                        let art: Vec<fidget_core::overlay_region::SpriteArt> =
                            characters_on_display(&placed, *display)
                                .into_iter()
                                .map(|instance| {
                                    let local = instance.sprite.in_overlay(*display);
                                    let offset =
                                        (local.x - instance.sprite.x, local.y - instance.sprite.y);
                                    fidget_core::overlay_region::SpriteArt {
                                        instance: instance.id.clone(),
                                        rects: trails
                                            .get(&instance.id)
                                            .map(|trail| trail.clip_rects(offset))
                                            .unwrap_or_default(),
                                    }
                                })
                                .collect();
                        // A bubble rides with its sprite, so it is kept over the
                        // same trail the sprite's ink is swept over.
                        let rects = fidget_core::overlay_region::follow_placements(
                            &platform::overlay_rects_for(&label),
                            |id| {
                                let instance = placed.iter().find(|instance| instance.id == id)?;
                                let local = instance.sprite.in_overlay(*display);
                                let offset =
                                    (local.x - instance.sprite.x, local.y - instance.sprite.y);
                                trails
                                    .get(id)
                                    .map(|trail| trail.placements(offset).to_vec())
                            },
                        );
                        let mask_params = (art, rects);

                        let region_action =
                            decide_region_action(&mask_params.0, &mask_params.1, ignore);

                        if region_action == RegionAction::ApplyMask {
                            let action = decide_overlay_action(
                                last_mask.lock().unwrap().get(index),
                                &mask_params,
                                mask_in_flight
                                    .lock()
                                    .unwrap()
                                    .get(index)
                                    .copied()
                                    .unwrap_or(false),
                                toggle_in_flight
                                    .lock()
                                    .unwrap()
                                    .get(index)
                                    .copied()
                                    .unwrap_or(false),
                                applied_ignoring
                                    .lock()
                                    .unwrap()
                                    .get(index)
                                    .copied()
                                    .unwrap_or(None),
                                ignore,
                            );

                            let wanted =
                                wanted_region(last_mask.lock().unwrap().get(index), &mask_params);
                            record_for_overlay(&queued_region, index, wanted);

                            if action == OverlayAction::ApplyMask {
                                mask_in_flight.lock().unwrap()[index] = true;
                                let handle = app.clone();
                                let label_clone = label.clone();
                                let mask_applied_clone = Arc::clone(&mask_applied);
                                let last_mask_clone = Arc::clone(&last_mask);
                                let applied_ignoring_clone = Arc::clone(&applied_ignoring);
                                let mask_in_flight_clone = Arc::clone(&mask_in_flight);
                                let overlay_index = index;
                                let trace = tracing;
                                let click_through = ignore;

                                let apply_region = apply_newest_region(
                                    Arc::clone(&queued_region),
                                    overlay_index,
                                    move |region| {
                                        if let Some(window) =
                                            handle.get_webview_window(&label_clone)
                                        {
                                            let (art, rects) = &region;
                                            match platform::update_input_region(
                                                &window,
                                                Some(art.as_slice()),
                                                rects,
                                                click_through,
                                            ) {
                                                Ok(passes_clicks) => {
                                                    record_for_overlay(
                                                        &mask_applied_clone,
                                                        overlay_index,
                                                        true,
                                                    );
                                                    record_for_overlay(
                                                        &last_mask_clone,
                                                        overlay_index,
                                                        region,
                                                    );
                                                    record_for_overlay(
                                                        &applied_ignoring_clone,
                                                        overlay_index,
                                                        Some(passes_clicks),
                                                    );
                                                    if trace {
                                                        eprintln!(
                                                        "overlay: {label_clone} input mask applied"
                                                    );
                                                    }
                                                }
                                                Err(e) => {
                                                    static LOGGED: std::sync::atomic::AtomicBool =
                                                        std::sync::atomic::AtomicBool::new(false);
                                                    if !LOGGED.swap(
                                                        true,
                                                        std::sync::atomic::Ordering::Relaxed,
                                                    ) {
                                                        eprintln!("overlay: {label_clone} update_input_region deferred: {e}");
                                                    }
                                                }
                                            }
                                        }
                                    },
                                );
                                region_apply = Some(Box::new(move || {
                                    record_for_overlay(&mask_in_flight_clone, overlay_index, false);
                                    apply_region();
                                }));
                            } else if action == OverlayAction::ToggleOnly {
                                toggle_in_flight.lock().unwrap()[index] = true;
                                let handle = app.clone();
                                let label_clone = label.clone();
                                let applied_ignoring_clone = Arc::clone(&applied_ignoring);
                                let toggle_in_flight_clone = Arc::clone(&toggle_in_flight);
                                let overlay_index = index;
                                let trace = tracing;
                                let click_through = ignore;

                                let _ = app.run_on_main_thread(move || {
                                    record_for_overlay(
                                        &toggle_in_flight_clone,
                                        overlay_index,
                                        false,
                                    );
                                    if let Some(window) = handle.get_webview_window(&label_clone) {
                                        if platform::toggle_click_through_only(
                                            &window,
                                            click_through,
                                        )
                                        .is_ok()
                                        {
                                            record_for_overlay(
                                                &applied_ignoring_clone,
                                                overlay_index,
                                                Some(click_through),
                                            );
                                            if trace {
                                                eprintln!(
                                                    "overlay: {label_clone} click-through toggled"
                                                );
                                            }
                                        }
                                    }
                                });
                            }

                            let confirmed_ignoring = applied_ignoring
                                .lock()
                                .unwrap()
                                .get(index)
                                .copied()
                                .unwrap_or(None);
                            if confirmed_ignoring.is_some() && ignoring[index] != confirmed_ignoring
                            {
                                flipped = true;
                                ignoring[index] = confirmed_ignoring;
                            }
                        } else if region_action == RegionAction::ToggleClickThrough {
                            // Nothing to draw: pass clicks through, and forget the last region
                            // so whatever comes next rebuilds it.
                            let confirmed_ignoring = applied_ignoring
                                .lock()
                                .unwrap()
                                .get(index)
                                .copied()
                                .unwrap_or(None);

                            if confirmed_ignoring != Some(true)
                                && !toggle_in_flight
                                    .lock()
                                    .unwrap()
                                    .get(index)
                                    .copied()
                                    .unwrap_or(false)
                            {
                                toggle_in_flight.lock().unwrap()[index] = true;
                                let handle = app.clone();
                                let label_clone = label.clone();
                                let applied_ignoring_clone = Arc::clone(&applied_ignoring);
                                let toggle_in_flight_clone = Arc::clone(&toggle_in_flight);
                                let last_mask_clone = Arc::clone(&last_mask);
                                let overlay_index = index;

                                let _ = app.run_on_main_thread(move || {
                                    record_for_overlay(
                                        &toggle_in_flight_clone,
                                        overlay_index,
                                        false,
                                    );
                                    if let Some(window) = handle.get_webview_window(&label_clone) {
                                        if platform::toggle_click_through_only(&window, true)
                                            .is_ok()
                                        {
                                            record_for_overlay(
                                                &applied_ignoring_clone,
                                                overlay_index,
                                                Some(true),
                                            );
                                            record_for_overlay(
                                                &last_mask_clone,
                                                overlay_index,
                                                (Vec::new(), Vec::new()),
                                            );
                                        }
                                    }
                                });
                            }

                            if confirmed_ignoring == Some(true) && ignoring[index] != Some(true) {
                                flipped = true;
                                ignoring[index] = Some(true);
                            }
                        } else {
                            // Already passing clicks: only catch up with a toggle that landed.
                            let confirmed_ignoring = applied_ignoring
                                .lock()
                                .unwrap()
                                .get(index)
                                .copied()
                                .unwrap_or(None);
                            if confirmed_ignoring == Some(true) && ignoring[index] != Some(true) {
                                flipped = true;
                                ignoring[index] = Some(true);
                            }
                        }
                    } else {
                        let confirmed_ignoring = applied_ignoring
                            .lock()
                            .unwrap()
                            .get(index)
                            .copied()
                            .unwrap_or(None);

                        if confirmed_ignoring != Some(true)
                            && !toggle_in_flight
                                .lock()
                                .unwrap()
                                .get(index)
                                .copied()
                                .unwrap_or(false)
                        {
                            toggle_in_flight.lock().unwrap()[index] = true;
                            let handle = app.clone();
                            let label_clone = label.clone();
                            let applied_ignoring_clone = Arc::clone(&applied_ignoring);
                            let toggle_in_flight_clone = Arc::clone(&toggle_in_flight);
                            let overlay_index = index;

                            let _ = app.run_on_main_thread(move || {
                                record_for_overlay(&toggle_in_flight_clone, overlay_index, false);
                                if let Some(window) = handle.get_webview_window(&label_clone) {
                                    if platform::toggle_click_through_only(&window, true).is_ok() {
                                        record_for_overlay(
                                            &applied_ignoring_clone,
                                            overlay_index,
                                            Some(true),
                                        );
                                    }
                                }
                            });
                        }

                        if confirmed_ignoring == Some(true) && ignoring[index] != Some(true) {
                            flipped = true;
                            ignoring[index] = Some(true);
                        }
                    }
                }

                #[cfg(target_os = "macos")]
                {
                    // Only record the new state once the platform accepted it.
                    // Recording it regardless would latch a failed toggle
                    // forever, leaving click-through stuck.
                    if ignoring[index] != Some(ignore) {
                        flipped = true;
                        if platform::set_overlay_click_through(&window, ignore).is_ok() {
                            ignoring[index] = Some(ignore);
                        }
                    }
                }

                // Every overlay is told about every Instance, including ones
                // nowhere near: that's what leaves a Character on a seam whole.
                // Addressed, not emitted to all: an untargeted listener would draw the last display's rects.
                let sprites = placed
                    .iter()
                    .map(|instance| SpritePlacement::new(instance, *display, index))
                    .collect();

                // No usable frame yet: the card insets from the overlay's own corner.
                let usable = displays.usable_frames.get(index).copied().unwrap_or(*frame);
                let local = usable_in_overlay(usable, *display);
                let placement = Placement {
                    sprites,
                    visible: presence.visible,
                    fade_ms: presence.fade_ms,
                    sound: sound_allowed,
                    hover_delay_ms: hover_delay_ms(),
                    do_not_disturb,
                    aside,
                    chat_ui: &chat_ui,
                    chat_appearance,
                    work_area: WorkArea {
                        x: local.x,
                        y: local.y,
                        width: local.width,
                        height: local.height,
                    },
                };

                // Skip a repeated instruction: Tauri emit is JS eval
                // (CPU), not an interrupt; rAF in src/main.js is the wakeup half.
                // Resent after FRAME_RESEND so a webview that just began listening hears `visible`.
                let next = serde_json::to_string(&placement).ok();
                let repeat = next.as_ref().is_some_and(|next| {
                    last_frame[index]
                        .as_ref()
                        .is_some_and(|(sent, at)| sent == next && at.elapsed() < FRAME_RESEND)
                });
                let mut frame_out = (!repeat).then_some((next, placement));
                for post in overlay_posts(region_apply.is_some(), frame_out.is_some()) {
                    match post {
                        OverlayPost::Region => {
                            if let Some(apply) = region_apply.take() {
                                let _ = app.run_on_main_thread(apply);
                            }
                        }
                        OverlayPost::Frame => {
                            if let Some((next, placement)) = frame_out.take() {
                                last_frame[index] = next.map(|next| (next, Instant::now()));
                                let _ = window.emit_to(&label, FRAME_EVENT, placement);
                            }
                        }
                    }
                }
            }

            for (id, description, label, at) in pending_menus {
                let description_actions = description.actions.clone();
                let handle = app.clone();
                let signals = menu_sender.clone();
                let quit_generation = quit_generation.load(Ordering::SeqCst);
                let posted = app.run_on_main_thread(move || {
                    if let Err(why) = menu::show(&handle, &description, &label, at, quit_generation)
                    {
                        eprintln!("menu: {why}");
                    }
                    // Sent whether or not the menu drew, and after it has
                    // closed if the popup is modal. A menu dismissed without
                    // a choice reports nothing anywhere else.
                    let _ = signals.send(MenuSignal::Closed);
                });

                match posted {
                    Ok(()) => {
                        if let Some(live) = lives.iter_mut().find(|live| live.id == id) {
                            live.menu_hold = Some(MenuHold {
                                actions: description_actions,
                                elapsed: Duration::ZERO,
                            });
                        }
                    }
                    // Never held on a menu that was never asked for.
                    Err(why) => {
                        eprintln!("menu: could not reach the main thread: {why}")
                    }
                }
            }

            ticks = ticks.wrapping_add(1);
            if counting_ticks {
                counted_ticks += 1;
                if counted_since.elapsed() >= Duration::from_secs(1) {
                    let at_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |since| since.as_millis());
                    eprintln!("cadence-ticks: {at_ms} {counted_ticks}");
                    counted_ticks = 0;
                    counted_since = Instant::now();
                }
            }
            if tracing && (flipped || ticks.is_multiple_of(120)) {
                eprintln!(
                    "hit-test: cursor({:.0},{:.0}) scale {:.1} -> point({},{}) \
                     on overlay {} {} click-through {}{}",
                    cursor.x,
                    cursor.y,
                    cursor_scale,
                    cursor_at.0,
                    cursor_at.1,
                    on_overlay.map_or(-1, |index| index as i32),
                    if over_sprite { "HIT " } else { "miss" },
                    if ignore { "on" } else { "OFF" },
                    if flipped { "  <- flipped" } else { "" },
                );
            }
        }
    });
}

/// What a Completer retarget does to the Harness conversation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HarnessSession {
    /// Leave it. A Character switch and a settings retarget.
    Keep,
    /// Forget it, so the next wake opens `session/new`.
    Drop,
}

fn retarget_live(
    slots: &mut completer::Slots,
    live: &mut InstanceState,
    director: &model::DirectorSettings,
    configured: bool,
) {
    completer::retarget_model(
        slots,
        &live.id,
        &mut live.model,
        live.character.behaviors.keys().cloned(),
        live.character.name.clone(),
        director,
        configured,
    );
}

/// Retarget the Completer and record the new session in the same call.
/// `Drop` forgets the Harness conversation. `Keep` leaves it. Sessions are
/// keyed by Character, and changing host does not end one.
pub(crate) fn replace_session(
    host: &impl session_log::SessionSurface,
    slots: &mut completer::Slots,
    live: &mut InstanceState,
    director: &model::DirectorSettings,
    configured: bool,
    why: &str,
    harness_session: HarnessSession,
) {
    retarget_live(slots, live, director, configured);
    if harness_session == HarnessSession::Drop {
        if let Some(attached) = harness::attached() {
            attached.drop_conversation(&live.id);
        }
    }
    session_log::new_session(host, &live.id, why);
}

/// Record the session a settings retarget ended, except on a first
/// connection. Nothing could answer before that, so the banner waits
/// for a wake that proves one can. Emitting now scrolls Chat off a spawn error.
fn retarget_for_settings(
    host: &impl session_log::SessionSurface,
    slots: &mut completer::Slots,
    live: &mut InstanceState,
    director: &model::DirectorSettings,
    configured: bool,
    first_connection: bool,
    pending_first_connection_message: &mut bool,
) {
    if first_connection {
        retarget_live(slots, live, director, configured);
        *pending_first_connection_message = true;
        return;
    }
    replace_session(
        host,
        slots,
        live,
        director,
        configured,
        "设置改变了应答者",
        HarnessSession::Keep,
    );
}

/// Returns the reason an Instance will get no proactive wake, or `None` when one
/// will fire. It checks the frame loop's conditions, wakes enabled and a model,
/// then `session_due`'s. The countdown bar and `next_wake` both call it.
fn wake_blocker(
    config: &model::DirectorConfig,
    live: &InstanceState,
    instance: &fidget_core::roster::Instance,
    activity: Option<&Activity>,
) -> Option<&'static str> {
    if !config.enabled {
        return Some("wakes_off");
    }
    if live.model.is_none() {
        return Some("no_model");
    }
    let Some(activity) = activity else {
        return Some("not_sensed_yet");
    };
    director::proactive_wake_blocker(
        activity.displays_asleep,
        instance.do_not_disturb(),
        instance.possessed(),
        config.proactive_allowed,
    )
}

/// A switch an availability tool sets: one Instance's Do Not Disturb, or Go
/// away for all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Switch {
    DoNotDisturb(InstanceId),
    Away,
}

/// Applies the states availability tools requested, and returns whether the
/// Characters just went away. The frame loop calls it after the tick's clicks,
/// and each setter changes only a state that differs, so a tool never reverses a click.
fn apply_switches(
    queued: &mut Vec<(Switch, bool)>,
    roster: &mut Roster,
    rules: &Mutex<HideRules>,
    settings: &Mutex<super::Settings>,
    settings_path: &std::path::Path,
) -> bool {
    let mut went_away = false;
    for (switch, on) in queued.drain(..) {
        match switch {
            Switch::DoNotDisturb(id) => {
                set_do_not_disturb(roster, &id, on, settings, settings_path)
            }
            Switch::Away => {
                went_away |= set_away(rules, on, settings, settings_path) == MenuEffect::Hide
            }
        }
    }
    went_away
}

/// The frame-loop state the availability tools read and change. `read` copies
/// it before each call. A switch request goes into a queue, and the next tick
/// applies it with the setters the context menu uses.
struct Availability<'a> {
    lives: &'a mut [InstanceState],
    instances: Vec<InstanceAvailability>,
    away: bool,
    queued: &'a mut Vec<(Switch, bool)>,
}

/// One Instance's Do Not Disturb, and the reason it will get no proactive
/// wake, as read before an availability tool call.
struct InstanceAvailability {
    id: InstanceId,
    do_not_disturb: bool,
    wake_blocker: Option<&'static str>,
}

impl<'a> Availability<'a> {
    /// Copies each Instance's Do Not Disturb, the reason it will get no
    /// proactive wake, and Go away, before a call.
    fn read(
        lives: &'a mut [InstanceState],
        roster: &Roster,
        rules: &Mutex<HideRules>,
        config: &model::DirectorConfig,
        activity: Option<&Activity>,
        queued: &'a mut Vec<(Switch, bool)>,
    ) -> Self {
        let instances = lives
            .iter()
            .filter_map(|live| {
                let instance = roster.get(&live.id)?;
                Some(InstanceAvailability {
                    id: live.id.clone(),
                    do_not_disturb: instance.do_not_disturb(),
                    wake_blocker: wake_blocker(config, live, instance, activity),
                })
            })
            .collect();
        Self {
            away: rules.lock().is_ok_and(|rules| rules.is_away()),
            lives,
            instances,
            queued,
        }
    }

    /// Reads or sets one switch. A state already queued this tick counts as the
    /// current one, and a new request replaces it.
    fn read_or_queue(&mut self, switch: Switch, current: bool, on: Option<bool>) -> bool {
        let effective = self
            .queued
            .iter()
            .find(|(queued, _)| *queued == switch)
            .map_or(current, |(_, on)| *on);
        let Some(on) = on.filter(|on| *on != effective) else {
            return effective;
        };
        self.queued.retain(|(queued, _)| *queued != switch);
        self.queued.push((switch, on));
        on
    }
}

impl AvailabilityHandle for Availability<'_> {
    fn next_wake(
        &mut self,
        instance: &str,
        delay: Option<Duration>,
    ) -> Result<Duration, &'static str> {
        let Some((read, live)) = self
            .instances
            .iter()
            .find(|read| read.id == instance)
            .zip(self.lives.iter_mut().find(|live| live.id == instance))
        else {
            return Err("not_running");
        };
        if let Some(delay) = delay {
            live.set_next_wake_in(delay);
        }
        match read.wake_blocker {
            Some(why) => Err(why),
            None => Ok(live.next_wake_in()),
        }
    }

    fn do_not_disturb(&mut self, instance: &str, on: Option<bool>) -> bool {
        let current = self
            .instances
            .iter()
            .any(|read| read.id == instance && read.do_not_disturb);
        self.read_or_queue(Switch::DoNotDisturb(instance.to_string()), current, on)
    }

    fn away(&mut self, on: Option<bool>) -> bool {
        self.read_or_queue(Switch::Away, self.away, on)
    }
}

/// Dispatch one `tools/call` against the live Instances, not stubs, and answer
/// it, so a `play_behavior` changes what the sprite plays.
#[allow(clippy::too_many_arguments)]
fn answer_tool_call<'c>(
    call: mcp_http::Call,
    roster: &mut Roster,
    characters: &std::collections::BTreeMap<String, Arc<fidget_core::character::Character>>,
    source: &dyn WindowSource,
    excluded_applications: Vec<String>,
    displays: &platform::Displays,
    caffeinate: Option<&'c mut dyn fidget_core::caffeinate::CaffeinateHandle>,
    availability: Option<&'c mut dyn AvailabilityHandle>,
) {
    let watched = crate::names_hint::live().watching(source);
    // The layers the Prompt tab shows, so a session opened mid-run can read
    // what its opening turn would have told it. Only list_instances returns
    // them, so no other call pays for building them.
    let with_prompts = call.tool == "list_instances";
    let blank = model::blank();
    let live: Vec<InstanceInfo> = roster
        .list()
        .into_iter()
        .map(|(id, name)| {
            let Some(instance) = roster.get(&id).filter(|_| with_prompts) else {
                return InstanceInfo {
                    id,
                    name,
                    ..Default::default()
                };
            };
            InstanceInfo {
                app_instructions: director::app_instructions(
                    behavior_names_of(characters, instance),
                    blank,
                    // Only a Harness can call this tool, and it has tools.
                    true,
                    crate::i18n::reply_language(),
                ),
                personality_prompt: match blank {
                    true => String::new(),
                    false => personality_of(characters, instance),
                },
                instance_prompt: instance.prompt().to_string(),
                id,
                name,
            }
        })
        .collect();
    let spots: Vec<FeetAt> = live
        .iter()
        .filter_map(|info| {
            let at = roster.get(&info.id)?.feet();
            Some(FeetAt {
                id: info.id.clone(),
                name: info.name.clone(),
                at,
            })
        })
        .collect();
    let mut context = DispatchContext {
        window_source: &watched,
        denylist: DenyList {
            excluded_applications,
        },
        roster: &live,
        expression: Some(roster),
        placement: PlacementQuery {
            frames: &displays.frames,
            usable: &displays.usable_frames,
            names: &displays.names,
            instances: &spots,
        },
        caffeinate,
        availability,
        animation_source: fidget_core::engine::AnimationSource::AiMcp,
    };
    let _ = call
        .reply
        .send(dispatch(&call.tool, call.arguments, &mut context));
}

/// What the wake says happened, from one tick of pointer input. Whether the
/// tick addressed the Director at all is `Frame::addressed`.
fn touched(verbs: &[Verb], grab_started: bool, poke_settled: bool) -> Option<Happened> {
    let any = |wanted: fn(&Verb) -> bool| verbs.iter().any(wanted);
    if any(|verb| matches!(verb, Verb::Throw { .. })) {
        Some(Happened::Throw)
    } else if grab_started {
        Some(Happened::Grab)
    } else if poke_settled || any(|verb| matches!(verb, Verb::Menu)) {
        Some(Happened::Poke)
    } else if any(|verb| matches!(verb, Verb::Summon)) {
        Some(Happened::Summon)
    } else {
        None
    }
}

/// What the wake says happened when the sprite changes State. A possessed
/// sprite perches where the user steered it, so that landing is not news.
fn landed(last: Option<State>, now: State, possessed: bool) -> Option<Happened> {
    let became_perched = last.is_some() && now == State::Perched && last != Some(State::Perched);
    (became_perched && !possessed).then_some(Happened::Perch)
}

/// Drop front and `before` names without WindowNames consent or when excluded
/// (ADR-0032). Repeated here: these names arrive by a different call than the
/// window walk, and exclusion can only match while the name is still present.
fn withhold_names(activity: &mut Activity, can_read_names: bool, denylist: &DenyList) {
    let denied = activity
        .frontmost_application
        .as_deref()
        .is_some_and(|name| !denylist.allows(name));
    if !can_read_names || denied {
        activity.frontmost_application = None;
    }
    activity
        .before
        .retain(|(name, _)| can_read_names && denylist.allows(name));
}

/// One `click-trace: idle` or `click-trace: active` line per schedule switch,
/// for #1858: a bare tick line only shows an idle wait after it ends.
fn trace_schedule_switch(was: scheduler::ScheduleMode, now: scheduler::ScheduleMode) {
    if was == now || !dev_flags::TRACE_CLICKS.is_on() {
        return;
    }
    let name = match now {
        scheduler::ScheduleMode::Idle => "idle",
        scheduler::ScheduleMode::Active => "active",
    };
    eprintln!("click-trace: {name} t={:.1}", platform::trace_ms());
}

/// The first-run gesture tips: app-authored Talk, so no AI call or named
/// Behavior supplies it. The empty name is what asks the Engine for Talk.
fn tour_proposal() -> BehaviorProposal {
    BehaviorProposal {
        behavior: String::new(),
        dialogue: Some(
            "随时双击我打开聊天。\n\n单击戳我一下，我会作出反应。\n\n右键打开菜单。".to_string(),
        ),
        direction: None,
        source: fidget_core::engine::AnimationSource::Onboarding,
    }
}

/// A reply line still growing. `slots` hands over only the current epoch's
/// delivery, so a superseded stream never reaches this.
fn streamed_line(line: String) -> BehaviorProposal {
    BehaviorProposal {
        behavior: String::new(),
        dialogue: Some(line),
        direction: None,
        source: fidget_core::engine::AnimationSource::AiRequested,
    }
}

/// Record what just happened, unless a typed line is still waiting.
/// `happened` is one slot: a Poke between a line arriving and the wake
/// would replace the question and answer one nobody asked.
fn note_happened(happened: &mut Happened, what: Happened) {
    if !matches!(happened, Happened::Chat(_)) {
        *happened = what;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fidget_core::character::{
        Animation, Behavior, Character, CursorReaction, GravityScale, Primitive,
        DEFAULT_IDLE_GESTURE_EVERY_S, DEFAULT_MODEL_BASE, DEFAULT_MODEL_POWER,
        DEFAULT_SLEEP_AFTER_S, DEFAULT_SLEEP_FOR_S, REQUIRED_ANIMATIONS,
    };
    use fidget_core::engine::Point;
    use fidget_core::window_source::{Capabilities, WorldGeometry};
    use serde_json::json;
    use std::collections::BTreeMap;

    /// Losing a line that is waiting in `happened` would answer a question
    /// the user never asked and drop the one they are waiting on.
    #[test]
    fn a_waiting_typed_line_survives_everything_else_that_happens() {
        let mut happened = Happened::Chat("what are you standing on?".to_string());
        note_happened(&mut happened, Happened::Poke);
        note_happened(&mut happened, Happened::Perch);

        assert_eq!(
            happened,
            Happened::Chat("what are you standing on?".to_string())
        );
    }

    #[test]
    fn with_nothing_waiting_the_latest_moment_wins() {
        let mut happened = Happened::Proactive;
        note_happened(&mut happened, Happened::Poke);
        note_happened(&mut happened, Happened::Throw);

        assert_eq!(happened, Happened::Throw);
    }

    #[test]
    fn the_first_run_tour_is_onboarding_talk_with_no_behavior() {
        let tour = super::tour_proposal();
        assert_eq!(tour.behavior, "", "an empty name asks for Talk");
        assert!(tour.dialogue.is_some_and(|line| line.contains("双击")));
        assert_eq!(
            tour.source,
            fidget_core::engine::AnimationSource::Onboarding
        );
    }

    /// A streamed line is the reply arriving, so it reads as the reply will
    /// once it lands: no source change between streaming and the final.
    #[test]
    fn a_streamed_reply_line_is_ai_requested() {
        let streamed = super::streamed_line("he".to_string());
        assert_eq!(
            (streamed.behavior.as_str(), streamed.dialogue.as_deref()),
            ("", Some("he"))
        );
        assert_eq!(
            streamed.source,
            fidget_core::engine::AnimationSource::AiRequested
        );
    }

    /// A wake superseded on the wire delivers neither its words nor its
    /// reply, so no Frame ever reports the source of a moment the fidget left.
    #[test]
    fn a_superseded_delivery_never_reaches_the_animation_source() {
        use fidget_core::engine::AnimationSource;

        let mut character = character();
        for name in ["stroll", "nap"] {
            let mut behavior = character.behaviors["wave"].clone();
            behavior.primitives = vec![Primitive::Walk];
            character.behaviors.insert(name.to_string(), behavior);
        }
        let mut roster = Roster::new();
        let id = roster.spawn(&character, "Pip".to_string(), Point { x: 100.0, y: 0.0 });
        // A floor to stand on: a falling sprite defers every proposal.
        let floor = || fidget_core::engine::WorldSnapshot {
            displays: vec![fidget_core::window_source::Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 800.0,
            }],
            elapsed_ms: 16,
            ..Default::default()
        };
        for _ in 0..200 {
            roster.get_mut(&id).expect("spawned").tick(&floor());
        }

        let mut slots = completer::Slots::new();
        slots.wake(
            &id,
            completer::tests::answering("stroll\nstale words", 60),
            completer::tests::wake_context(),
        );
        slots.wake(
            &id,
            completer::tests::answering("nap\nfresh words", 0),
            Context {
                happened: Happened::Poke,
                ..completer::tests::wake_context()
            },
        );

        let mut seen = Vec::new();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < until {
            let proposal = match slots.take(&id) {
                Some(completer::Arrived::Dialogue(line)) => Some(super::streamed_line(line)),
                Some(completer::Arrived::Answered(answered)) => match answered.wake {
                    Wake::Proposed(proposal) => Some(proposal),
                    Wake::Failed => None,
                },
                None => None,
            };
            let world = fidget_core::engine::WorldSnapshot {
                proposal,
                ..floor()
            };
            let frame = roster.get_mut(&id).expect("spawned").tick(&world);
            seen.push((
                frame.behavior.clone(),
                frame.dialogue.as_ref().map(|said| said.text.clone()),
                frame.animation_source,
            ));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(
            seen.iter().any(|(behavior, _, source)| {
                behavior.as_deref() == Some("nap") && *source == AnimationSource::AiRequested
            }),
            "the winning reply plays as AI Requested: {seen:?}"
        );
        assert!(
            !seen.iter().any(|(behavior, said, _)| {
                behavior.as_deref() == Some("stroll") || said.as_deref() == Some("stale words")
            }),
            "the superseded call reached a Frame: {seen:?}"
        );
    }

    fn activity(frontmost: Option<&str>) -> Activity {
        Activity {
            frontmost_application: frontmost.map(String::from),
            before: vec![
                ("Safari".to_string(), std::time::Duration::from_secs(60)),
                ("Terminal".to_string(), std::time::Duration::from_secs(120)),
            ],
            weekday: 2,
            hour: 9,
            minute: 30,
            ..Activity::quiet()
        }
    }

    /// The application names are the other half of what ADR-0032 gates, and
    /// they arrive by their own call rather than through the window walk.
    #[test]
    fn application_names_survive_only_consent_and_the_exclusion_list() {
        let allowed = DenyList::default();
        let excluding_terminal = DenyList {
            excluded_applications: vec!["Terminal".to_string()],
        };

        let earlier = |read: &Activity| -> Vec<String> {
            read.before.iter().map(|(name, _)| name.clone()).collect()
        };

        let mut consented = activity(Some("Terminal"));
        withhold_names(&mut consented, true, &allowed);
        assert_eq!(consented.frontmost_application.as_deref(), Some("Terminal"));
        assert_eq!(earlier(&consented), ["Safari", "Terminal"]);

        let mut withheld = activity(Some("Terminal"));
        withhold_names(&mut withheld, false, &allowed);
        assert_eq!(withheld.frontmost_application, None);
        assert!(withheld.before.is_empty(), "no consent, no earlier names");

        let mut excluded = activity(Some("Terminal"));
        withhold_names(&mut excluded, true, &excluding_terminal);
        assert_eq!(excluded.frontmost_application, None);
        assert_eq!(
            earlier(&excluded),
            ["Safari"],
            "excluded wherever it appears"
        );
    }

    /// `FakeWindowSource` is `cfg(test)` inside core, so it is not visible
    /// here. A bare desktop is all this test needs: the sensing tools are
    /// covered against a described desktop in `dispatch`.
    struct EmptyDesktop;

    impl WindowSource for EmptyDesktop {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }

        fn read(&self) -> WorldGeometry {
            WorldGeometry::default()
        }
    }

    fn character() -> Character {
        let animations = REQUIRED_ANIMATIONS
            .iter()
            .map(|name| {
                (
                    (*name).to_string(),
                    Animation {
                        frames: vec![format!("{name}-0.png")],
                        frame_size: (32, 32),
                        fps: 8,
                        looping: true,
                        variants: Vec::new(),
                        variant_of: None,
                        same_as: None,
                        left_strip: None,
                        // core keeps its own default private, and this test
                        // only needs a Behavior something can pick.
                        weight: 10,
                    },
                )
            })
            .collect();
        let mut behaviors = BTreeMap::new();
        behaviors.insert(
            "wave".to_string(),
            Behavior {
                primitives: vec![Primitive::React],
                animation: None,
                then: None,
                weight: 1,
                trigger: None,
                idle_type: false,
            },
        );
        Character {
            name: "Buddy".to_string(),
            personality: String::new(),
            animations,
            behaviors,
            art: BTreeMap::new(),
            smooth: false,
            scale: 1,
            model_base: DEFAULT_MODEL_BASE,
            model_power: DEFAULT_MODEL_POWER,
            near_reaction: CursorReaction::default(),
            rush_reaction: CursorReaction::default(),
            gravity_scale: GravityScale::DEFAULT,
            idle_gesture_every_s: DEFAULT_IDLE_GESTURE_EVERY_S,
            sleep_after_s: DEFAULT_SLEEP_AFTER_S,
            sleep_for_s: DEFAULT_SLEEP_FOR_S,
            source: None,
        }
    }

    /// `answer_tool_call` builds context from the running app's Instances rather
    /// than stubs, so a `play_behavior` from a Harness ends up on the next Frame.
    #[test]
    fn a_tool_call_plays_through_the_live_roster_onto_the_next_frame() {
        let dir = std::env::temp_dir().join(format!("fidget-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("a temp dir");
        let mut roster = Roster::new();
        let id = roster.spawn(&character(), "Pip".to_string(), Point { x: 0.0, y: 0.0 });

        let (reply, answers) = mpsc::channel();
        answer_tool_call(
            mcp_http::Call {
                tool: "play_behavior".to_string(),
                arguments: json!({"behavior": "wave"}),
                reply,
            },
            &mut roster,
            &std::collections::BTreeMap::new(),
            &EmptyDesktop,
            Vec::new(),
            &platform::Displays::default(),
            None,
            None,
        );
        let result = answers
            .recv()
            .expect("the call is answered")
            .expect("dispatch succeeds");
        assert_eq!(result["success"], json!(true));

        let snapshot =
            SnapshotAssembler::new(EmptyDesktop).assemble(16, Point { x: 0.0, y: 0.0 }, Vec::new());
        let frame = roster.get_mut(&id).expect("still there").tick(&snapshot);
        assert_eq!(frame.behavior.as_deref(), Some("wave"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A Character with no climb art climbs in its walk art.
    #[test]
    fn the_status_names_the_drawn_animation_and_the_one_asked_for() {
        let png = include_bytes!("../../crates/core/tests/fixtures/alpha-2x2.png");
        let mut character = character();
        character.art.insert(
            "walk-0.png".to_string(),
            fidget_core::character::Art {
                png: png.to_vec(),
                mask: fidget_core::overlay::AlphaMask::from_png(png, 128)
                    .expect("the fixture decodes")
                    .into(),
                facing: fidget_core::character::Facing::Right,
            },
        );
        let mut roster = Roster::new();
        let id = roster.spawn(&character, "Pip".to_string(), Point { x: 0.0, y: 0.0 });
        let snapshot =
            SnapshotAssembler::new(EmptyDesktop).assemble(16, Point { x: 0.0, y: 0.0 }, Vec::new());
        let mut frame = roster.get_mut(&id).expect("just spawned").tick(&snapshot);
        frame.animation = "climb";
        let drawn = character
            .draw(
                frame.art_name(),
                frame.animation_ms,
                frame.ring_choice(),
                frame.facing,
            )
            .expect("climb falls back to walk");

        let status = chat_status(&frame, drawn.animation, None, false);

        assert_eq!(status.animation, "walk");
        assert_eq!(status.asked_animation, "climb");
    }

    /// A session the Harness opened mid-run never heard its opening turn. It
    /// reads its id and the three prompt layers back from the live Instance.
    #[test]
    fn a_list_instances_call_carries_the_live_prompt_layers() {
        let mut roster = Roster::new();
        let id = roster.spawn(&character(), "Pip".to_string(), Point { x: 0.0, y: 0.0 });
        roster
            .get_mut(&id)
            .expect("just spawned")
            .set_prompt("Answer in haiku.".to_string());
        let characters = std::collections::BTreeMap::from([(
            "Buddy".to_string(),
            Arc::new(Character {
                personality: "a shy robot.".to_string(),
                ..character()
            }),
        )]);

        let (reply, answers) = mpsc::channel();
        answer_tool_call(
            mcp_http::Call {
                tool: "list_instances".to_string(),
                arguments: json!({}),
                reply,
            },
            &mut roster,
            &characters,
            &EmptyDesktop,
            Vec::new(),
            &platform::Displays::default(),
            None,
            None,
        );
        let result = answers
            .recv()
            .expect("the call is answered")
            .expect("dispatch succeeds");

        let pip = &result["instances"][0];
        assert_eq!(pip["id"], json!(id));
        assert_eq!(
            pip["app_instructions"],
            json!(director::app_instructions(["wave"], false, true, None))
        );
        assert_eq!(pip["personality_prompt"], json!("a shy robot."));
        assert_eq!(pip["instance_prompt"], json!("Answer in haiku."));
    }

    /// The Harness reads placement from the live Instances and the displays
    /// the frame loop already holds.
    #[test]
    fn a_whereabouts_call_reports_the_live_instance_on_its_display() {
        let mut roster = Roster::new();
        let id = roster.spawn(
            &character(),
            "Pip".to_string(),
            Point {
                x: 2000.0,
                y: 100.0,
            },
        );
        let frame = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        let second = Rect {
            x: 1920.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        let displays = platform::Displays {
            frames: vec![frame, second],
            usable_frames: vec![frame, second],
            names: vec![Some("Left".to_string()), None],
            ..platform::Displays::default()
        };

        let (reply, answers) = mpsc::channel();
        answer_tool_call(
            mcp_http::Call {
                tool: "whereabouts".to_string(),
                arguments: json!({}),
                reply,
            },
            &mut roster,
            &std::collections::BTreeMap::new(),
            &EmptyDesktop,
            Vec::new(),
            &displays,
            None,
            None,
        );
        let result = answers
            .recv()
            .expect("the call is answered")
            .expect("dispatch succeeds");

        assert_eq!(result["unit"], json!("points"));
        assert_eq!(result["displays"][0]["name"], json!("Left"));
        assert_eq!(result["displays"][1]["name"], json!(null));
        assert_eq!(result["displays"][1]["origin_x"], json!(1920.0));
        assert_eq!(result["displays"][1]["width"], json!(1920.0));
        assert_eq!(result["displays"][1]["height"], json!(1080.0));
        assert_eq!(result["instances"][0]["id"], json!(id));
        assert_eq!(result["instances"][0]["name"], json!("Pip"));
        assert_eq!(result["instances"][0]["on_display"], json!(1));
        assert_eq!(result["instances"][0]["other_displays"], json!([0]));
        assert_eq!(result["instances"][0]["x"], json!(80.0));
        assert_eq!(result["instances"][0]["y"], json!(100.0));
    }

    /// What the Director hears from a run of left-button states, one a tick.
    fn heard(held: &[bool]) -> Vec<Happened> {
        let mut pointer = fidget_core::input::Pointer::with_double_click_ms(500);
        held.iter()
            .filter_map(|&held| {
                let verbs = pointer.update(true, held, false, Point { x: 0.0, y: 0.0 }, 16);
                touched(&verbs, false, pointer.poke_settled())
            })
            .collect()
    }

    #[test]
    fn a_callback_that_runs_after_its_display_is_gone_records_nothing() {
        let configured = Arc::new(Mutex::new(vec![false; 2]));
        let queued: Vec<Box<dyn FnOnce()>> = (0..2)
            .map(|overlay_index| {
                let configured = Arc::clone(&configured);
                Box::new(move || record_for_overlay(&configured, overlay_index, true))
                    as Box<dyn FnOnce()>
            })
            .collect();

        // The next tick sees one display and shrinks the list to fit.
        configured.lock().unwrap().resize(1, false);
        for callback in queued {
            callback();
        }

        assert_eq!(*configured.lock().unwrap(), vec![true]);
    }

    fn click() -> Vec<bool> {
        vec![true, false]
    }

    fn wait(ms: usize) -> Vec<bool> {
        vec![false; ms / 16]
    }

    #[test]
    fn a_possessed_landing_does_not_wake_the_director() {
        let falling = Some(State::Falling);
        assert_eq!(
            landed(falling, State::Perched, false),
            Some(Happened::Perch)
        );
        assert_eq!(landed(falling, State::Perched, true), None);
        assert_eq!(landed(Some(State::Perched), State::Perched, false), None);
        assert_eq!(landed(None, State::Perched, false), None);
    }

    #[test]
    fn a_double_click_wakes_the_director_with_the_summon_alone() {
        let gesture = [click(), wait(100), click(), wait(1000)].concat();
        assert_eq!(heard(&gesture), vec![Happened::Summon]);
    }

    #[test]
    fn a_lone_click_wakes_the_director_once_the_interval_has_passed() {
        assert_eq!(heard(&[click(), wait(400)].concat()), vec![]);
        assert_eq!(heard(&[click(), wait(600)].concat()), vec![Happened::Poke]);
    }

    #[test]
    fn two_clicks_farther_apart_than_the_interval_are_two_pokes() {
        let gesture = [click(), wait(700), click(), wait(700)].concat();
        assert_eq!(heard(&gesture), vec![Happened::Poke, Happened::Poke]);
    }

    /// The webview paints whenever the main thread gets to it, so after every
    /// prefix of a turn's posts the art on screen sits inside the region.
    #[test]
    fn a_frame_never_paints_outside_the_region_set_before_it() {
        let (old_art, new_art) = (1, 2);
        let posts: Vec<OverlayPost> = overlay_posts(true, true).collect();
        for landed in 0..=posts.len() {
            let (mut region, mut painted) = (vec![old_art], old_art);
            for post in &posts[..landed] {
                match post {
                    OverlayPost::Region => region = vec![old_art, new_art],
                    OverlayPost::Frame => painted = new_art,
                }
            }
            assert!(
                region.contains(&painted),
                "after {landed} of {posts:?} the frame paints outside the region"
            );
        }
    }

    fn region_at(x: i32) -> RegionParams {
        let art = fidget_core::overlay_region::SpriteArt {
            instance: "sprite".to_string(),
            rects: vec![[x, 0, x + 1, 1]],
        };
        (vec![art], Vec::new())
    }

    /// Queues an apply, lets the next turn want `newest`, then runs the apply
    /// late. Returns the region it set.
    fn late_apply_sets(applied: &RegionParams, newest: &RegionParams) -> Option<RegionParams> {
        let queued = Arc::new(Mutex::new(vec![wanted_region(
            Some(applied),
            &region_at(1),
        )]));
        let set = Arc::new(Mutex::new(None));
        let set_by_apply = Arc::clone(&set);
        let apply = apply_newest_region(Arc::clone(&queued), 0, move |region| {
            *set_by_apply.lock().unwrap() = Some(region);
        });
        record_for_overlay(&queued, 0, wanted_region(Some(applied), newest));
        apply();
        let set = set.lock().unwrap().take();
        set
    }

    #[test]
    fn a_late_region_apply_sets_the_newest_region() {
        assert_eq!(
            late_apply_sets(&region_at(0), &region_at(2)),
            Some(region_at(2))
        );
    }

    #[test]
    fn a_late_region_apply_sets_nothing_once_the_newest_region_is_already_applied() {
        assert_eq!(late_apply_sets(&region_at(0), &region_at(0)), None);
    }

    #[test]
    fn test_decide_overlay_action_apply_mask() {
        let old_mask: MaskParams = (vec![(vec![true], 10, 10, false, 1)], Vec::new());
        let new_mask = (vec![(vec![false], 20, 20, false, 1)], Vec::new());

        assert_eq!(
            decide_overlay_action(Some(&old_mask), &new_mask, false, false, Some(false), false),
            OverlayAction::ApplyMask
        );
    }

    #[test]
    fn test_decide_overlay_action_nothing_when_mask_in_flight() {
        let old_mask: MaskParams = (vec![(vec![true], 10, 10, false, 1)], Vec::new());
        let new_mask = (vec![(vec![false], 20, 20, false, 1)], Vec::new());

        assert_eq!(
            decide_overlay_action(Some(&old_mask), &new_mask, true, false, Some(false), false),
            OverlayAction::Nothing
        );
    }

    #[test]
    fn test_decide_overlay_action_nothing_when_toggle_in_flight() {
        let mask: MaskParams = (vec![(vec![true], 10, 10, false, 1)], Vec::new());

        assert_eq!(
            decide_overlay_action(Some(&mask), &mask, false, true, Some(false), true),
            OverlayAction::Nothing
        );
    }

    #[test]
    fn test_decide_overlay_action_nothing_when_all_match() {
        let mask: MaskParams = (vec![(vec![true], 10, 10, false, 1)], Vec::new());

        assert_eq!(
            decide_overlay_action(Some(&mask), &mask, false, false, Some(false), false),
            OverlayAction::Nothing
        );
    }

    #[test]
    fn test_decide_overlay_action_retry_after_failed_toggle() {
        let mask: MaskParams = (vec![(vec![true], 10, 10, false, 1)], Vec::new());

        assert_eq!(
            decide_overlay_action(Some(&mask), &mask, false, false, Some(false), true),
            OverlayAction::ToggleOnly
        );

        assert_eq!(
            decide_overlay_action(Some(&mask), &mask, false, false, None, true),
            OverlayAction::ToggleOnly
        );
    }

    #[test]
    fn test_decide_overlay_action_in_flight_with_stale_click_through() {
        let old_mask: MaskParams = (vec![(vec![true], 10, 10, false, 1)], Vec::new());
        let new_mask = (vec![(vec![false], 20, 20, false, 1)], Vec::new());

        assert_eq!(
            decide_overlay_action(Some(&old_mask), &new_mask, true, false, Some(false), true),
            OverlayAction::Nothing
        );
    }

    /// Whether there is a region at all is `region_plan`'s call (core table);
    /// this only adds what an empty overlay still has to do about clicks.
    #[test]
    fn an_empty_overlay_passes_clicks_once() {
        let bubble = [fidget_core::overlay_region::OverlayRect {
            rect: [50, 60, 200, 80],
            clickable: false,
            follows: None,
            see_through: false,
        }];
        assert_eq!(
            decide_region_action(&[], &bubble, true),
            RegionAction::ApplyMask,
            "a bubble alone keeps a region, even on a click-through overlay"
        );
        assert_eq!(
            decide_region_action(&[], &[], false),
            RegionAction::ToggleClickThrough
        );
        assert_eq!(
            decide_region_action(&[], &[], true),
            RegionAction::Nothing,
            "already passing clicks"
        );
    }

    #[test]
    fn test_cursor_near_sprite_within_inflated_rect() {
        let sprites = vec![(100, 100, 126, 128)];

        assert!(cursor_near_sprite(Some((100.0, 100.0)), &sprites));
        assert!(cursor_near_sprite(Some((113.0, 114.0)), &sprites));
        assert!(cursor_near_sprite(Some((52.0, 100.0)), &sprites));
        assert!(cursor_near_sprite(Some((274.0, 164.0)), &sprites));
    }

    #[test]
    fn test_cursor_near_sprite_far_away() {
        let sprites = vec![(100, 100, 126, 128)];

        assert!(!cursor_near_sprite(Some((50.0, 100.0)), &sprites));
        assert!(!cursor_near_sprite(Some((280.0, 164.0)), &sprites));
        assert!(!cursor_near_sprite(Some((113.0, 50.0)), &sprites));
        assert!(!cursor_near_sprite(Some((113.0, 280.0)), &sprites));
    }

    #[test]
    fn test_cursor_near_sprite_no_cursor() {
        let sprites = vec![(100, 100, 126, 128)];
        assert!(!cursor_near_sprite(None, &sprites));
    }

    #[test]
    fn test_cursor_near_sprite_multiple_sprites() {
        let sprites = vec![(100, 100, 126, 128), (500, 500, 126, 128)];

        assert!(cursor_near_sprite(Some((113.0, 114.0)), &sprites));
        assert!(cursor_near_sprite(Some((513.0, 514.0)), &sprites));
        assert!(!cursor_near_sprite(Some((300.0, 300.0)), &sprites));
    }

    #[test]
    fn chat_dialogue_prefers_parsed_from_harness() {
        assert_eq!(
            chat_dialogue(Some("harness said this"), Some("engine said this")),
            Some("harness said this"),
            "Chat shows Harness words even when Engine has different dialogue"
        );
    }

    #[test]
    fn chat_dialogue_falls_back_to_engine_frame_when_no_harness_parse() {
        assert_eq!(
            chat_dialogue(None, Some("engine said this")),
            Some("engine said this"),
            "Chat shows Engine dialogue when no Harness parse available"
        );
    }

    #[test]
    fn chat_dialogue_shows_harness_words_even_when_engine_dialogue_absent() {
        assert_eq!(
            chat_dialogue(Some("harness said this"), None),
            Some("harness said this"),
            "Chat shows Harness words even when Engine dialogue is absent"
        );
    }

    #[test]
    fn chat_dialogue_returns_none_when_both_absent() {
        assert_eq!(
            chat_dialogue(None, None),
            None,
            "Chat has no dialogue to show when both sources are None"
        );
    }

    struct Recording {
        log: Mutex<session_log::Log>,
        shown: Mutex<Vec<(String, String)>>,
    }

    impl session_log::SessionSurface for Recording {
        fn forget_turns(&self, instance: &str) {
            self.log.lock().expect("session log").forget(instance);
        }

        fn announce_session(&self, instance: &str, why: &str) {
            self.shown
                .lock()
                .expect("announced sessions")
                .push((instance.to_string(), why.to_string()));
        }
    }

    impl Recording {
        fn holding(lines: &[(&str, &str)]) -> Self {
            let mut log = session_log::Log::new();
            for (instance, said) in lines {
                log.log_you(instance, *said, UNIX_EPOCH);
            }
            Self {
                log: Mutex::new(log),
                shown: Mutex::new(Vec::new()),
            }
        }

        fn said(&self, instance: &str) -> Vec<String> {
            self.log
                .lock()
                .expect("session log")
                .replay(instance)
                .into_iter()
                .filter_map(|turn| turn.said)
                .collect()
        }
    }

    #[test]
    fn a_next_wake_set_counts_from_now_and_holds_while_no_wake_is_coming() {
        let director = model::resolve("http://localhost:11434", "gemma4", None);
        let mut lives = vec![
            instance_state("a", &director),
            instance_state("b", &director),
        ];
        lives[0].since_proactive = Duration::from_secs(10 * 60);
        let mut queued = Vec::new();
        let mut availability = Availability {
            lives: &mut lives,
            instances: vec![
                InstanceAvailability {
                    id: "a".to_string(),
                    do_not_disturb: false,
                    wake_blocker: None,
                },
                InstanceAvailability {
                    id: "b".to_string(),
                    do_not_disturb: true,
                    wake_blocker: Some("do_not_disturb"),
                },
            ],
            away: false,
            queued: &mut queued,
        };
        let half_hour = Duration::from_secs(30 * 60);
        assert_eq!(availability.next_wake("a", Some(half_hour)), Ok(half_hour));
        assert_eq!(availability.next_wake("a", None), Ok(half_hour));
        assert_eq!(
            availability.next_wake("b", Some(half_hour)),
            Err("do_not_disturb")
        );
        assert_eq!(lives[0].pace.wait(), Duration::from_secs(40 * 60));
        assert_eq!(
            lives[1].pace.wait(),
            half_hour,
            "kept for when the wake comes back"
        );
    }

    #[test]
    fn availability_switches_queue_one_wanted_state_each() {
        let director = model::resolve("http://localhost:11434", "gemma4", None);
        let mut lives = vec![instance_state("a", &director)];
        let mut queued = Vec::new();
        let mut availability = Availability {
            lives: &mut lives,
            instances: vec![InstanceAvailability {
                id: "a".to_string(),
                do_not_disturb: false,
                wake_blocker: None,
            }],
            away: false,
            queued: &mut queued,
        };
        assert!(
            !availability.do_not_disturb("a", Some(false)),
            "already off"
        );
        assert!(availability.do_not_disturb("a", Some(true)));
        assert!(
            availability.do_not_disturb("a", Some(true)),
            "the queued switch counts"
        );
        assert!(availability.do_not_disturb("a", None));
        assert!(availability.away(Some(true)));
        assert!(
            !availability.away(Some(false)),
            "comes back before the tick"
        );
        assert_eq!(
            queued,
            [
                (Switch::DoNotDisturb("a".to_string()), true),
                (Switch::Away, false),
            ],
            "one state per switch, the last one asked for"
        );
    }

    /// What the frame loop holds around an availability tool call: a roster of
    /// one, its live state, the hide rules, and settings with the file they save to.
    struct AvailabilityFixture {
        roster: Roster,
        lives: Vec<InstanceState>,
        rules: Mutex<HideRules>,
        settings: Mutex<crate::settings::Settings>,
        path: std::path::PathBuf,
        queued: Vec<(Switch, bool)>,
    }

    impl AvailabilityFixture {
        fn new() -> Self {
            let mut roster = Roster::new();
            let id = roster.spawn(
                &character(),
                "Pip".to_string(),
                Point { x: 100.0, y: 100.0 },
            );
            let director = model::resolve("http://localhost:11434", "gemma4", None);
            let dir =
                std::env::temp_dir().join(format!("fidget-availability-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self {
                roster,
                lives: vec![instance_state(&id, &director)],
                rules: Mutex::new(HideRules::default()),
                settings: Mutex::new(crate::settings::Settings::default()),
                path: dir.join("settings.json"),
                queued: Vec::new(),
            }
        }

        fn id(&self) -> InstanceId {
            self.lives[0].id.clone()
        }

        /// One `tools/call` through `answer_tool_call`, with the handle the
        /// frame loop builds.
        fn call(&mut self, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
            let director = model::resolve("http://localhost:11434", "gemma4", None);
            let config = model::config_from(&director, harness::test_attached());
            let mut availability = Availability::read(
                &mut self.lives,
                &self.roster,
                &self.rules,
                &config,
                None,
                &mut self.queued,
            );
            let (reply, answers) = mpsc::channel();
            answer_tool_call(
                mcp_http::Call {
                    tool: tool.to_string(),
                    arguments,
                    reply,
                },
                &mut self.roster,
                &std::collections::BTreeMap::new(),
                &EmptyDesktop,
                Vec::new(),
                &platform::Displays::default(),
                None,
                Some(&mut availability),
            );
            answers.recv().expect("answered").expect(tool)
        }

        /// Runs `apply_switches`, as the next tick does.
        fn apply(&mut self) -> bool {
            apply_switches(
                &mut self.queued,
                &mut self.roster,
                &self.rules,
                &self.settings,
                &self.path,
            )
        }

        fn saved(&self) -> crate::settings::Settings {
            crate::settings::Settings::load(&self.path)
        }
    }

    #[test]
    fn availability_tools_switch_the_instance_and_save_the_settings_as_the_menu_does() {
        let mut fx = AvailabilityFixture::new();
        assert_eq!(
            fx.call("do_not_disturb", json!({"on": true})),
            json!({"on": true})
        );
        assert_eq!(fx.call("away", json!({"on": true})), json!({"away": true}));

        assert!(
            fx.apply(),
            "going away ends possession, as the menu's Go away does"
        );
        assert!(fx.roster.get(&fx.id()).expect("pip").do_not_disturb());
        assert!(fx.rules.lock().unwrap().is_away());
        let saved = fx.saved();
        assert!(
            saved.do_not_disturb && saved.hidden,
            "both switches reach the settings file"
        );

        fx.call("away", json!({"on": false}));
        fx.call("do_not_disturb", json!({"on": false}));
        assert!(!fx.apply(), "coming back hides nothing");
        assert!(!fx.rules.lock().unwrap().is_away());
        assert!(!fx.roster.get(&fx.id()).expect("pip").do_not_disturb());
        let saved = fx.saved();
        assert!(
            !saved.hidden && !saved.do_not_disturb,
            "both switch back, and say so on disk"
        );
    }

    #[test]
    fn a_click_in_the_same_tick_is_never_undone_by_a_queued_switch() {
        let mut fx = AvailabilityFixture::new();
        fx.call("do_not_disturb", json!({"on": true}));
        fx.call("away", json!({"on": true}));

        // The user turns both on from the menu before the queue runs.
        let id = fx.id();
        set_do_not_disturb(&mut fx.roster, &id, true, &fx.settings, &fx.path);
        assert_eq!(
            set_away(&fx.rules, true, &fx.settings, &fx.path),
            MenuEffect::Hide
        );

        assert!(!fx.apply(), "already away, so nothing new to hide");
        assert!(
            fx.roster.get(&id).expect("pip").do_not_disturb(),
            "still on, not toggled back off"
        );
        assert!(fx.rules.lock().unwrap().is_away(), "still away");
    }

    fn instance_state(id: &str, director: &model::DirectorSettings) -> InstanceState {
        let character = Arc::new(character());
        let config = model::config_from(director, harness::test_attached());
        InstanceState {
            id: id.to_string(),
            director: fidget_core::director::StaticDirector::new(character.behaviors.clone(), 0),
            pace: paced(&config, &character),
            character,
            model: None,
            recent: Vec::new(),
            recency: fidget_core::director::Recency::default(),
            since_wake: Duration::ZERO,
            since_proactive: Duration::ZERO,
            previous_idle: Duration::MAX,
            chat_turn: false,
            chat_said: false,
            happened_last: None,
            since_state: Duration::ZERO,
            last_state: None,
            last_position: Point { x: 0.0, y: 0.0 },
            addressed: false,
            happened: Happened::Proactive,
            pointer: fidget_core::input::Pointer::with_double_click_ms(500),
            spoken: None,
            speech: fidget_core::speech::SpeechBubble::default(),
            drawn_last: None,
            hovering: false,
            qm: None,
            verbs: Vec::new(),
            menu_hold: None,
            traced_last: None,
            status_last: None,
            status_wake_ms: None,
            first_draw: crate::FirstDraw::Running,
        }
    }

    fn session_line(dir: &std::path::Path) -> serde_json::Value {
        let text = std::fs::read_to_string(dir.join(crate::action_log::FILE)).expect("action log");
        serde_json::from_str(text.lines().next().expect("one session line")).expect("json")
    }

    /// Production change that would fail this: a settings change that installs
    /// a new Completer and leaves the old turns on screen, or a first connection
    /// that tells Chat the session ended before a wake has proved one can answer.
    #[test]
    fn a_settings_retarget_records_the_session_only_once_something_could_answer() {
        model::tests::with_env(None, None, None, || {
            let director = model::resolve("http://localhost:11434", "gemma4", None);
            let configured = model::config_from(&director, harness::test_attached()).configured;
            assert!(configured, "a local endpoint needs no key");
            let id = "buddy-1".to_string();

            let first_dir =
                std::env::temp_dir().join(format!("fidget-session-first-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&first_dir).expect("temp dir");
            session_log::with_session_dir(first_dir.clone(), || {
                let mut slots = completer::tests::slots_awaiting_a_wake(&id);
                let mut live = instance_state(&id, &director);
                let host =
                    Recording::holding(&[("buddy-1", "still talking"), ("buddy-2", "other")]);
                let mut pending = false;

                retarget_for_settings(
                    &host,
                    &mut slots,
                    &mut live,
                    &director,
                    configured,
                    true,
                    &mut pending,
                );

                assert!(pending, "the banner waits for a wake that succeeds");
                assert!(host.shown.lock().expect("shown").is_empty());
                assert_eq!(host.said("buddy-1"), ["still talking"]);
                assert_eq!(host.said("buddy-2"), ["other"]);
                assert!(!slots.waiting(&id), "the wake on the old target is dropped");
                assert!(live.model.is_some(), "the new Completer is installed");
                assert!(
                    !first_dir.join(crate::action_log::FILE).exists(),
                    "no session line before anything can answer"
                );
            });
            std::fs::remove_dir_all(&first_dir).ok();

            let later_dir =
                std::env::temp_dir().join(format!("fidget-session-later-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&later_dir).expect("temp dir");
            session_log::with_session_dir(later_dir.clone(), || {
                let mut slots = completer::tests::slots_awaiting_a_wake(&id);
                let mut live = instance_state(&id, &director);
                let host =
                    Recording::holding(&[("buddy-1", "still talking"), ("buddy-2", "other")]);
                let mut pending = false;

                retarget_for_settings(
                    &host,
                    &mut slots,
                    &mut live,
                    &director,
                    configured,
                    false,
                    &mut pending,
                );

                assert!(!pending);
                assert_eq!(
                    host.shown.lock().expect("shown").as_slice(),
                    [("buddy-1".to_string(), "设置改变了应答者".to_string())]
                );
                assert!(host.said("buddy-1").is_empty(), "the old turns go");
                assert_eq!(host.said("buddy-2"), ["other"]);
                assert!(!slots.waiting(&id));
                assert!(live.model.is_some());
                let line = session_line(&later_dir);
                assert_eq!(line["event"], "session");
                assert_eq!(line["instance"], "buddy-1");
                assert_eq!(line["why"], "设置改变了应答者");
            });
            std::fs::remove_dir_all(&later_dir).ok();
        });
    }

    /// Production change that would fail this: New Session retargets the
    /// Completer and leaves Chat and the Action Log on the conversation it ended.
    #[test]
    fn replacing_a_session_drops_the_wake_and_records_why() {
        model::tests::with_env(None, None, None, || {
            let director = model::resolve("http://localhost:11434", "gemma4", None);
            let configured = model::config_from(&director, harness::test_attached()).configured;
            let id = "buddy-1".to_string();
            let dir =
                std::env::temp_dir().join(format!("fidget-session-new-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            session_log::with_session_dir(dir.clone(), || {
                let mut slots = completer::tests::slots_awaiting_a_wake(&id);
                let mut live = instance_state(&id, &director);
                let host = Recording::holding(&[("buddy-1", "old conversation")]);

                replace_session(
                    &host,
                    &mut slots,
                    &mut live,
                    &director,
                    configured,
                    "已开始新会话",
                    HarnessSession::Drop,
                );

                assert!(
                    !slots.waiting(&id),
                    "the wake on the old session is dropped"
                );
                assert!(live.model.is_some());
                assert!(host.said("buddy-1").is_empty());
                assert_eq!(
                    host.shown.lock().expect("shown").as_slice(),
                    [("buddy-1".to_string(), "已开始新会话".to_string())]
                );
                assert_eq!(session_line(&dir)["why"], "已开始新会话");
            });
            std::fs::remove_dir_all(&dir).ok();
        });
    }
}
