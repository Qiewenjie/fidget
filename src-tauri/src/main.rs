//! fidget's overlay shell.
//!
//! One transparent, always-on-top window per display renders the Character.
//! Click-through on macOS is per-window rather than per-pixel, so a screen-sized
//! transparent window would swallow every click. The shell therefore tracks the
//! cursor and toggles ignore-mouse-events by hit-testing the sprite's alpha,
//! which is what makes the overlay feel like a sprite on the desktop instead of
//! a sheet of glass over it.
//!
//! It also owns the frame loop, which is the only thing that can: the Engine is
//! pure and cannot read a clock, and `WindowSource` reports geometry and nothing
//! else. The loop reads the wall clock and the cursor, asks
//! `SnapshotAssembler` for a `WorldSnapshot`, ticks the Engine, and hands the
//! resulting `Frame` to the webview and to the hit-test.
//!
//! Waking the Director is the loop's too, and for the same reason: a timer
//! is a clock. Static may wake often. A session wake is reactive or backed
//! off (ADR-0008). What it proposes is `director`'s; when it is asked is here.

// A release exe started from Explorer would otherwise get a console window for
// its whole life. Piped std handles still reach `--mcp-stdio` and `--probe-*`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// ponytail: module-wide, though only part of each module is dead on Windows.
// The ceiling is that dead code added inside them goes unwarned there; narrow
// it to `mod form` and the view types when a Windows-only item first lands.
#[cfg_attr(not(unix), allow(dead_code))]
mod acp_wire;
mod action_log;
#[cfg(not(target_os = "macos"))]
mod anchor_window;
mod caffeinate;
mod character_import;
mod chat;
mod chat_surface;
mod completer;
mod consent;
mod content_mark;
mod cursor_mcp;
mod debug;
mod dev_flags;
mod doorbell;
mod frame_loop;
mod glass;
mod harness;
mod i18n;
mod instances;
mod login_item;
#[cfg(unix)]
mod login_path;
mod mcp_http;
mod mcp_resources;
mod menu;
mod menu_action;
mod model;
mod names_hint;
mod overlay_window;
mod package;
mod perception;
mod pi_mcp;
mod pill_focus;
mod platform;
mod possession;
#[cfg_attr(not(unix), allow(dead_code))] // see the note on `consent`
mod secrets;
mod session_log;
#[cfg_attr(not(unix), allow(dead_code))] // see the note on `consent`
mod settings;
mod settings_window;
mod single_instance;
mod tool_content;
mod tray;

#[cfg(not(target_os = "macos"))]
use anchor_window::build_anchor_window;
use chat::{
    emit_chat_notice, forward_ask, forward_form, handle_inbound_wake, open_chat, restore_history,
    settle_ask, show_heard, show_more_thought, show_plan, show_thought, show_tool, ChatChannel,
    ChatMsg, ChatStatus, MinimizedChats, PendingAsks,
};
use chat_surface::Settled;
use frame_loop::run_frame_loop;
use instances::{
    follow_lone_default, load_all_characters, load_instances, opens_first_run_chat,
    requested_instances, roster_specs, spawn_instances, sprite_width,
};
use menu_action::{
    bind_hide_hotkey, check_for_update, describe_menu, install_hide_hotkey, menu_caffeinate,
    quit_harness_on_interrupt, quit_now, CaffeinateToggle,
};
use overlay_window::{place_overlays, CaffeinateShown};
use settings_window::{present_settings, restore_not_applied};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use fidget_core::character::{Character, Primitive};
use fidget_core::director::{Happened, ModelDirector, Pace, Recency, StaticDirector};
use fidget_core::engine::{Cue, Dialogue, Frame, Point, State, Verb};
use fidget_core::input::Pointer;
use fidget_core::overlay::SpriteRect;
use fidget_core::paths;
use fidget_core::roster::{InstanceId, Roster};
use fidget_core::snapshot::starting_position;
use fidget_core::speech::SpeechBubble;
use fidget_core::visibility::HideRules;
use fidget_core::window_source::{Rect, WindowSource};
use harness::Owner;
use secrets::{KeyringStore, SecretStore};
use serde::Serialize;
use settings::{ChatAppearance, InstanceRow, Settings, SettingsOp};
use tauri::Manager;

/// One turn of the frame loop: 62.5Hz while moving. A poll, not an event stream: a
/// click-through window receives no mouse events, and the Engine advances on
/// elapsed time.
const ENGINE_TICK: Duration = Duration::from_millis(16);

/// How often the Free tier is read. Far less often than the frame loop: the
/// answers change at human speed, and each read is two AppKit/CoreGraphics
/// calls the sprite's physics have no use for.
const SENSE_INTERVAL: Duration = Duration::from_secs(1);

/// Prefix of every overlay window label. Chat and Settings use other prefixes.
const OVERLAY_PREFIX: &str = "overlay-";

/// The overlay covering the display at `index`. The index is both the name
/// and how the frame loop finds it; `capabilities/overlay.json` grants every
/// `overlay-*` the same permissions.
fn overlay_label(index: usize) -> String {
    format!("{OVERLAY_PREFIX}{index}")
}

/// Whether `label` names an overlay window. Both keyboard hand-backs use
/// this, so a label-scheme change cannot skip overlays on one platform only.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn is_overlay_label(label: &str) -> bool {
    label.starts_with(OVERLAY_PREFIX)
}

/// The Chat surface belonging to `id`. Outside `overlay-` on purpose:
/// `place_overlays` hides every `overlay-{n}` past the display count, so a
/// Chat surface sharing that prefix would vanish when a display goes away.
fn chat_label(id: &str) -> String {
    format!("chat-{id}")
}

/// Whether the window labelled `label` is a Chat that draws a row `owner`
/// owns. A row no Instance owns, as a sign-in link before any turn, goes to
/// every Chat so whichever one is open can answer it.
fn draws_in(owner: &Owner, label: &str) -> bool {
    match owner {
        Owner::Instance(instance) => label == chat_label(instance),
        Owner::EveryChat => label.starts_with("chat-"),
    }
}

/// The event carrying each `Frame` to the webview.
const FRAME_EVENT: &str = "frame";

/// Unsettled forwarded asks, so `chat_ready` can replay them to a surface that
/// opens later, each beside the owner whose Chat draws it. One lock covers both
/// fields and their emits, or a settlement mid-replay leaves an unretired row.
#[derive(Default)]
struct Pending {
    asks: Vec<(Owner, harness::PermissionAsk)>,
    forms: Vec<(Owner, harness::ElicitationForm)>,
    /// Sticky attach notes held for `chat_ready` replay (window missing or not
    /// listening yet). One note per Instance; a later notice replaces.
    notices: Vec<(String, String)>,
    /// Owners whose Chat was already asked for. Opening posts to the main thread,
    /// so a second row before it lands would queue a second focus grab. An owner
    /// leaves when its last ask or form settles.
    opened: HashSet<Owner>,
}

