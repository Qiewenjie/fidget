//! The Chat surface: building and opening its window, the chat opening, asks
//! and forms, and the commands its page calls.

use super::chat_surface::{
    Settled, CHAT_ELICITATION_EVENT, CHAT_EVENT, CHAT_HEARD_EVENT, CHAT_OPENING_EVENT,
    CHAT_PERMISSION_EVENT, CHAT_PERMISSION_SETTLED_EVENT, CHAT_PLAN_EVENT, CHAT_RESTORED_EVENT,
    CHAT_THOUGHT_EVENT, CHAT_TOOL_EVENT,
};
use super::harness::Owner;
use super::menu_action::do_not_disturb;
use super::overlay_window::page_loaded_line;
use super::settings::{ChatAppearance, InstanceRow};
use super::settings_window::settings_session;
use super::{
    chat_label, dev_flags, draws_in, glass, harness, i18n, instance_title, millis, model,
    overlay_label, platform, session_log, settings, Pending, SettingsState,
};
use fidget_core::character::{Character, Primitive};
use fidget_core::director::{app_instructions, happened_cell, Happened};
use fidget_core::engine::{AnimationSource, Point, State};
use fidget_core::overlay::display_index_for;
use fidget_core::roster;
use fidget_core::roster::{InstanceId, Roster};
use fidget_core::window_source::Rect;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{Emitter, LogicalPosition, Manager, WebviewUrl, WebviewWindowBuilder};

/// Deliver `chat-opening` to Chat and to each open overlay, in index order.
/// `emit_to` a Chat label does not reach the overlay, and Chat may not be
/// open when the harness settles. The first missing overlay ends the scan.
fn fan_out_chat_opening(
    chat: &str,
    mut present: impl FnMut(&str) -> bool,
    mut emit: impl FnMut(&str, &'static str),
) {
    emit(chat, CHAT_OPENING_EVENT);
    let mut index = 0;
    loop {
        let overlay = overlay_label(index);
        if !present(&overlay) {
            break;
        }
        emit(&overlay, CHAT_OPENING_EVENT);
        index += 1;
    }
}

/// Hold always so `chat_ready` can replay when a window existed but was not listening.
/// Return the text to emit now when a Chat window is already open.
fn route_attach_notice(
    pending: &mut Pending,
    instance: &str,
    text: String,
    window_open: bool,
) -> Option<String> {
    pending.hold_notice(instance, text.clone());
    window_open.then_some(text)
}

/// A Chat system note, held until that window is listening.
pub(super) fn emit_chat_notice(app: &tauri::AppHandle, instance: &str, text: String) {
    let label = chat_label(instance);
    let window_open = app.get_webview_window(&label).is_some();
    let emit =
        if let Some(state) = app.try_state::<PendingAsks>() {
            state.0.lock().ok().and_then(|mut pending| {
                route_attach_notice(&mut pending, instance, text, window_open)
            })
        } else {
            window_open.then_some(text)
        };
    if let Some(text) = emit {
        let _ = app.emit_to(
            &label,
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
                notice: Some(text),
                superseded_by: None,
                streaming: false,
            },
        );
    }
}

pub(super) struct PendingAsks(pub(super) Mutex<Pending>);

/// Chats the user minimized, by label, so each minimize and restore logs once
/// (`chat-level.macos.sh` counts them) and a focus change can settle the window level.
#[derive(Default)]
pub(super) struct MinimizedChats(Mutex<HashSet<String>>);

impl MinimizedChats {
    /// `Some(true)` / `Some(false)` is focus gained / lost. No event says
    /// minimized, so focus and resize re-read it (see `set` on macOS).
    fn note(
        &self,
        label: &str,
        event: &tauri::WindowEvent,
        minimized: impl FnOnce() -> bool,
    ) -> Option<bool> {
        let (floats, minimized) = match event {
            tauri::WindowEvent::Focused(focused) => (Some(*focused), minimized()),
            tauri::WindowEvent::Resized(_) => (None, minimized()),
            tauri::WindowEvent::Destroyed => {
                if dev_flags::TRACE_BUBBLE.is_on() {
                    eprintln!("chat: {label} is closed");
                }
                (None, false)
            }
            _ => return None,
        };
        self.set(label, minimized);
        floats
    }

    /// macOS sends no focus or resize for an unfocused minimize, so the
    /// `observe_minimize` callback calls this.
    fn set(&self, label: &str, minimized: bool) {
        if let Ok(mut hidden) = self.0.lock() {
            if minimized && hidden.insert(label.to_string()) {
                eprintln!("chat: {label} is minimized");
            } else if !minimized && hidden.remove(label) {
                eprintln!("chat: {label} is not minimized");
            }
        }
    }
}

/// Build one Instance's hidden Chat. No overlay flags: click-through would
/// swallow the caret click; always-on-top would follow the user out of the app.
/// Stays under the overlay as a Perch; typing reaches it via key focus.
fn build_chat(
    app: &tauri::AppHandle,
    label: &str,
    title: &str,
) -> Result<tauri::WebviewWindow, tauri::Error> {
    let _spawned_ctrl_c = platform::SpawnedCtrlC::hold();
    let started = Instant::now();
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App("chat.html".into()))
        .title(title)
        .inner_size(CHAT_SIZE.0, CHAT_SIZE.1)
        .min_inner_size(320.0, 320.0)
        // See-through only where it draws right: some X11 setups lose an
        // unrepainted see-through page to black or to the desktop.
        .transparent(platform::see_through_draws())
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        // The page loads off the main thread, so `built in` leaves it out.
        .on_page_load(move |webview, payload| {
            if !dev_flags::TRACE_BUBBLE.is_on() {
                return;
            }
            let finished = payload.event() == tauri::webview::PageLoadEvent::Finished;
            if let Some(line) =
                page_loaded_line("chat", webview.label(), finished, payload.url().as_str())
            {
                eprintln!(
                    "{line} {:.1}ms after the build began",
                    millis(started.elapsed())
                );
            }
        });
    let window = builder.build()?;
    platform::hide_from_taskbar(&window);
    let created = started.elapsed();
    glass::wear(&window, &chat_ui_now(app.try_state().as_deref()));
    let (handle, label) = (app.clone(), label.to_string());
    let observer = platform::observe_minimize(&window, {
        let (handle, label) = (handle.clone(), label.clone());
        move |minimized| {
            if let Some(chats) = handle.try_state::<MinimizedChats>() {
                chats.set(&label, minimized);
            }
        }
    })
    .inspect_err(|why| eprintln!("chat: {label} minimize: {why}"))
    .ok();
    let observer = std::cell::Cell::new(observer);
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            // Keep the native webview warm; rebuilding it holds the main thread.
            if let Some(window) = handle.get_webview_window(&label) {
                match window.hide() {
                    Ok(()) => {
                        api.prevent_close();
                        if dev_flags::TRACE_BUBBLE.is_on() {
                            eprintln!("chat: {label} is closed");
                        }
                    }
                    Err(why) => eprintln!("chat: {label} could not be hidden: {why}"),
                }
            }
        }
        if matches!(event, tauri::WindowEvent::Destroyed) {
            observer.take();
        }
        let Some(chats) = handle.try_state::<MinimizedChats>() else {
            return;
        };
        let window = handle.get_webview_window(&label);
        let minimized = || {
            window
                .as_ref()
                .is_some_and(|window| window.is_minimized().unwrap_or(false))
        };
        let (Some(focused), Some(window)) = (chats.note(&label, event, minimized), &window) else {
            return;
        };
        let level = if focused {
            platform::activate_for_typing(window)
        } else {
            platform::lower_to_normal_level(window)
        };
        if let Err(why) = level {
            eprintln!("chat: {label} level: {why}");
        }
    });
    if dev_flags::TRACE_BUBBLE.is_on() {
        let built = started.elapsed();
        eprintln!(
            "chat: {} built in {:.1}ms (webview {:.1}ms, setup {:.1}ms)",
            window.label(),
            millis(built),
            millis(created),
            millis(built - created),
        );
    }
    Ok(window)
}

/// A new Chat window's inner size, in points.
const CHAT_SIZE: (f64, f64) = (420.0, 560.0);

/// Where a Chat opens for the sprite whose feet are at `feet`: beside it, on
/// the display it stands on, and inside that display. `None` leaves the
/// placement to the windowing layer, which centres on the main display.
fn chat_origin(feet: Point, displays: &[Rect], size: (f64, f64)) -> Option<(f64, f64)> {
    // Clears the half-width of a scale-2 sprite, so Chat does not cover it.
    const GAP: f64 = 96.0;
    let display = displays[display_index_for((feet.x, feet.y), displays)?];
    let right_edge = display.x + display.width;
    let x = if feet.x + GAP + size.0 <= right_edge {
        feet.x + GAP
    } else {
        feet.x - GAP - size.0
    };
    Some((
        x.clamp(display.x, (right_edge - size.0).max(display.x)),
        (feet.y - size.1).clamp(
            display.y,
            (display.y + display.height - size.1).max(display.y),
        ),
    ))
}

/// The saved Chat UI design; Minimal when Settings cannot be read.
pub(super) fn chat_ui_now(state: Option<&SettingsState>) -> String {
    state
        .and_then(|state| state.settings.lock().ok().map(|s| s.chat_ui.clone()))
        .unwrap_or_else(|| "minimal".to_string())
}

/// Show this Instance's Chat beside `feet`, building it on first use. The
/// lookup posts to the main thread: Ok from `run_on_main_thread` means queued,
/// so two Summons would each build.
pub(super) fn open_chat(
    app: &tauri::AppHandle,
    id: &InstanceId,
    title: String,
    feet: Option<Point>,
) {
    let label = chat_label(id);
    let at = feet
        .and_then(|feet| chat_origin(feet, &platform::read_displays(app).usable_frames, CHAT_SIZE));
    let handle = app.clone();
    if let Err(why) = app.run_on_main_thread(move || {
        let window = match handle.get_webview_window(&label) {
            Some(window) => {
                // The title is the Instance name, which a Character switch can
                // change without this window being rebuilt.
                if let Err(why) = window.set_title(&title) {
                    eprintln!("chat: {label} could not be retitled: {why}");
                }
                window
            }
            None => match build_chat(&handle, &label, &title) {
                Ok(window) => window,
                Err(why) => {
                    eprintln!("chat: {label}: {why}");
                    return;
                }
            },
        };
        if !window.is_visible().unwrap_or(false) {
            if let Some((x, y)) = at {
                if let Err(why) = window.set_position(LogicalPosition::new(x, y)) {
                    eprintln!("chat: {label} could not be placed: {why}");
                }
            }
        }
        let _ = window.unminimize();
        if let Err(why) = window.show() {
            eprintln!("chat: {label} could not be shown: {why}");
            return;
        }
        // Keep Chat under the overlay so it stays a Perch while typing.
        if let Err(why) = platform::activate_for_typing(&window) {
            eprintln!("chat: {label} could not be raised: {why}");
        }
        if dev_flags::TRACE_BUBBLE.is_on() {
            eprintln!("chat: {label} is open");
        }
    }) {
        eprintln!("chat: could not reach the main thread: {why}");
    }
}