impl Pending {
    /// Keep `ask` for the next Chat to open, and say whether to open one for
    /// it now. Do Not Disturb opens nothing, even for a question with a
    /// deadline: the turn times out, never an answer of ours (ADR-0018).
    fn hold_ask(
        &mut self,
        owner: &Owner,
        ask: &harness::PermissionAsk,
        shut: bool,
        dnd: bool,
    ) -> bool {
        self.asks.push((owner.clone(), ask.clone()));
        shut && !dnd && self.opened.insert(owner.clone())
    }

    /// Retire `request` from the replay.
    fn settle(&mut self, request: &str) {
        self.asks.retain(|(_, ask)| ask.request != request);
        self.forms.retain(|(_, form)| form.request != request);
        let (asks, forms) = (&self.asks, &self.forms);
        self.opened.retain(|owner| {
            asks.iter().any(|(held, _)| held == owner)
                || forms.iter().any(|(held, _)| held == owner)
        });
    }

    /// Keep `form` for the next Chat to open, and say whether to open one for
    /// it now. A link that waits opens nothing, as Do Not Disturb does.
    fn hold_form(
        &mut self,
        owner: &Owner,
        form: &harness::ElicitationForm,
        shut: bool,
        dnd: bool,
    ) -> bool {
        self.forms.push((owner.clone(), form.clone()));
        shut && !form.waits && !dnd && self.opened.insert(owner.clone())
    }

    /// The open asks and forms the Chat labelled `label` draws when it opens.
    fn drawn_in<'a>(
        &'a self,
        label: &'a str,
    ) -> (
        impl Iterator<Item = &'a harness::PermissionAsk>,
        impl Iterator<Item = &'a harness::ElicitationForm>,
    ) {
        (
            self.asks
                .iter()
                .filter(move |(owner, _)| draws_in(owner, label))
                .map(|(_, ask)| ask),
            self.forms
                .iter()
                .filter(move |(owner, _)| draws_in(owner, label))
                .map(|(_, form)| form),
        )
    }

    fn hold_notice(&mut self, instance: &str, text: String) {
        self.notices.retain(|(id, _)| id != instance);
        self.notices.push((instance.to_string(), text));
    }

    fn take_notices(&mut self, instance: &str) -> Vec<String> {
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        for (id, text) in self.notices.drain(..) {
            if id == instance {
                taken.push(text);
            } else {
                kept.push((id, text));
            }
        }
        self.notices = kept;
        taken
    }
}

/// Director config and the last Character Prompt, for the frame loop.
struct DirectorRun {
    config: model::DirectorConfig,
    settings: model::DirectorSettings,
    inspect: Arc<Mutex<model::DirectorInspect>>,
}

/// Where the sprite was last drawn, and what it was drawn as. Kept for one
/// tick so the hit-test asks about the sprite the user is looking at rather
/// than the one this tick is about to produce.
struct Drawn {
    rect: SpriteRect,
    /// The tick's Frame, so the hit-test resolves the art, variant draw,
    /// beat and facing the user saw. This tick's may already differ.
    frame: Frame,
}

/// What the last `engine:` line said about an Instance. Trace prints on
/// change; everything the line carries is in here, or a field that moved
/// alone would stop appearing after the first tick that moved only it.
#[derive(PartialEq)]
struct Traced {
    behavior: Option<String>,
    primitive: Option<Primitive>,
    animation: &'static str,
    state: State,
}

/// Shell state one Instance keeps between ticks. Sharing any of it would be
/// visible: one Director would lockstep two characters; one `Pointer` would
/// count a double-click on one toward a Summon on the other.
struct InstanceState {
    id: InstanceId,
    /// The Character this Instance runs, shared with every other Instance
    /// running the same one.
    character: Arc<Character>,
    director: StaticDirector,
    model: Option<Arc<ModelDirector<completer::AnyCompleter>>>,
    recent: Vec<String>,
    /// The last few seconds, for the wake that answers a verb.
    recency: Recency,
    pace: Pace,
    since_wake: Duration,
    since_proactive: Duration,
    previous_idle: Duration,
    /// Whether the call on the wire answers a typed line, so the surface can be
    /// told when newest-wins throws that answer away (ADR-0016). `Slots` knows
    /// only that a call is out, and the wake clears `happened` as it sends.
    chat_turn: bool,
    /// A line the user sent this tick. Taken into the Engine's snapshot so a
    /// chat resets sleep, then cleared. The chat channel is the signal.
    chat_said: bool,
    /// The `Happened` that drove the last session wake, as `happened_cell`
    /// names it. `None` until one has: nothing has been asked here yet.
    happened_last: Option<&'static str>,
    since_state: Duration,
    last_state: Option<State>,
    last_position: Point,
    addressed: bool,
    happened: Happened,
    pointer: Pointer,
    /// The last line spoken and which overlay showed it, so a crossing
    /// carries it. See `draw_response`.
    spoken: Option<Spoken>,
    speech: SpeechBubble,
    drawn_last: Option<Drawn>,
    /// Whether the cursor hovered this Instance last tick, by `AlphaMask::hovers`.
    hovering: bool,
    /// The open quick-message draft, refreshed from the overlay's report each tick.
    qm: Option<fidget_core::quick_message::QmDraft>,
    /// This tick's verbs, decided before any Instance is ticked. Held on the
    /// Instance because `press_target` has to see every hit-test before any
    /// pointer is told whether the press was its own.
    verbs: Vec<Verb>,
    /// The menu this Instance has open, and `None` when it has none. While it is
    /// `Some`, the frame loop re-injects `Verb::Menu` every tick, which is what
    /// holds the Instance still under the popup.
    menu_hold: Option<MenuHold>,
    /// The subject of the last `engine:` line. `None` while the switch is off,
    /// so turning it on always opens with a line rather than waiting for the
    /// sprite to do something new.
    traced_last: Option<Traced>,
    /// What the status bar was last told, so the push happens on change rather
    /// than every tick. `None` re-sends: a surface that has just said it is
    /// listening has drawn nothing yet.
    status_last: Option<ChatStatus>,
    /// The countdown last pushed with it. Kept out of `ChatStatus` because it
    /// falls a millisecond per millisecond and the window subtracts for itself;
    /// only a deadline that *moved* is worth a push.
    status_wake_ms: Option<u64>,
    /// Whether this Instance's clock waits for its overlay's first draw: an
    /// Instance that comes up with the app waits, a later Summon runs.
    first_draw: FirstDraw,
}

impl InstanceState {
    /// Time left until the next proactive wake, as the countdown bar shows it.
    fn next_wake_in(&self) -> Duration {
        self.pace.wait().saturating_sub(self.since_proactive)
    }

    /// Moves the next proactive wake to `delay` from now.
    fn set_next_wake_in(&mut self, delay: Duration) {
        self.pace.set_wait(self.since_proactive + delay);
    }
}

/// One open menu, from the frame loop's side.
struct MenuHold {
    /// What the rows of the menu on screen mean. Kept rather than looked up
    /// again when the click arrives: a package installed while it is open
    /// must not change what its rows do.
    actions: HashMap<String, menu::MenuAction>,
    elapsed: Duration,
}