/// Destroy a dismissed Instance's Chat, bypassing the user-close handler that
/// keeps it for the next Summon. Nothing else ends a `chat-*`: they sit outside
/// the `overlay-` namespace `place_overlays` sweeps. Main thread only.
pub(super) fn close_chat(app: &tauri::AppHandle, id: &InstanceId) {
    let label = chat_label(id);
    let handle = app.clone();
    if let Err(why) = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(&label) {
            if let Err(why) = window.destroy() {
                eprintln!("chat: {label} could not be destroyed: {why}");
            }
        }
    }) {
        eprintln!("chat: could not reach the main thread: {why}");
    }
}

/// Draw one forwarded permission request on the Chats its owner names
/// (`draws_in`). fidget never answers it (ADR-0018). Only a Chat surface draws
/// the options. A bubble can only point at a window that is not open.
pub(super) fn forward_ask(app: &tauri::AppHandle, owner: Owner, ask: harness::PermissionAsk) {
    let Some(state) = app.try_state::<PendingAsks>() else {
        return;
    };
    let Ok(mut pending) = state.0.lock() else {
        return;
    };
    let mut on_screen = false;
    let mut shut = None;
    for (label, window) in app.webview_windows() {
        if !draws_in(&owner, &label) {
            continue;
        }
        let _ = app.emit_to(&label, CHAT_PERMISSION_EVENT, &ask);
        if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true) {
            on_screen = true;
        } else {
            shut = Some(label);
        }
    }
    let dnd = !on_screen && do_not_disturb(app);
    if pending.hold_ask(&owner, &ask, !on_screen, dnd) {
        show_chat_for_ask(app, owner, shut);
    }
    let next = if on_screen {
        "answer it in the Chat window"
    } else {
        "no Chat surface is on screen"
    };
    eprintln!(
        "harness: permission asked for `{}`; {next}",
        ask.title.as_deref().unwrap_or("—")
    );
}

/// A form, delivered as `forward_ask` delivers an ask.
pub(super) fn forward_form(app: &tauri::AppHandle, owner: Owner, form: harness::ElicitationForm) {
    let Some(state) = app.try_state::<PendingAsks>() else {
        return;
    };
    let Ok(mut pending) = state.0.lock() else {
        return;
    };

    let mut on_screen = false;
    let mut shut = None;
    for (label, window) in app.webview_windows() {
        if !draws_in(&owner, &label) {
            continue;
        }
        let _ = app.emit_to(&label, CHAT_ELICITATION_EVENT, &form);
        if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true) {
            on_screen = true;
        } else {
            shut = Some(label);
        }
    }
    let dnd = !on_screen && do_not_disturb(app);
    if pending.hold_form(&owner, &form, !on_screen, dnd) {
        show_chat_for_ask(app, owner, shut);
    }
    let next = if on_screen {
        "answer it in the Chat window"
    } else if form.waits {
        "it waits for the next Chat to open"
    } else {
        "no Chat surface is on screen"
    };
    eprintln!("harness: elicitation `{}`; {next}", form.message);
}

/// Show the thought so far in the thinking Instance's Chat surface, from
/// either Completer lane. The session log holds it until that
/// Instance's wake files it (ADR-0034).
pub(super) fn show_thought(app: &tauri::AppHandle, instance: &str, line: String) {
    session_log::think(app, instance, &line, SystemTime::now(), || {
        let _ = app.emit_to(chat_label(instance), CHAT_THOUGHT_EVENT, &line);
    });
}

/// Peeled planning joins thought already streamed, then redraws the whole.
pub(super) fn show_more_thought(app: &tauri::AppHandle, instance: &str, addition: String) {
    let whole = session_log::think_more(app, instance, &addition, SystemTime::now());
    if whole.is_empty() {
        return;
    }
    let _ = app.emit_to(chat_label(instance), CHAT_THOUGHT_EVENT, &whole);
}

pub(super) fn handle_inbound_wake(app: &tauri::AppHandle, wake: harness::InboundWake) {
    if let Some(state) = app.try_state::<ChatChannel>() {
        let _ = state.0.send(ChatMsg::InboundWake(wake));
    }
}

/// The Behaviors the Character of `instance` declares, as Settings lists
/// them. Empty for an Instance no row lists and a Character that declares none.
fn declared_behaviors(
    rows: &[InstanceRow],
    names: &BTreeMap<String, Vec<String>>,
    instance: &str,
) -> Vec<String> {
    rows.iter()
        .find(|row| row.id == instance)
        .and_then(|row| names.get(&row.character))
        .cloned()
        .unwrap_or_default()
}

/// A loaded session's history, into its Instance's log and open window. Not
/// the frame loop, so Pace is untouched, and never `CHAT_PLAN_EVENT`, since a
/// replayed plan is history. chat.js `restored()` replaces, so a repeat draws once.
pub(super) fn restore_history(app: &tauri::AppHandle, restored: harness::Restored) {
    let Some(state) = app.try_state::<PendingAsks>() else {
        return;
    };
    let Ok(_replaying) = state.0.lock() else {
        return;
    };
    let behaviors = app
        .try_state::<SettingsState>()
        .map(|state| {
            let rows = state.instances.lock().map(|rows| rows.clone());
            declared_behaviors(
                &rows.unwrap_or_default(),
                &state.behavior_names,
                &restored.instance,
            )
        })
        .unwrap_or_default();
    let history = session_log::drawn(restored.history, &behaviors);
    let _ = app.emit_to(
        chat_label(&restored.instance),
        CHAT_RESTORED_EVENT,
        &history,
    );
    session_log::restore(app, &restored.instance, history);
}