/// What the main thread tells the frame loop about the menu it was asked to
/// pop. Two messages rather than one because a menu can close without
/// choosing, and nothing arrives on the event channel when the user presses Escape.
enum MenuSignal {
    /// A row was chosen, by the id the description gave it.
    Chose(String),
    /// The popup is gone, whether or not anything was chosen.
    Closed,
}

/// Both ends of the menu's channel. They travel as a pair because the app's
/// menu event hook is registered before the frame loop starts and needs a
/// sender of its own.
struct MenuChannel {
    sender: mpsc::Sender<MenuSignal>,
    receiver: mpsc::Receiver<MenuSignal>,
    quit_generation: Arc<AtomicU64>,
}

/// The next frame tells every overlay why the quick-message pill should yield.
/// Taken once, so a choice does not dismiss the pill on every later tick.
#[derive(Default)]
struct QuickMessageAside(Mutex<Option<&'static str>>);

impl QuickMessageAside {
    fn note(&self, reason: &'static str) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(reason);
        }
    }

    fn take(&self) -> Option<&'static str> {
        self.0.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// Settings plus the live roster the settings window reads.
/// Where the next Settings snapshot points, once.
#[derive(Default)]
struct RevealSlot(Mutex<Option<settings::form::Reveal>>);

impl RevealSlot {
    fn aim(&self, reveal: settings::form::Reveal) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(reveal);
        }
    }

    fn take(&self) -> Option<settings::form::RevealTarget> {
        self.0
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .map(settings::form::Reveal::target)
    }
}

struct SettingsState {
    settings: Arc<Mutex<Settings>>,
    path: PathBuf,
    installed: Vec<String>,
    /// Each installed Character's Personality Prompt, by Character name. Read
    /// once at launch, because a package changes only between runs, and shared
    /// so the Prompt tab asking for it costs no copy of every prompt installed.
    personalities: Arc<BTreeMap<String, String>>,
    /// Declared Behavior names, same key as `personalities`. The Prompt tab
    /// draws the app-level instructions from these, so the roster it shows is
    /// the one the opening turn names.
    behavior_names: Arc<BTreeMap<String, Vec<String>>>,
    instances: Arc<Mutex<Vec<InstanceRow>>>,
    /// The frame loop locks `settings` then this. Never hold this while you
    /// take `settings`, or the two threads deadlock.
    inspect: Arc<Mutex<model::DirectorInspect>>,
    ops: mpsc::Sender<SettingsOp>,
    rules: Arc<Mutex<HideRules>>,
    secrets: Arc<dyn SecretStore>,
    /// Taken by the next snapshot. A window that is still loading has no
    /// listeners, so an event aimed at it would be gone.
    reveal: RevealSlot,
    /// Proves `harness::attach` ran.
    attached: harness::Attached,
    /// Generation of the Settings window. `settings_loaded` matches it once
    /// navigation finishes. MoveFocus while they differ hangs WebView2.
    settings_built: AtomicU64,
    settings_loaded: AtomicU64,
    /// When this document started loading. Cleared once navigation finishes.
    /// An open past the deadline drops the window.
    loading_since: Mutex<Option<Instant>>,
    /// Set while a stalled window is being destroyed. The replacement is
    /// built once `Destroyed` frees the label.
    rebuild_after_destroy: AtomicBool,
}

/// How long a hold survives without hearing anything. A backstop: `Closed`
/// ends the hold; this only matters if it never comes, or an Instance stays
/// frozen under a menu that is no longer there for as long as the app runs.
const MENU_HOLD_TIMEOUT: Duration = Duration::from_secs(120);

/// Where one Instance is to be drawn in one overlay, in logical points from
/// that overlay's top-left, and which Animation frame to draw.
#[derive(Clone, Serialize)]
struct SpritePlacement<'a> {
    /// The Instance this sprite belongs to, so the renderer keeps one element
    /// per Instance across ticks rather than redrawing a fresh set. An id that
    /// stops arriving is an Instance that was dismissed, and its element goes.
    id: &'a str,
    /// Which Character's art to draw from. Instances may run different
    /// Characters, and two running the same one name the same art.
    character: &'a str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    /// The Animation whose art to draw — the one `Character::draw` resolved
    /// (a variant, or an optional Animation's fallback), which is not always
    /// the name the Engine asked with.
    animation: &'a str,
    frame_index: usize,
    /// -1 to mirror, 1 as authored. `Character::draw`'s answer, not the
    /// heading: a left-strip Character already faces that way, and
    /// mirroring would turn it back round. Hit-test uses the same answer.
    mirror: i8,
    /// A line to speak on this tick only. Dialogue is an event, not a state.
    /// The webview latches it and owns display duration. `None` on every
    /// overlay but the bubble owner's.
    dialogue: Option<String>,
    /// Real AI reply vs local default line; gates hover revive.
    dialogue_real: bool,
    /// Whether to show the thinking ellipsis, from what the Instance has on the
    /// wire. Grace and min-hold live in the webview so the Engine stays tick-pure.
    /// False on every overlay but the bubble owner's.
    thinking: bool,
    /// On this tick only: a touch was dropped because a question waits on the
    /// user (ADR-0016), so the bubble points at Chat. False off the bubble owner.
    asking: bool,
    /// The cursor hovers this Instance, by `AlphaMask::hovers`: :hover misses
    /// it once Chat has closed. Bubble owner only, like the pill. False during
    /// a pointer gesture.
    hovered: bool,
    /// This Instance's menu is open, so the pill does not arm under it.
    /// Bubble owner only, like `hovered`.
    menu_open: bool,
    /// Whether this overlay draws this Instance's bubble (`bubble_owner`).
    /// Still sent to the overlays that lost, which drop the bubble they were
    /// showing on the tick the answer changes.
    bubble: bool,
    /// Cue to play this tick only, by the name the webview keys visual and
    /// sound by. `None` on every overlay but the bubble owner's: every overlay
    /// draws the art, so a cue from all of them is one sound per display.
    cue: Option<&'static str>,
    /// Where a landing touched, in this overlay's coordinates, and the normal of
    /// what it touched, which the webview turns into the ripple's inset and
    /// rotation. `None` off the bubble owner, like the cue it goes with.
    ripple_x: Option<i32>,
    ripple_y: Option<i32>,
    ripple_normal: Option<fidget_core::engine::Point>,
    /// The open quick-message draft. `None` off the bubble owner, so exactly one
    /// overlay draws the pill and the text follows the Instance across a seam.
    qm: Option<&'a fidget_core::quick_message::QmDraft>,
    /// The user possesses this Instance. Only the bubble owner draws the card.
    possessed: bool,
    /// Focus left. The card asks for a click, and the keys were dropped.
    paused: bool,
    /// Jump bar fill, from 0 to 1, while Space is held. `None` hides the bar.
    charge: Option<f64>,
    /// Digit-row labels, one joined name string per key. Only the bubble
    /// owner, and only while possessed: the card is not drawn anywhere else.
    digits: &'a [String],
}

/// What the Chat button and the menu row show.
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct CaffeinateFrame {
    on: bool,
    reason: Option<String>,
}

pub(crate) fn caffeinate_frame(
    fact: fidget_core::caffeinate::Fact,
    configured: Result<fidget_core::caffeinate::Flags, fidget_core::caffeinate::Empty>,
) -> CaffeinateFrame {
    let reason = configured
        .err()
        .map(|_| fidget_core::caffeinate::Empty::REASON.to_string());
    // With nothing to keep the computer awake with, the cup and the menu row
    // are disabled the way an empty flag set disables them.
    let reason = reason.or_else(|| caffeinate::Caffeinate::unavailable().map(str::to_string));
    CaffeinateFrame {
        on: configured.is_ok() && fact.on(),
        reason,
    }
}

impl<'a> SpritePlacement<'a> {
    /// One Instance as one overlay sees it, in that overlay's coordinates. Only
    /// the bubble owner gets the line, the indicator and the cue. The Shell knows
    /// the owner, and the webview would have to reconstruct it.
    fn new(instance: &'a Placed, display: Rect, index: usize) -> Self {
        let local = instance.sprite.in_overlay(display);
        let bubble = instance.owner == Some(index);
        // Rounded like `in_overlay`, so a floor ripple lands under the drawn feet.
        let contact = instance.contact.filter(|_| bubble);
        Self {
            id: &instance.id,
            character: &instance.character,
            x: local.x,
            y: local.y,
            width: instance.width,
            height: instance.height,
            animation: &instance.animation,
            frame_index: instance.frame_index,
            mirror: instance.mirror,
            dialogue: instance.dialogue.as_ref().filter(|_| bubble).cloned(),
            dialogue_real: bubble && instance.dialogue_real,
            thinking: bubble && instance.thinking,
            asking: bubble && instance.asking,
            hovered: bubble && instance.hovered,
            menu_open: bubble && instance.menu_open,
            bubble,
            cue: instance.cue.filter(|_| bubble).map(Cue::name),
            ripple_x: contact.map(|c| c.point.x.round() as i32 - display.x.round() as i32),
            ripple_y: contact.map(|c| c.point.y.round() as i32 - display.y.round() as i32),
            ripple_normal: contact.map(|c| c.normal),
            qm: instance.qm.as_ref().filter(|_| bubble),
            possessed: bubble && instance.possessed,
            paused: bubble && instance.paused,
            charge: instance.charge.filter(|_| bubble),
            digits: if bubble && instance.possessed {
                instance.digits.as_slice()
            } else {
                &[]
            },
        }
    }
}

/// One tick's instruction to the renderer. Pushed so the webview holds no
/// state. One message for every sprite, because the list is also which
/// Instances still exist; sent separately, a dismiss would look like a late frame.
#[derive(Clone, Serialize)]
struct Placement<'a> {
    sprites: Vec<SpritePlacement<'a>>,
    /// Hide-rules visibility, on every frame: the first tick fires before the
    /// webview is listening, and a repeated frame is not sent, so
    /// `FRAME_RESEND` is what keeps a hidden-at-launch Character from staying on top.
    visible: bool,
    fade_ms: u32,
    /// Whether a cue this frame may be heard as well as seen. Decided in
    /// Settings, where Do Not Disturb takes part; the webview only
    /// obeys.
    sound: bool,
    /// How long a hover waits before the quick message pill opens, in ms. On
    /// every frame, so a change in Settings lands on the next hover.
    hover_delay_ms: u64,
    /// Do Not Disturb, on every frame, so the overlay sees the switch.
    do_not_disturb: bool,
    /// A menu choice that dismisses the quick-message pill, for this tick only.
    aside: Option<&'static str>,
    /// The Chat UI and Light/Dark the Possession card wears, on every frame,
    /// so a switch in Settings repaints an open card on the next tick.
    chat_ui: &'a str,
    chat_appearance: ChatAppearance,
    /// The display's usable area in this overlay's coordinates. The window
    /// covers the whole frame, so a card inset from (0, 0) sits on the menu bar.
    work_area: WorkArea,
}

/// Usable area in one overlay's coordinates. See `usable_in_overlay`.
#[derive(Clone, Copy, Serialize)]
struct WorkArea {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

struct Spoken {
    /// The line and its producer, so a replay speaks for whoever said it and
    /// not for whatever the current Frame or proposal holds.
    line: Dialogue,
    at: Instant,
    owner: Option<usize>,
}

/// The longest the renderer keeps a line up — `bubbleDuration`'s clamp in
/// `src/bubble.js`. A line older than this cannot still be showing anywhere,
/// so it is never carried.
const CARRY_WINDOW: Duration = Duration::from_secs(8);

/// Dialogue this tick: the Engine's new line, or the last one re-pulsed to an
/// owner that hasn't heard it, after a seam crossing or once its page listens.
/// Only the bubble owner latches the one-tick pulse, so either would lose it.
fn draw_response(
    spoken: &mut Option<Spoken>,
    said: Option<&Dialogue>,
    owner: Option<usize>,
    listening: bool,
    now: Instant,
) -> Option<Dialogue> {
    let unheard = owner.is_some() && !listening;
    let owner = owner.filter(|_| listening);
    if let Some(line) = said {
        *spoken = Some(Spoken {
            line: line.clone(),
            at: now,
            owner,
        });
        return (!unheard).then(|| line.clone());
    }
    let carried = spoken.as_mut()?;
    if carried.owner == owner || now.duration_since(carried.at) > CARRY_WINDOW {
        return None;
    }
    carried.owner = owner;
    Some(carried.line.clone())
}

/// The longest a launch Instance waits for its first draw. A page whose
/// `character` load failed never draws, and WebView2 can listen seconds late.
/// A calibration knob: hold plus fall must fit `wait_for_rest`'s ceiling.
const FIRST_DRAW_CEILING: Duration = Duration::from_secs(3);

/// Whether an Instance's clock runs yet. A launch Instance waits until the
/// overlay under its feet has drawn its art, so the user first sees the spawn
/// pose, not a sprite halfway down its fall. `Running` is terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstDraw {
    /// Spawned with the app and not yet seen. `held` is wall time spent waiting.
    Waiting {
        held: Duration,
    },
    Running,
}

impl FirstDraw {
    /// Whether this Instance's clocks advance this tick. The releasing tick
    /// runs on that tick's time only, so the drop starts from rest. The release
    /// traces why: the owner overlay drew it, nobody can see it, or the ceiling.
    fn runs(&mut self, id: &str, elapsed: Duration, owner_drew: bool, visible: bool) -> bool {
        let FirstDraw::Waiting { held } = *self else {
            return true;
        };
        let held = held + elapsed;
        let why = if owner_drew {
            "drew"
        } else if !visible {
            "hidden"
        } else if held >= FIRST_DRAW_CEILING {
            "ceiling"
        } else {
            *self = FirstDraw::Waiting { held };
            return false;
        };
        *self = FirstDraw::Running;
        if dev_flags::TRACE_FRAMES.is_on() {
            eprintln!("first-draw: {id} {why} after {}ms", held.as_millis());
        }
        true
    }
}