/// Show the agent's plan in the Chat surface of the Instance whose session
/// planned, as a thought is shown.
pub(super) fn show_plan(app: &tauri::AppHandle, instance: &str, steps: &[harness::PlanStep]) {
    session_log::plan(app, instance, steps, || {
        let _ = app.emit_to(chat_label(instance), CHAT_PLAN_EVENT, steps);
    });
}

pub(super) fn show_tool(app: &tauri::AppHandle, instance: &str, call: harness::LiveCall) {
    let label = chat_label(instance);
    session_log::tool(app, instance, call.clone(), || {
        let _ = app.emit_to(label, CHAT_TOOL_EVENT, &call);
    });
}

pub(super) fn show_heard(app: &tauri::AppHandle, instance: &str) {
    let _ = app.emit_to(chat_label(instance), CHAT_HEARD_EVENT, &());
}

/// Retire one request in every open Chat surface, under the same lock a replay
/// reads.
pub(super) fn settle_ask(app: &tauri::AppHandle, settled: Settled) {
    let Some(state) = app.try_state::<PendingAsks>() else {
        return;
    };
    let Ok(mut pending) = state.0.lock() else {
        return;
    };
    pending.settle(&settled.request);
    for label in app.webview_windows().into_keys() {
        if label.starts_with("chat-") {
            let _ = app.emit_to(label, CHAT_PERMISSION_SETTLED_EVENT, &settled);
        }
    }
}

/// Put a Chat surface in front of the user for a request with nowhere to be
/// drawn: the owing Instance's, else a shut one that would draw it, else the
/// roster's first.
fn show_chat_for_ask(app: &tauri::AppHandle, owner: Owner, shut: Option<String>) {
    let rows = app
        .try_state::<SettingsState>()
        .and_then(|state| state.instances.lock().ok().map(|rows| rows.clone()))
        .unwrap_or_default();
    let id = match owner {
        Owner::Instance(instance) => Some(instance),
        Owner::EveryChat => shut
            .as_deref()
            .and_then(|label| label.strip_prefix("chat-"))
            .map(str::to_string)
            .or_else(|| rows.first().map(|row| row.id.clone())),
    };
    let Some(id) = id else {
        eprintln!("harness: no Instance to ask on; the request will time out");
        return;
    };
    let title = instance_title(&rows, &id);
    open_chat(app, &id, title, None);
}

/// What a Chat surface needs to draw itself before anything is typed.
#[derive(Clone, Serialize)]
pub(super) struct ChatOpening {
    name: String,
    pub(super) character: String,
    /// Whether a Completer exists at all — a key, or a local host.
    configured: bool,
    /// Whether the switch is on as well. Configured and switched off is a
    /// different sentence from never configured, and the surface says which.
    enabled: bool,
    /// Which mind answers here, or would: the Harness that was named,
    /// whether the child is up, and the session that proves it. `None` when
    /// none was named, and the HTTP rows below are the answer instead.
    harness: Option<ChatHarness>,
    /// The HTTP Completer in force: model and host, never a credential.
    model: String,
    host: String,
    /// Which Chat UI design the user picked: "minimal", "terminal", or "glass".
    chat_ui: String,
    chat_appearance: ChatAppearance,
    /// `std::env::consts::OS`. Glass tints harder on "linux" and "windows",
    /// where the webview cannot blur the desktop behind Chat.
    platform: &'static str,
    /// A Harness is attached but not signed in. Names the login command for
    /// the user's own terminal.
    login: Option<String>,
    /// Agent methods the landing can run in-app. Omitted when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) sign_in: Vec<harness::SignIn>,
    /// Which Harness is attached, when one is. Used to name it in the fourth
    /// empty state (needs authentication).
    harness_name: Option<String>,
    /// App-level instructions as sent: voice rules, Behavior roster, reply
    /// contract. Empty under Blank AI. The Prompt tab draws this frozen so an
    /// emptied control run is a visible Empty, not a missing block.
    instructions: String,
    /// The Character's frozen Personality Prompt, for the Prompt tab
    /// (ADR-0012). Empty when the package shipped none, and empty under
    /// Blank AI: the flag empties the layer rather than hiding the tab.
    personality: String,
    /// This Instance's own layer, as it stands. Empty by default. Still sent
    /// under Blank AI, so a control run can iterate a prompt.
    instance_prompt: String,
    /// What the tab may not exceed, so the box can say so before the save
    /// surface has to.
    prompt_limit: usize,
}

/// The Harness half of an opening. Facts and not a sentence: the wording is
/// the window's, and `chat-status.js` is where it has a test.
#[derive(Clone, Serialize)]
struct ChatHarness {
    name: String,
    /// Attached but not signed in. Names the login command for the user's
    /// own terminal.
    login: Option<String>,
    /// Whether the child is up. Set and dead must not read as attached.
    alive: bool,
    session: Option<String>,
    /// The binary `PATH` has not got, when that is why nothing is running.
    /// Settings already names it; Chat must not say `not running` instead.
    missing: Option<String>,
    /// The page that installs `missing`, from the table Settings names it from.
    install: Option<String>,
    /// Whether ACP handshake/spawn is in progress. Gates chat until ready or failed.
    initializing: bool,
    /// Why a launcher that was there gave no wire: its command, the reason,
    /// and what it printed, which the landing draws apart.
    failed: Option<harness::LaunchFailure>,
    /// Why preflight refused the launcher. Drawn as `failed` is.
    unhealthy: Option<harness::LaunchFailure>,
}