/// What one Instance's tick decided to draw, in the space every display
/// shares. Worked out once, then turned into each overlay's rectangle.
/// Art names are owned so this outlives the Character borrow.
struct Placed {
    id: InstanceId,
    character: String,
    sprite: SpriteRect,
    width: i32,
    height: i32,
    animation: String,
    frame_index: usize,
    mirror: i8,
    dialogue: Option<String>,
    /// The line is a real AI reply (chat/perception/voice), not a
    /// local default line; only real lines revive on hover.
    dialogue_real: bool,
    thinking: bool,
    asking: bool,
    hovered: bool,
    menu_open: bool,
    cue: Option<Cue>,
    /// Where this tick's landing touched, in the space every display shares.
    contact: Option<fidget_core::engine::RippleContact>,
    /// The overlay that draws the bubble, decided once from the feet
    /// (`bubble_owner`); `None` while the feet are on no display.
    owner: Option<usize>,
    /// The open quick-message draft, carried to the bubble owner like `dialogue`.
    qm: Option<fidget_core::quick_message::QmDraft>,
    possessed: bool,
    paused: bool,
    charge: Option<f64>,
    /// What digits 1 to 9 play, so the card can label them. A merge
    /// joins the names with `/`.
    digits: Vec<String>,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    mask: std::sync::Arc<fidget_core::overlay::AlphaMask>,
}

/// Every Animation's frames as `data:` URLs, in play order. Paths would need
/// a filesystem scope for packages outside the front end; the webview indexes
/// this list the same way `Character::draw` walks `Animation::frames`.
fn art_urls(character: &Character) -> BTreeMap<String, Vec<String>> {
    // A frame two Animations share is encoded once and named twice.
    let urls: BTreeMap<&String, String> = character
        .art
        .iter()
        .map(|(frame, art)| {
            let url = format!("data:image/png;base64,{}", STANDARD.encode(&art.png));
            (frame, url)
        })
        .collect();

    character
        .animations
        .iter()
        .map(|(name, animation)| {
            let frames = animation.frames.iter().map(|frame| urls[frame].clone());
            (name.clone(), frames.collect())
        })
        .collect()
}

/// What the webview needs of one Character: the art as `data:` URLs, and
/// whether to smooth it when scaling (the Character Manifest's `render_mode`).
#[derive(serde::Serialize)]
struct CharacterArt {
    art: BTreeMap<String, Vec<String>>,
    smooth: bool,
}

/// Every Character on screen, keyed by Character rather than Instance so two
/// Instances of one Character share one encoded sheet.
#[derive(serde::Serialize)]
struct ArtUrls {
    characters: BTreeMap<String, CharacterArt>,
}

/// `ArtUrls` and its JSON, encoded once by whichever asks first: setup's own
/// thread, or a `character` call that arrives before it is done.
struct ArtJson {
    art: ArtUrls,
    json: std::sync::OnceLock<String>,
}

impl ArtJson {
    fn new(art: ArtUrls) -> Self {
        Self {
            art,
            json: std::sync::OnceLock::new(),
        }
    }

    fn json(&self) -> &str {
        self.json
            .get_or_init(|| serde_json::to_string(&self.art).expect("ArtUrls always serializes"))
    }
}

fn character_response(art: &ArtJson) -> tauri::ipc::Response {
    tauri::ipc::Response::new(art.json().to_owned())
}

/// The art of every Character on screen, fetched once when the webview
/// loads. A command rather than an event: setup would race the overlay's
/// listener. Async, so waiting on the encode never holds the main thread.
#[tauri::command]
async fn character(art: tauri::State<'_, Arc<ArtJson>>) -> Result<tauri::ipc::Response, ()> {
    Ok(character_response(art.inner()))
}

/// Chat window title: Instance name, or the id when the roster holds no row.
/// The id is a real fallback: a Character switch can drop the row between
/// the click and this lookup, and a window titled by id is better than none.
fn instance_title(rows: &[InstanceRow], id: &str) -> String {
    rows.iter()
        .find(|row| row.id == id)
        .map_or_else(|| id.to_string(), |row| row.name.clone())
}

fn millis(span: std::time::Duration) -> f64 {
    span.as_secs_f64() * 1000.0
}

/// One Instance's wake clock: config interval grown at the Character's rate.
/// The two halves come from different places every time, so the pairing is
/// written once rather than at each of the four sites that builds a `Pace`.
pub(crate) fn paced(config: &model::DirectorConfig, character: &Character) -> Pace {
    Pace::with_growth(
        config.ambient_first,
        character.model_base,
        character.model_power,
    )
}

fn spawn_live(
    roster: &mut Roster,
    lives: &mut Vec<InstanceState>,
    characters: &BTreeMap<String, Arc<Character>>,
    character_name: &str,
    instance_name: String,
    config: &model::DirectorConfig,
    settings: &model::DirectorSettings,
) {
    let Some(character) = characters.get(character_name).cloned() else {
        eprintln!("menu: no Character named {character_name}");
        return;
    };
    let start = lives
        .last()
        .and_then(|live| live.drawn_last.as_ref())
        .map(|drawn| Point {
            x: f64::from(drawn.rect.x) + sprite_width(&character) + 16.0,
            y: f64::from(drawn.rect.y),
        })
        .unwrap_or(Point { x: 80.0, y: 80.0 });
    let name = if instance_name.is_empty() {
        character.name.clone()
    } else {
        instance_name
    };
    let id = roster.spawn(&character, name, start);
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64);
    lives.push(InstanceState {
        id: id.clone(),
        director: StaticDirector::new(character.behaviors.clone(), seed),
        model: config.configured.then(|| {
            Arc::new(ModelDirector::new(
                completer::completer_from(settings).expect("configured means a Completer exists"),
                character.behaviors.keys().cloned(),
                id.clone(),
                character.name.clone(),
                model::blank(),
            ))
        }),
        recent: Vec::new(),
        recency: Recency::default(),
        pace: paced(config, &character),
        since_wake: Duration::ZERO,
        since_state: Duration::ZERO,
        since_proactive: Duration::ZERO,
        previous_idle: Duration::MAX,
        last_state: None,
        last_position: start,
        addressed: false,
        happened: Happened::Proactive,
        chat_turn: false,
        chat_said: false,
        pointer: Pointer::with_double_click_ms(platform::double_click_interval_ms()),
        spoken: None,
        speech: SpeechBubble::default(),
        drawn_last: None,
        hovering: false,
        qm: None,
        traced_last: None,
        status_last: None,
        status_wake_ms: None,
        happened_last: None,
        verbs: Vec::new(),
        menu_hold: None,
        first_draw: FirstDraw::Running,
        character,
    });
}

/// The menu bar icon. Held so a toggle on the frame-loop thread can rebuild
/// the menu on the main thread, where the native objects live.
struct TrayHandle(Mutex<Option<tauri::tray::TrayIcon>>);