fn chat_harness(inspect: &model::DirectorInspect) -> Option<ChatHarness> {
    inspect.harness.as_ref().map(|attached| ChatHarness {
        name: attached.name.clone(),
        login: attached.login.clone(),
        alive: attached.alive,
        session: attached.session_id.clone(),
        missing: attached.missing.clone(),
        install: attached
            .missing
            .as_deref()
            .and_then(harness::install_page)
            .map(|(_, url)| url.to_string()),
        initializing: attached.initializing,
        failed: attached.failed.clone(),
        unhealthy: attached.unhealthy.clone(),
    })
}

#[cfg(test)]
fn chat_opening_from(
    instance: &roster::Instance,
    inspect: &model::DirectorInspect,
    personality: &str,
) -> ChatOpening {
    chat_opening_layers(
        instance,
        inspect,
        personality,
        std::iter::empty::<&str>(),
        "minimal",
        ChatAppearance::System,
    )
}

pub(super) fn chat_opening_layers(
    instance: &roster::Instance,
    inspect: &model::DirectorInspect,
    personality: &str,
    behaviors: impl IntoIterator<Item = impl AsRef<str>>,
    chat_ui: &str,
    chat_appearance: ChatAppearance,
) -> ChatOpening {
    let blank = model::blank();
    ChatOpening {
        name: instance.name.clone(),
        character: instance.character_name().to_string(),
        configured: inspect.configured,
        enabled: inspect.enabled,
        harness: chat_harness(inspect),
        model: inspect.model.clone(),
        host: inspect.host.clone(),
        chat_ui: chat_ui.to_string(),
        chat_appearance,
        platform: std::env::consts::OS,
        login: inspect
            .harness
            .as_ref()
            .and_then(|attached| attached.login.clone()),
        sign_in: harness::sign_in_actions(),
        harness_name: inspect
            .harness
            .as_ref()
            .map(|attached| attached.name.clone()),
        instructions: app_instructions(
            behaviors,
            blank,
            inspect.harness.is_some(),
            i18n::reply_language(),
        ),
        personality: if blank {
            String::new()
        } else {
            personality.to_string()
        },
        instance_prompt: instance.prompt().to_string(),
        prompt_limit: roster::INSTANCE_PROMPT_LIMIT,
    }
}

/// Personality Prompt of the Character `instance` is running. Read off the
/// loaded packages rather than held on the Instance: it is the author's
/// layer and the Prompt tab shows it frozen (ADR-0012).
pub(super) fn personality_of(
    characters: &BTreeMap<String, Arc<Character>>,
    instance: &roster::Instance,
) -> String {
    characters
        .get(instance.character_name())
        .map(|character| character.personality.clone())
        .unwrap_or_default()
}

pub(super) fn behavior_names_of(
    characters: &BTreeMap<String, Arc<Character>>,
    instance: &roster::Instance,
) -> Vec<String> {
    characters
        .get(instance.character_name())
        .map(|character| character.behaviors.keys().cloned().collect())
        .unwrap_or_default()
}

/// Who this Chat surface belongs to, and whether anything can answer. A
/// command rather than an event: Tauri buffers nothing for a listener that
/// is not there yet. Same `DirectorInspect` the Settings window renders.
#[tauri::command]
pub fn chat_opening(instance: String, state: tauri::State<'_, SettingsState>) -> ChatOpening {
    let (name, character, instance_prompt) = state
        .instances
        .lock()
        .ok()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.id == instance)
                .map(|row| (row.name.clone(), row.character.clone(), row.prompt.clone()))
        })
        .unwrap_or_default();
    // Re-read on every opening: a login the user ran mid-session moves the
    // Harness out of the not-authenticated state, and nothing else pushes it.
    // A copy, not the guard: the frame loop locks settings then inspect, so
    // holding inspect into the settings reads below deadlocks.
    let inspect = state.inspect.lock().ok().map(|mut guard| {
        guard.harness = harness::attached().map(|session| session.inspect());
        guard.clone()
    });
    let blank = model::blank();
    ChatOpening {
        instructions: app_instructions(
            state
                .instances
                .lock()
                .map(|rows| declared_behaviors(&rows, &state.behavior_names, &instance))
                .unwrap_or_default(),
            blank,
            inspect.as_ref().is_some_and(|read| read.harness.is_some()),
            i18n::reply_language(),
        ),
        personality: if blank {
            String::new()
        } else {
            state
                .personalities
                .get(&character)
                .cloned()
                .unwrap_or_default()
        },
        name,
        character,
        configured: inspect.as_ref().is_some_and(|read| read.configured),
        enabled: inspect.as_ref().is_some_and(|read| read.enabled),
        harness: inspect.as_ref().and_then(chat_harness),
        model: inspect
            .as_ref()
            .map(|read| read.model.clone())
            .unwrap_or_default(),
        host: inspect
            .as_ref()
            .map(|read| read.host.clone())
            .unwrap_or_default(),
        login: inspect
            .as_ref()
            .and_then(|read| read.harness.as_ref())
            .and_then(|attached| attached.login.clone()),
        sign_in: harness::sign_in_actions(),
        harness_name: inspect
            .as_ref()
            .and_then(|read| read.harness.as_ref())
            .map(|attached| attached.name.clone()),
        chat_ui: chat_ui_now(Some(&state)),
        chat_appearance: state
            .settings
            .lock()
            .ok()
            .map(|settings| settings.chat_appearance)
            .unwrap_or_default(),
        platform: std::env::consts::OS,
        instance_prompt,
        prompt_limit: roster::INSTANCE_PROMPT_LIMIT,
    }
}