struct FrameExtras {
    settings: Arc<Mutex<Settings>>,
    settings_path: PathBuf,
    characters: BTreeMap<String, Arc<Character>>,
    instances: Arc<Mutex<Vec<InstanceRow>>>,
    ops: mpsc::Receiver<SettingsOp>,
    chat: mpsc::Receiver<ChatMsg>,
    /// `tools/call`s from the loopback MCP server, which are dispatched on the
    /// frame-loop thread because that is where the `Roster` is (ADR-0023).
    mcp: mpsc::Receiver<mcp_http::Call>,
    caffeinate: mpsc::Receiver<fidget_core::caffeinate::Request>,
}

fn main() {
    fidget::process_log::init();

    // Same Completer, no overlay. scripts/probe-model.sh is the face of this.
    if std::env::args().any(|arg| arg == "--probe-model") {
        std::process::exit(model::run_probe());
    }

    // The same, one hop further out: the Harness attached and one turn run.
    // scripts/probe-harness.sh is the face of this.
    if std::env::args().any(|arg| arg == "--probe-harness") {
        std::process::exit(harness::run_probe());
    }

    // This process *is* the stdio MCP server: never the overlay. The Harness
    // child is a new process, so it does not share the shell's ACP runtime.
    if std::env::args().any(|arg| arg == "--mcp-stdio") {
        fidget_mcp_server::run();
        return;
    }

    // The launcher probe runs `<exe> --version` before attaching a
    // Harness; for the built-in Muse preset that exe is this one, so the
    // flag answers here instead of opening the overlay.
    if std::env::args().any(|arg| arg == "--version") {
        println!("fidget {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    // This process *is* the Muse ACP adapter: the `muse` Harness preset
    // re-executes the app with this flag, and the adapter forwards turns
    // to the local Muse gadget bridge (crates/muse-acp).
    if std::env::args().any(|arg| arg == "--muse-acp") {
        let args: Vec<String> = std::env::args().skip(1).collect();
        fidget_muse_acp::main_from_args(&args);
        return;
    }

    // One overlay per data folder: a repeat launch exits here instead of
    // doubling every proactive trigger and racing the settings file. The
    // subcommands above return before this, so the adapter child this app
    // spawns is never the instance turned away.
    let _single_instance = match single_instance::acquire(&paths::data_dir()) {
        Some(guard) => guard,
        None => {
            fidget::eprintln_and_log!(
                "single-instance: another fidget already runs for this data folder; exiting"
            );
            return;
        }
    };

    // Before the builder, because the builder is where GTK initializes and GDK
    // reads GDK_BACKEND once, when it opens the display. A no-op off Linux.
    platform::prefer_x11_backend();

    // Before the builder, so the first Harness probe and spawn see it. Windows
    // reads PATH from the registry and needs none of this.
    #[cfg(unix)]
    login_path::adopt();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            character,
            overlay_window::overlay_primary,
            overlay_window::overlay_secondary,
            overlay_window::overlay_composing,
            overlay_window::overlay_report_qm_draft,
            overlay_window::overlay_possession_key,
            overlay_window::overlay_rects,
            overlay_window::overlay_trace_bubble,
            overlay_window::overlay_hit_tests_hotspots,
            overlay_window::overlay_traces_cadence,
            overlay_window::overlay_cadence,
            overlay_window::overlay_open_chat,
            overlay_window::toggle_caffeinate,
            overlay_window::caffeinate_view,
            overlay_window::overlay_request_focus,
            overlay_window::overlay_has_foreground,
            chat::chat_opening,
            chat::chat_send,
            chat::chat_prompt,
            chat::chat_ready,
            overlay_window::overlay_listening,
            overlay_window::overlay_drew,
            settings_window::names_hint_act,
            chat::permission_answer,
            chat::elicitation_answer,
            chat::open_link,
            chat::select_harness,
            chat::sign_in,
            settings_window::show_settings,
            settings_window::show_ai_source,
            settings_window::settings_snapshot,
            settings_window::settings_event,
            character_import::character_import_list,
            character_import::character_import_zip,
            character_import::character_import_folder,
            character_import::character_import_remove
        ])
        .setup(|app| {
            // No Character means no overlay. Reported and exited rather than
            // returned as a setup error: Tauri turns that into a panic the
            // event loop cannot unwind, burying the one line under a backtrace.
            let settings_file = settings::settings_path(&paths::data_dir());
            let (mut settings, first_launch) = Settings::load_launch(&settings_file);
            // Before anything reads a development switch: the frame loop and
            // the overlay panel load them from `dev_flags`, not the env.
            dev_flags::seed(&settings);
            i18n::apply(&settings.language);
            // The WebKitGTK this process loaded, which an AppImage bundles.
            #[cfg(target_os = "linux")]
            if let Ok(version) = tauri::webview_version() {
                fidget::eprintln_and_log!("webkit: WebKitGTK {version}");
            }
            #[cfg(target_os = "macos")]
            consent::set_wanted(
                consent::CapabilityId::Accessibility,
                settings.use_accessibility,
            );
            consent::set_wanted(
                consent::CapabilityId::WindowNames,
                settings.use_window_names,
            );
            #[cfg(target_os = "macos")]
            consent::set_wanted(
                consent::CapabilityId::InputMonitoring,
                settings.use_input_monitoring,
            );
            let wanted = requested_instances(&settings).unwrap_or_else(|why| {
                fidget::eprintln_and_log!("instances: {why}");
                std::process::exit(1);
            });
            let mut loaded = load_instances(&app.handle().clone(), &wanted, &settings)
                .unwrap_or_else(|why| {
                    fidget::eprintln_and_log!("character: {why}");
                    std::process::exit(1);
                });

            // Every installed package's art, so a switch or a spawn does not
            // have to wait for a reload the overlay never does.
            let (art, character_cache) = load_all_characters(&app.handle().clone());
            follow_lone_default(&mut loaded, &character_cache);
            let mut characters = art;
            for (_, character) in &loaded {
                characters
                    .entry(character.name.clone())
                    .or_insert_with(|| CharacterArt {
                        art: art_urls(character),
                        smooth: character.smooth,
                    });
            }
            // Off the main thread: a debug build spends ~300 ms on the JSON,
            // and the overlay page asks for it only after it loads.
            let art = Arc::new(ArtJson::new(ArtUrls { characters }));
            app.manage(Arc::clone(&art));
            std::thread::spawn(move || {
                art.json();
            });
            let installed: Vec<String> = character_cache.keys().cloned().collect();

            // Show in the Dock so users have a findable anchor when the menu
            // bar is crowded. The tray icon remains the settings door.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Regular);
            #[cfg(target_os = "macos")]
            platform::watch_delivered_presses();

            // Windows and Linux get an off-screen taskbar anchor that opens Settings, like
            // the Dock icon. Hold Ctrl+C until the quit handler is in, so the gap between
            // webviews cannot take ExitProcess; each later WebView nests its own hold.
            #[cfg(windows)]
            let spawned_ctrl_c = platform::SpawnedCtrlC::hold();
            #[cfg(not(target_os = "macos"))]
            build_anchor_window(app.handle())?;

            // Read before the overlays are built rather than after the loop
            // starts: reading which part of a display is usable means asking
            // AppKit, and only the main thread may do that.
            let (source, displays) = platform::window_source(app.handle().clone());
            let start = starting_position(&source.snapshot());

            // Which Dock the physics got. Printed because the difference is
            // invisible until a sprite walks past the Dock's real end.
            if cfg!(target_os = "macos") {
                match displays.read().dock {
                    Some((dock, source)) => fidget::eprintln_and_log!(
                        "dock: true bounds via {source:?}, {}x{} at {},{}",
                        dock.width,
                        dock.height,
                        dock.x,
                        dock.y
                    ),
                    None => fidget::eprintln_and_log!(
                        "dock: full-width floor; no source reported a bottom Dock — \
                         a side or hidden Dock has nothing to report, and granting \
                         Fidget Accessibility only helps where one exists"
                    ),
                }
            }

            // One overlay per display, so a Character straddling a seam is
            // drawn whole. The frame loop keeps the set in step with a desktop
            // that gains or loses a display.
            let covered = displays.read().frames;
            if covered.is_empty() {
                return Err("no displays reported".into());
            }
            // The first show is when AppKit activates a launched app, which
            // would take the keyboard from what the user is typing in.
            #[cfg(target_os = "macos")]
            let front = platform::other_app_in_front();
            place_overlays(app.handle(), &covered)?;
            #[cfg(target_os = "macos")]
            if let Some(pid) = front {
                platform::give_front_back(pid);
            }

            // The sprite size is the first Instance's idle Animation, blown
            // up. Here because scripts/verify-overlay.sh crops a screenshot
            // to it, and that script runs one Instance.
            let (sprite_width, sprite_height) = loaded
                .first()
                .and_then(|(_, character)| {
                    let scale = character.scale as i32;
                    character.draw("idle", 0, 0, 1.0).map(|drawn| {
                        (
                            drawn.frame_size.0 as i32 * scale,
                            drawn.frame_size.1 as i32 * scale,
                        )
                    })
                })
                .unwrap_or((0, 0));

            fidget::eprintln_and_log!(
                "overlay: {} display(s); sprite {}x{}; {}",
                covered.len(),
                sprite_width,
                sprite_height,
                loaded
                    .iter()
                    .map(|(spec, character)| format!("{} as {}", character.name, spec.name))
                    .collect::<Vec<_>>()
                    .join(", "),
            );

            // Shared because the hotkey and the frame loop each see half of the
            // answer: the key is pressed on the main thread and the desktop is
            // read on the loop's.
            let mut hide_rules = HideRules::default();
            hide_rules.set_away(settings.hidden);
            hide_rules.set_hide_in_fullscreen(settings.hide_in_fullscreen);
            let rules = Arc::new(Mutex::new(hide_rules));

            if let Err(why) = app
                .handle()
                .plugin(tauri_plugin_autostart::Builder::new().build())
            {
                fidget::eprintln_and_log!("launch at login: {why}");
            } else {
                login_item::apply(
                    settings.launch_at_login,
                    login_item::process_is_bundled(),
                    login_item::plugin(app.handle()).as_ref(),
                );
            }

            if let Err(why) = app
                .handle()
                .plugin(tauri_plugin_updater::Builder::new().build())
            {
                fidget::eprintln_and_log!("updater: {why}");
            } else if !cfg!(debug_assertions) {
                // A success downloads and installs a GitHub release over this
                // process; `cargo run` is a debug binary that must not be
                // replaced that way.
                check_for_update(app.handle().clone());
            }

            let secrets: Arc<dyn SecretStore> = Arc::new(KeyringStore::new());
            app.manage(PendingAsks(Mutex::new(Pending::default())));
            app.manage(MinimizedChats::default());
            app.manage(Mutex::new(session_log::Log::new()));
            // Before `attach`, because `open_session` reads the endpoint to
            // decide what to put in `session/new`'s `mcpServers` and the
            // preflight thread can reach that within a tick of this line.
            let (mcp_tx, mcp_rx) = mpsc::channel();
            let mcp_rx = doorbell::relay(mcp_rx); // a resting loop answers at once
            let (caffeinate_tx, caffeinate_rx) = mpsc::channel();
            let caffeinate_rx = doorbell::relay(caffeinate_rx);
            app.manage(CaffeinateToggle(caffeinate_tx));
            app.manage(CaffeinateShown(Mutex::new(None)));
            mcp_resources::publish_excluded(&settings.excluded_applications);
            mcp_http::serve(mcp_tx);
            let forward_to = app.handle().clone();
            // WebViews already exist, so the browser inherited the ignore bit.
            // Turning Ctrl+C back on does not reach that child. The handler
            // has to be in before the Harness leaves this process group.
            #[cfg(windows)]
            drop(spawned_ctrl_c);
            quit_harness_on_interrupt(app.handle().clone());
            let attached = harness::attach(
                harness::Target::from_settings(
                    settings.harness_source().as_deref(),
                    &settings.harness_cwd,
                ),
                Box::new(move |forwarded| match forwarded {
                    harness::Forwarded::Ask { owner, ask } => forward_ask(&forward_to, owner, ask),
                    harness::Forwarded::Form { owner, form } => {
                        forward_form(&forward_to, owner, form)
                    }
                    harness::Forwarded::Settled { request, option } => {
                        settle_ask(&forward_to, Settled { request, option })
                    }
                    harness::Forwarded::InboundWake(wake) => handle_inbound_wake(&forward_to, wake),
                    harness::Forwarded::Restored(restored) => {
                        restore_history(&forward_to, restored)
                    }
                    harness::Forwarded::Thought { instance, line } => {
                        show_thought(&forward_to, &instance, line)
                    }
                    harness::Forwarded::Plan { instance, steps } => {
                        show_plan(&forward_to, &instance, &steps)
                    }
                    harness::Forwarded::Tool { instance, call } => {
                        show_tool(&forward_to, &instance, call)
                    }
                    harness::Forwarded::Heard { instance } => show_heard(&forward_to, &instance),
                    harness::Forwarded::AttachSettled => {
                        if let Some(state) = forward_to.try_state::<SettingsState>() {
                            let _ = state.ops.send(SettingsOp::ReloadChat);
                        }
                    }
                    harness::Forwarded::NotApplied(failures) => {
                        restore_not_applied(&forward_to, &failures)
                    }
                    harness::Forwarded::Notice { instance, text } => {
                        emit_chat_notice(&forward_to, &instance, text)
                    }
                }),
            );
            // The other lane's thoughts, through the same door. Only one lane
            // completes at a time — a Harness attached is the Completer
            // (ADR-0008) — so the strip is never written by both.
            let thought_to = app.handle().clone();
            model::on_thought(Box::new(move |instance, line| {
                show_thought(&thought_to, instance, line)
            }));
            let more_to = app.handle().clone();
            model::on_thought_more(Box::new(move |instance, addition| {
                show_more_thought(&more_to, instance, addition)
            }));
            let director = match settings::director_settings(&settings, secrets.as_ref(), attached)
            {
                Ok(director) => director,
                Err(why) => {
                    eprintln!("director: secret store: {why}");
                    model::resolve(&settings.director_base_url, &settings.director_model, None)
                }
            };
            let mut config = model::config_from(&director, attached);
            config.apply_switch(settings.director_enabled);
            config.proactive_allowed = settings.proactive_wakes;
            let inspect = Arc::new(Mutex::new(config.inspect(&director)));
            app.manage(Arc::clone(&inspect));
            for line in model::env_switch_warnings(&dev_flags::switch_vars()) {
                eprintln!("{line}");
            }
            for line in model::startup_lines(&config) {
                eprintln!("{line}");
            }
            if config.enabled {
                model::spawn_preflight(&director);
            }

            let (mut roster, lives) = spawn_instances(
                &loaded,
                start,
                &config,
                &director,
                character_cache.keys().cloned(),
            );
            if settings.do_not_disturb {
                for (id, _) in roster.list() {
                    if let Some(instance) = roster.get_mut(&id) {
                        instance.set_do_not_disturb(true);
                    }
                }
            }
            if settings.character.is_empty() {
                if let Some((_, character)) = loaded.first() {
                    settings.character = character.name.clone();
                }
            }
            // Persist the roster's names, not the specs spawn loaded: a leftover
            // `{ character: "Timber Wolf", name: "bmo" }` would write itself
            // back after spawn had already adopted the Character's name.
            if !settings.instances.is_empty() {
                settings.instances = roster_specs(&roster);
            }
            if let Err(why) = settings::write_settings_file(&settings, &settings_file) {
                eprintln!("settings: {why}");
            }

            let settings = Arc::new(Mutex::new(settings));
            if install_hide_hotkey(
                app.handle(),
                Arc::clone(&rules),
                Arc::clone(&settings),
                settings_file.clone(),
            ) {
                let spec = settings
                    .lock()
                    .ok()
                    .map(|s| s.hide_hotkey)
                    .unwrap_or(settings::DEFAULT_HIDE_HOTKEY);
                bind_hide_hotkey(app.handle(), &spec);
            }
            let instance_rows = Arc::new(Mutex::new(Vec::new()));
            let (ops_tx, ops_rx) = mpsc::channel();
            let ops_rx = doorbell::relay(ops_rx);
            let (chat_tx, chat_rx) = mpsc::channel();
            let chat_rx = doorbell::relay(chat_rx);
            app.manage(ChatChannel(chat_tx));
            app.manage(SettingsState {
                settings: Arc::clone(&settings),
                path: settings_file.clone(),
                installed,
                personalities: Arc::new(
                    character_cache
                        .iter()
                        .map(|(name, character)| (name.clone(), character.personality.clone()))
                        .collect(),
                ),
                behavior_names: Arc::new(
                    character_cache
                        .iter()
                        .map(|(name, character)| {
                            (name.clone(), character.behaviors.keys().cloned().collect())
                        })
                        .collect(),
                ),
                instances: Arc::clone(&instance_rows),
                inspect: Arc::clone(&inspect),
                ops: ops_tx,
                rules: Arc::clone(&rules),
                secrets: Arc::clone(&secrets),
                reveal: RevealSlot::default(),
                attached,
                settings_built: AtomicU64::new(0),
                settings_loaded: AtomicU64::new(0),
                loading_since: Mutex::new(None),
                rebuild_after_destroy: AtomicBool::new(false),
            });
            app.manage(Arc::clone(&rules));
            app.manage(QuickMessageAside::default());

            // Dev/test hook: open settings immediately if FIDGET_OPEN_SETTINGS=1.
            // For verify/smoke scripts that need the settings window on launch.
            if model::env_switch("FIDGET_OPEN_SETTINGS").unwrap_or(false) {
                present_settings(app.handle().clone());
            }
            let first_run_chat = opens_first_run_chat(first_launch, config.configured);
            if first_run_chat {
                fidget::eprintln_and_log!("chat: first launch with no AI source; opening Chat");
            }
            // Same hook for Chat. Summon is macOS-only in fidget-verify; X11
            // scripts open Chat this way and assert it stays perch-eligible.
            if first_run_chat || model::env_switch("FIDGET_OPEN_CHAT").unwrap_or(false) {
                if let Some(live) = lives.first() {
                    let title = roster
                        .get(&live.id)
                        .map(|instance| instance.name.clone())
                        .unwrap_or_else(|| live.character.name.clone());
                    open_chat(app.handle(), &live.id, title, None);
                }
            }

            let tray = {
                let installed: Vec<String> = character_cache.keys().cloned().collect();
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
                #[cfg(target_os = "macos")]
                platform::seed_tray_position();
                match tray::install(app.handle(), &description, 0) {
                    Ok(icon) => Some(icon),
                    Err(why) => {
                        eprintln!("tray: {why}");
                        None
                    }
                }
            };
            app.manage(TrayHandle(Mutex::new(tray)));

            let director_run = DirectorRun {
                config,
                settings: director,
                inspect,
            };

            // Selections do not come back from the popup: it returns once the
            // menu is on screen, and the click arrives later on this channel.
            // The hook forwards ids to the frame loop, which knows the open menu.
            let (menu_sender, menu_receiver) = mpsc::channel();
            let menu_receiver = doorbell::relay(menu_receiver);
            let hook_sender = menu_sender.clone();
            let quit_generation = Arc::new(AtomicU64::new(0));
            let live_quit = Arc::clone(&quit_generation);
            app.handle().on_menu_event(move |_app, event| {
                let id = event.id().0.clone();
                eprintln!("menu: event {id}");
                // Native Quit ids are per tray draw. Off Windows, a dismiss
                // rebuilds the tray and muda can click the item it just
                // dropped; that id is the previous draw's, so it must not call
                // quit_now. muda on Windows matches a click against the menu
                // attached now, so a dropped tray row never lands here.
                if menu::is_live_quit(&id, live_quit.load(Ordering::SeqCst)) {
                    quit_now();
                }
                let _ = hook_sender.send(MenuSignal::Chose(id));
            });

            run_frame_loop(
                app.handle().clone(),
                roster,
                lives,
                source,
                displays,
                rules,
                covered,
                director_run,
                MenuChannel {
                    sender: menu_sender,
                    receiver: menu_receiver,
                    quit_generation,
                },
                FrameExtras {
                    settings,
                    settings_path: settings_file,
                    characters: character_cache,
                    instances: instance_rows,
                    ops: ops_rx,
                    chat: chat_rx,
                    mcp: mcp_rx,
                    caffeinate: caffeinate_rx,
                },
            );
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Fidget failed to start")
        // Every exit path ends here — window close, `ExitRequested`, the tray
        // Quit's `quit_now` aside — so the Harness child is never orphaned.
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                caffeinate::on_quit();
                harness::shutdown();
            }
        });
}

#[cfg(test)]
mod tests;