/// A new Instance Prompt from its Chat surface. Refused rather than cut, so
/// the words still in the box are the words that were not saved. Persist and
/// reopen happen on the frame-loop thread (ADR-0012).
#[tauri::command]
pub fn chat_prompt(
    instance: String,
    text: String,
    chat: tauri::State<'_, ChatChannel>,
) -> Result<(), String> {
    let prompt = roster::instance_prompt(&text)?;
    chat.0
        .send(ChatMsg::Wrote(ChatLine {
            instance,
            text: prompt,
            echo: false,
        }))
        .map_err(|_| "Fidget 没有在监听。".to_string())
}

/// The user's pick on a forwarded permission request. The only path by which
/// a `session/request_permission` is ever answered.
#[tauri::command]
pub fn permission_answer(request: String, option: String) {
    if let Some(session) = harness::attached() {
        session.answer_permission(&request, &option);
    }
}

/// The user's pick on a forwarded elicitation form. `value` is the chosen
/// option; omitted is Decline, which is a valid answer.
#[tauri::command]
pub fn elicitation_answer(request: String, value: Option<String>) {
    if let Some(session) = harness::attached() {
        let answer = match value {
            Some(value) if !value.is_empty() => harness::ElicitationAnswer::Accept(value),
            _ => harness::ElicitationAnswer::Decline,
        };
        session.answer_elicitation(&request, answer);
    }
}

/// Open a clicked reply link in the user's browser. The webview has no
/// opener; an `<a href>` would navigate the chat window itself. Scheme
/// gating is `platform::open_url`'s, at the last edge; the URL is untrusted.
#[tauri::command]
pub fn open_link(url: String) -> Result<(), String> {
    platform::open_url(&url)
}

/// Connect a named Harness from Chat. Through `SettingsSession::apply`, so
/// the attachment moves now and `ReloadChat` carries state back. The answer
/// is a line to read, not a process to spawn; `harness::login_hint` owns why.
#[tauri::command]
pub async fn select_harness(
    harness: String,
    instance: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, SettingsState>,
) -> Result<String, String> {
    // Same as `settings_event`: the save and the keychain read must not run
    // on the main thread. The state handle is cloned into the worker.
    let settings = std::sync::Arc::clone(&state.settings);
    let session = settings_session(&app, &state);
    let key = session_key(&instance, &state);
    tauri::async_runtime::spawn_blocking(move || {
        select_harness_blocking(harness, key, session, settings)
    })
    .await
    .map_err(|why| format!("settings: {why}"))?
}

/// The session slot a wake from this Instance loads, or `None` for a row
/// Settings no longer has. A pick with no row still switches the Harness.
fn session_key(instance: &str, state: &SettingsState) -> Option<harness::SessionKey> {
    let rows = state.instances.lock().ok()?;
    let row = rows.iter().find(|row| row.id == instance)?;
    Some(harness::SessionKey {
        instance: instance.to_string(),
        character: row.character.clone(),
        blank: model::blank(),
    })
}

fn select_harness_blocking(
    harness: String,
    key: Option<harness::SessionKey>,
    session: settings::SettingsSession,
    settings: std::sync::Arc<std::sync::Mutex<settings::Settings>>,
) -> Result<String, String> {
    // The picker's own list, not a second copy of it: a name added to one and
    // not the other is a row the user can pick and this command then refuses.
    if !settings::form::HARNESS_PRESETS.contains(&harness.as_str()) {
        return Err(format!("未知的 Harness 预设：{harness}"));
    }
    let mut patch = settings::SettingsPatch::default();
    patch.set_text(settings::TextField::Harness, &harness);
    session.apply(patch)?;
    // Apply only retargets a changed row. The same Harness picked again after
    // its launch failed, or while it waits on a login, is the user asking
    // for another try.
    let spawning = settings
        .lock()
        .is_ok_and(|settings| model::director_in_force(settings.director_enabled));
    if let Some(attached) = harness::attached().filter(|_| spawning) {
        attached.repick(key)?;
    }
    Ok(harness::login_hint(&harness))
}

/// In-app sign-in for one advertised agent method, keyed by the wake's Instance
/// id, since a display name opens a slot nothing loads. Off the main thread, as
/// a device flow holds `authenticate` for minutes.
#[tauri::command]
pub async fn sign_in(
    instance: String,
    method_id: String,
    state: tauri::State<'_, SettingsState>,
) -> Result<(), String> {
    // A missing row must not open a session under an empty Character. Wakes
    // key the slot on both, and an empty Character would not be the one they load.
    let Some(key) = session_key(&instance, &state) else {
        return Err("未知实例".to_string());
    };
    let Some(session) = harness::attached() else {
        return Err(harness::LOST.to_string());
    };
    tauri::async_runtime::spawn_blocking(move || {
        session.sign_in(&method_id, &key.instance, &key.character, key.blank)
    })
    .await
    .map_err(|why| format!("登录已停止：{why}"))?
}

/// Push a full opening to an already-open Chat surface, without creating
/// one. After a switch the Character line still has to move; configured and
/// login too, because the window asked once at start.
pub(super) fn push_chat_opening(
    app: &tauri::AppHandle,
    roster: &Roster,
    id: &InstanceId,
    inspect: &model::DirectorInspect,
    characters: &BTreeMap<String, Arc<Character>>,
    chat_ui: &str,
    chat_appearance: ChatAppearance,
) {
    let Some(instance) = roster.get(id) else {
        return;
    };
    let opening = chat_opening_layers(
        instance,
        inspect,
        &personality_of(characters, instance),
        behavior_names_of(characters, instance),
        chat_ui,
        chat_appearance,
    );
    let label = chat_label(id);
    let title = opening.name.clone();
    let handle = app.clone();
    fan_out_chat_opening(
        &label,
        |overlay| app.get_webview_window(overlay).is_some(),
        |target, event| {
            let _ = app.emit_to(target, event, &opening);
        },
    );
    if let Err(why) = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(&label) {
            if let Err(why) = window.set_title(&title) {
                eprintln!("chat: {label} could not be retitled: {why}");
            }
        }
    }) {
        eprintln!("chat: could not reach the main thread: {why}");
    }
}

pub(super) fn push_chat_openings(
    app: &tauri::AppHandle,
    roster: &Roster,
    inspect: &model::DirectorInspect,
    characters: &BTreeMap<String, Arc<Character>>,
    chat_ui: &str,
    chat_appearance: ChatAppearance,
) {
    let ids: Vec<_> = roster.list().into_iter().map(|(id, _)| id).collect();
    for id in ids {
        push_chat_opening(
            app,
            roster,
            &id,
            inspect,
            characters,
            chat_ui,
            chat_appearance,
        );
    }
}

pub(super) struct ChatLine {
    pub(super) instance: InstanceId,
    pub(super) text: String,
    /// Typed on the overlay. The open Chat surface did not draw this row.
    pub(super) echo: bool,
}

/// What one Chat surface has to say to the frame loop.
pub(super) enum ChatMsg {
    Said(ChatLine),
    /// A new Instance Prompt, already inside the bound. Saving it reopens that
    /// Instance's Director session, which is the frame loop's to do: it holds
    /// the roster and the Director slots (ADR-0012).
    Wrote(ChatLine),
    /// The surface is listening and has drawn nothing yet: the bar is pushed on
    /// change, so a window opened between two would sit at dashes. Sent after
    /// the listener is registered, or it is an answer nobody hears.
    Listening(InstanceId),
    InboundWake(harness::InboundWake),
}

/// The sender every Chat surface posts on. Not another `SettingsOp`: every
/// op drained from that one rewrites settings.json. A struct rather than a
/// bare `Sender`, because managed state is keyed by type.
pub(super) struct ChatChannel(pub(super) mpsc::Sender<ChatMsg>);

/// What the Shell tells one Chat surface when a turn of its own is over.
#[derive(Clone, Serialize)]
pub(super) struct ChatReply {
    /// What the Instance said; `None` when the turn produced no line. Sent
    /// anyway, so no caret waits forever on a line that is not coming.
    pub(super) said: Option<String>,
    /// The line was refused because one typed before it has not been asked
    /// yet. `said` is `None`; see the drain in `frame_loop`.
    pub(super) busy: bool,
    /// What the Director was reacting to. `None` on a typed-line answer
    /// (that sits under the user's turn). A label rather than a flag: a
    /// double-click is a prompt, the user just did not type.
    pub(super) reacting_to: Option<String>,
    /// A replayed line the user typed, or a quick message typed on the overlay.
    /// The Chat surface's own send draws its row itself, so a true here on
    /// that path would duplicate it.
    #[serde(default)]
    pub(super) you: bool,
    /// A replayed Thinking row, with the thought in `said` (ADR-0034). Live
    /// thinking arrives on `CHAT_THOUGHT_EVENT` instead.
    pub(super) thought: bool,
    /// Milliseconds since the epoch when the line was said. `None` on a live
    /// emit so the surface stamps wall-clock now; replay fills this from
    /// `Turn.at` so a line said before Chat opened keeps that moment.
    pub(super) at: Option<u64>,
    /// What the Harness answered with when it answered with an error. `said`
    /// is `None` because static weights took the turn, but "no answer" is
    /// wrong when one named a version this CLI will not serve.
    pub(super) error: Option<String>,
    /// The Harness's own words when it failed the turn. Chat draws them as a
    /// Harness error rather than a note, because they are the diagnosis.
    pub(super) failure: Option<String>,
    /// Sticky attach note. Not a turn outcome; settle must not pop waiting.
    #[serde(default)]
    pub(super) notice: Option<String>,
    /// The Shell cancelled this caret because a newer wake started (ADR-0016),
    /// named in `happened_cell`'s word for it. `said` is `None`, but this is not a
    /// silent turn. Naming the wake reads as a cause rather than a bug.
    #[serde(default)]
    pub(super) superseded_by: Option<&'static str>,
    /// Streaming answer-so-far from Dialogue, not the final reply. The turn
    /// stays open; the row replaces content instead of appending.
    #[serde(default)]
    pub(super) streaming: bool,
}

/// What the Shell owes a Chat surface when a newer wake cancels the slot. `None`
/// unless a typed question was on the wire, since a poke or proactive wake
/// opened no question there.
pub(super) fn cancelled_caret(chat_turn: bool, by: &Happened) -> Option<ChatReply> {
    chat_turn.then(|| ChatReply {
        said: None,
        busy: false,
        reacting_to: None,
        you: false,
        thought: false,
        at: None,
        error: None,
        failure: None,
        notice: None,
        superseded_by: Some(happened_cell(by)),
        streaming: false,
    })
}

/// Spatial Layer state one Chat surface draws in its status bar.
/// Compared field by field to decide whether to push, so nothing in here
/// changes on a tick where the bar would not.
#[derive(Clone, PartialEq, Serialize)]
pub(super) struct ChatStatus {
    /// The Behavior playing, and `None` for the Engine's own moments — a Land
    /// or a startle no Director proposed. The bar draws a dash, as the trace does.
    behavior: Option<String>,
    primitive: Option<Primitive>,
    /// The Animation whose art is on screen, as `Character::draw` resolved it.
    pub(super) animation: String,
    /// The name the Engine asked with. A variant, a fallback or a Left Strip
    /// makes it differ from `animation`, and the bar shows both.
    pub(super) asked_animation: &'static str,
    state: State,
    /// What drove the last wake, in `happened_cell`'s word for it.
    happened: Option<&'static str>,
    /// -1 heading left, 1 heading right. The heading itself, and not
    /// `SpritePlacement::mirror`'s answer about the art: the bar says
    /// which way the sprite is walking, which a left strip does not change.
    facing: i8,
    /// A turn is on the wire, and the character is not waiting on the user.
    /// The thinking ellipsis draws from this.
    thinking: bool,
    /// Who owns the art on screen, as `source_key` spells it. Part of the
    /// equality, so a change of owner over the same art still pushes.
    source: &'static str,
}

/// The wire spelling of an Animation source. The core type stays free of a
/// JSON shape; `chat-status.js` maps these keys to the labels the bar shows.
fn source_key(source: AnimationSource) -> &'static str {
    match source {
        AnimationSource::IdleLoop => "idle_loop",
        AnimationSource::Engine => "engine",
        AnimationSource::LocalDirector => "local_director",
        AnimationSource::AiRequested => "ai_requested",
        AnimationSource::AiMcp => "ai_mcp",
        AnimationSource::UserInvoked => "user_invoked",
        AnimationSource::AiFeedback => "ai_feedback",
        AnimationSource::Onboarding => "onboarding",
    }
}

/// One tick's status for the bar, from the Engine's frame and the Animation
/// `Character::draw` resolved it to.
pub(super) fn chat_status(
    frame: &fidget_core::engine::Frame,
    drawn_animation: &str,
    happened: Option<&'static str>,
    thinking: bool,
) -> ChatStatus {
    ChatStatus {
        behavior: frame.playing_behavior.clone(),
        primitive: frame.playing_primitive,
        animation: drawn_animation.to_string(),
        asked_animation: frame.animation,
        state: frame.state,
        happened,
        facing: frame.facing as i8,
        thinking,
        source: source_key(frame.animation_source),
    }
}

#[derive(Clone, Serialize)]
pub(super) struct ChatStatusPush<'a> {
    #[serde(flatten)]
    pub(super) status: &'a ChatStatus,
    /// Milliseconds until the next proactive wake, or `None` when none is
    /// coming. A deadline pushed once rather than a number every second: the
    /// window counts it down itself.
    pub(super) wake_ms: Option<u64>,
}

/// A line the user typed, on its way in. Bounded here, at `CHAT_LIMIT`:
/// this is where webview text enters, and the session keeps the line, so
/// cutting it later would still have paid for the whole paste.
#[tauri::command]
pub fn chat_send(
    instance: String,
    text: String,
    echo: Option<bool>,
    chat: tauri::State<'_, ChatChannel>,
) {
    let text: String = text
        .trim()
        .chars()
        .take(fidget_core::director::CHAT_LIMIT)
        .collect();
    if text.is_empty() {
        return;
    }
    let _ = chat.0.send(ChatMsg::Said(ChatLine {
        instance,
        text,
        echo: echo.unwrap_or(false),
    }));
}

/// A kept turn as Chat hears it on opening, with the error of a turn that failed.
fn replayed_reply(turn: session_log::Turn) -> ChatReply {
    ChatReply {
        said: turn.said,
        busy: false,
        reacting_to: turn.reacting_to,
        you: turn.who == session_log::Who::You,
        thought: turn.who == session_log::Who::Thinking,
        error: turn.error,
        failure: turn.failure,
        notice: None,
        superseded_by: None,
        streaming: false,
        at: Some(
            turn.at
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        ),
    }
}

/// A Chat surface reporting that it is listening. Events only reach windows
/// that existed, so this session's turns wait here too, Dialogue as well as
/// permission asks that arrived before this window existed.
#[tauri::command]
pub fn chat_ready(
    instance: String,
    app: tauri::AppHandle,
    chat: tauri::State<'_, ChatChannel>,
    pending: tauri::State<'_, PendingAsks>,
) {
    if let Ok(mut pending) = pending.0.lock() {
        let restored = session_log::restored(&app, &instance);
        if !restored.is_empty() {
            let _ = app.emit_to(chat_label(&instance), CHAT_RESTORED_EVENT, &restored);
        }
        for turn in session_log::replay(&app, &instance) {
            let _ = app.emit_to(chat_label(&instance), CHAT_EVENT, replayed_reply(turn));
        }
        let label = chat_label(&instance);
        for text in pending.take_notices(&instance) {
            let _ = app.emit_to(
                &label,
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
                    notice: Some(text),
                    superseded_by: None,
                    streaming: false,
                },
            );
        }
        let (asks, forms) = pending.drawn_in(&label);
        for ask in asks {
            let _ = app.emit_to(&label, CHAT_PERMISSION_EVENT, ask);
        }
        for form in forms {
            let _ = app.emit_to(&label, CHAT_ELICITATION_EVENT, form);
        }
        // A Chat that an ask opened mid-turn missed what the turn sent before
        // it listened. A thought is the whole text, a plan replaces the last,
        // and a call update merges by id, so a repeat is harmless.
        session_log::replay_turn(&app, &instance, |thought, plan, calls| {
            if let Some((text, over)) = thought {
                let _ = app.emit_to(&label, CHAT_THOUGHT_EVENT, text);
                if over {
                    let _ = app.emit_to(&label, CHAT_THOUGHT_EVENT, "");
                }
            }
            if !plan.is_empty() {
                let _ = app.emit_to(&label, CHAT_PLAN_EVENT, plan);
            }
            for call in calls {
                let _ = app.emit_to(&label, CHAT_TOOL_EVENT, call);
            }
        });
    }
    let _ = chat.0.send(ChatMsg::Listening(instance));
}

#[cfg(test)]
mod tests;
