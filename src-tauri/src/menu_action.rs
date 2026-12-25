//! What a Menu choice, the hide hotkey or a quit does to the running app.

use super::chat::{open_chat, push_chat_opening};
use super::instances::{sprite_width, switch_instance};
use super::settings::{ChatAppearance, Settings};
use super::settings_window::{persist_settings, present_settings};
use super::{
    caffeinate, completer, harness, menu, model, perception, settings, spawn_live, CaffeinateFrame,
    InstanceState, QuickMessageAside, SettingsState,
};
use fidget_core::character::Character;
use fidget_core::engine::{Point, SpriteFootprint};
use fidget_core::roster::{InstanceId, Roster};
use fidget_core::visibility::HideRules;
use fidget_core::window_source::Rect;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use tauri::Manager;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

/// The global shortcut for the configured hide chord.
fn shortcut_from_hotkey(hotkey: &settings::Hotkey) -> Shortcut {
    let hotkey = hotkey.in_force();
    let code: Code = settings::key_code_name(hotkey.key)
        .expect("effective hotkeys always use supported letters")
        .parse()
        .expect("KeyA through KeyZ are shortcut codes");
    let mut modifiers = Modifiers::empty();
    if hotkey.control {
        modifiers |= Modifiers::CONTROL;
    }
    if hotkey.option {
        modifiers |= Modifiers::ALT;
    }
    if hotkey.shift {
        modifiers |= Modifiers::SHIFT;
    }
    if hotkey.command {
        modifiers |= Modifiers::SUPER;
    }
    Shortcut::new(Some(modifiers), code)
}

pub(super) fn install_hide_hotkey(
    app: &tauri::AppHandle,
    rules: Arc<Mutex<HideRules>>,
    settings: Arc<Mutex<Settings>>,
    settings_path: PathBuf,
) -> bool {
    let plugin = tauri_plugin_global_shortcut::Builder::new()
        .with_handler(move |_app, _shortcut, event| {
            // Pressed only. The handler is called again on release, and a
            // toggle that ran twice would hand the Character back before the
            // user had let go of the key.
            if event.state() == ShortcutState::Pressed {
                if let (Ok(mut rules), Ok(mut guard)) = (rules.lock(), settings.lock()) {
                    settings::toggle_away(&mut rules, &mut guard);
                    drop(guard);
                    drop(rules);
                    persist_settings(&settings, &settings_path);
                }
            }
        })
        .build();
    if let Err(why) = app.plugin(plugin) {
        eprintln!("hotkey: unavailable, so the Character cannot be hidden by hand: {why}");
        false
    } else {
        true
    }
}

/// Bind the hide hotkey. A hotkey another application already holds is
/// reported and let go: losing it costs one way to hide the Character, which
/// is not worth losing the Character over.
pub(super) fn bind_hide_hotkey(app: &tauri::AppHandle, hotkey: &settings::Hotkey) {
    if app
        .try_state::<tauri_plugin_global_shortcut::GlobalShortcut<tauri::Wry>>()
        .is_none()
    {
        return;
    }
    let effective = hotkey.in_force();
    let spec = effective.display(settings::ModifierWords::current());
    if effective != hotkey {
        eprintln!("hotkey: unsupported key {:?}; using {spec}", hotkey.key);
    }
    let shortcut = shortcut_from_hotkey(effective);
    let gs = app.global_shortcut();
    if let Err(why) = gs.unregister_all() {
        eprintln!("hotkey: could not drop the previous binding: {why}");
    }
    if let Err(why) = gs.register(shortcut) {
        eprintln!(
            "hotkey: {spec} is unavailable, so the Character cannot be hidden by hand: {why}"
        );
    }
}

pub(super) fn check_for_update(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        use tauri_plugin_updater::UpdaterExt;
        let updater = match app.updater() {
            Ok(updater) => updater,
            Err(why) => {
                eprintln!("updater: {why}");
                return;
            }
        };
        match updater.check().await {
            Ok(Some(update)) => {
                eprintln!("updater: {} available, downloading", update.version);
                if let Err(why) = update.download_and_install(|_, _| {}, || {}).await {
                    eprintln!("updater: {why}");
                }
            }
            Ok(None) => eprintln!("updater: up to date"),
            Err(why) => eprintln!("updater: {why}"),
        }
    });
}

/// Move every Instance onto the display under `cursor`. One already there stays.
fn bring_roster_to_display(
    roster: &mut Roster,
    widths: &[(InstanceId, f64)],
    monitors: &[Rect],
    floors: &[Rect],
    cursor: Point,
) {
    stand_roster(
        roster,
        widths,
        monitors,
        floors,
        BringTarget::Cursor(cursor),
    );
}

/// Move only the Instances stranded on a fullscreen display.
pub(super) fn bring_roster_off_fullscreen(
    roster: &mut Roster,
    widths: &[(InstanceId, f64)],
    monitors: &[Rect],
    floors: &[Rect],
    desktop: &fidget_core::visibility::Desktop,
) {
    stand_roster(
        roster,
        widths,
        monitors,
        floors,
        BringTarget::OffFullscreen(desktop),
    );
}

enum BringTarget<'a> {
    Cursor(Point),
    OffFullscreen(&'a fidget_core::visibility::Desktop),
}

/// Place the selected Instances from one snapshot of their feet and widths.
fn stand_roster(
    roster: &mut Roster,
    widths: &[(InstanceId, f64)],
    monitors: &[Rect],
    floors: &[Rect],
    target: BringTarget<'_>,
) {
    let mut ids = Vec::new();
    let mut sprites = Vec::new();
    for (id, width) in widths {
        if let Some(instance) = roster.get(id) {
            ids.push(id);
            sprites.push(SpriteFootprint {
                feet: instance.feet(),
                width: *width,
            });
        }
    }
    let landings = match target {
        BringTarget::Cursor(cursor) => {
            fidget_core::engine::bring_landings(&sprites, monitors, floors, cursor)
                .unwrap_or_default()
        }
        BringTarget::OffFullscreen(desktop) => {
            fidget_core::engine::bring_off_fullscreen(&sprites, monitors, floors, desktop)
        }
    };
    for (id, landing) in ids.into_iter().zip(landings) {
        if let (Some(at), Some(instance)) = (landing, roster.get_mut(id)) {
            instance.stand_at(at);
        }
    }
}

// Clippy's cap is 7. These are the live objects one click writes.
// A struct with no other caller would only rename them.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_menu_action(
    action: menu::MenuAction,
    roster: &mut Roster,
    lives: &mut Vec<InstanceState>,
    slots: &mut completer::Slots,
    instance_id: &InstanceId,
    rules: &Arc<Mutex<HideRules>>,
    settings: &Arc<Mutex<Settings>>,
    settings_path: &std::path::Path,
    characters: &BTreeMap<String, Arc<Character>>,
    config: &mut model::DirectorConfig,
    director: &model::DirectorSettings,
    inspect: &Arc<Mutex<model::DirectorInspect>>,
    app: &tauri::AppHandle,
    cursor: Point,
    monitors: &[Rect],
    floors: &[Rect],
) -> MenuEffect {
    if let Some(reason) = menu::quick_message_aside(&action) {
        if let Some(slot) = app.try_state::<QuickMessageAside>() {
            slot.note(reason);
        }
    }
    match action {
        menu::MenuAction::SwitchCharacter(name) => {
            if let Some(character) = characters.get(&name).cloned() {
                switch_instance(
                    roster,
                    lives,
                    slots,
                    instance_id,
                    character,
                    config,
                    director,
                    app,
                );
                let (chat_ui, chat_appearance) = settings
                    .lock()
                    .ok()
                    .map(|s| (s.chat_ui.clone(), s.chat_appearance))
                    .unwrap_or_else(|| ("minimal".to_string(), ChatAppearance::System));
                if let Ok(inspect) = inspect.lock() {
                    push_chat_opening(
                        app,
                        roster,
                        instance_id,
                        &inspect,
                        characters,
                        &chat_ui,
                        chat_appearance,
                    );
                }
                if let Ok(mut guard) = settings.lock() {
                    guard.character = name.clone();
                    drop(guard);
                    persist_settings(settings, settings_path);
                }
                eprintln!("menu: switching to {name}");
            } else {
                eprintln!("menu: no Character named {name}");
            }
        }
        menu::MenuAction::SpawnInstance => {
            let character_name = settings
                .lock()
                .ok()
                .map(|s| s.character.clone())
                .filter(|name| !name.is_empty())
                .or_else(|| lives.first().map(|live| live.character.name.clone()));
            if let Some(name) = character_name {
                spawn_live(
                    roster,
                    lives,
                    characters,
                    &name,
                    name.clone(),
                    config,
                    director,
                );
            }
        }
        menu::MenuAction::ToggleDnd => {
            if let Some(instance) = roster.get(instance_id) {
                let on = !instance.do_not_disturb();
                set_do_not_disturb(roster, instance_id, on, settings, settings_path);
            }
        }
        menu::MenuAction::TogglePossession => {
            let turning_on = roster
                .get(instance_id)
                .is_some_and(|instance| !instance.possessed());
            if turning_on {
                // One possessed Instance. The one this click names keeps it.
                let others: Vec<String> = roster
                    .list()
                    .into_iter()
                    .map(|(id, _)| id)
                    .filter(|id| id != instance_id)
                    .collect();
                for id in others {
                    if let Some(other) = roster.get_mut(&id) {
                        other.set_possessed(false);
                    }
                }
            }
            if let Some(instance) = roster.get_mut(instance_id) {
                let next = !instance.possessed();
                instance.set_possessed(next);
                eprintln!("menu: possession {}", if next { "on" } else { "off" });
                return MenuEffect::Possession(next);
            }
        }
        menu::MenuAction::Hide => {
            let on = !rules.lock().is_ok_and(|rules| rules.is_away());
            return set_away(rules, on, settings, settings_path);
        }
        menu::MenuAction::BringToThisDisplay => {
            // Every Instance, not the one the menu was opened on. The row is
            // about the display under the cursor, and a buddy left on the
            // other monitor is the one the user still cannot see.
            let widths: Vec<(InstanceId, f64)> = lives
                .iter()
                .map(|live| (live.id.clone(), sprite_width(&live.character)))
                .collect();
            bring_roster_to_display(roster, &widths, monitors, floors, cursor);
            eprintln!("menu: bring to this display");
        }
        menu::MenuAction::OpenSettings => present_settings(app.clone()),
        menu::MenuAction::ToggleCaffeinate => {
            if let Some(toggle) = app.try_state::<CaffeinateToggle>() {
                let _ = toggle.0.send(fidget_core::caffeinate::Request::Toggle);
            }
        }
        menu::MenuAction::ToggleVoiceCall => {
            // The sprite reacts to the click itself, not to the call
            // connecting seconds later: pick-up (or hang-up) animation
            // plus a bubble, enqueued locally like the first-run tour.
            // Characters without those behaviors just show the bubble.
            let starting = perception::voice_state() == perception::VoiceState::Off;
            let (behavior, line) = if starting {
                ("接电话", "接通中…")
            } else {
                perception::note_menu_hangup();
                ("挂电话", "挂断了")
            };
            if let Some(instance) = roster.get_mut(instance_id) {
                instance.enqueue(fidget_core::engine::BehaviorProposal {
                    behavior: behavior.to_string(),
                    dialogue: Some(line.to_string()),
                    direction: None,
                    source: fidget_core::engine::AnimationSource::UserInvoked,
                });
            }
            match perception::request_voice_toggle() {
                Ok(_) => eprintln!("menu: voice toggle requested"),
                Err(why) => eprintln!("menu: voice toggle failed: {why}"),
            }
        }
        menu::MenuAction::Summon => {
            if let Some(instance) = roster.get(instance_id) {
                let title = instance.name.clone();
                open_chat(app, instance_id, title, Some(instance.feet()));
                eprintln!("menu: Summon");
            }
        }
        menu::MenuAction::Quit => return MenuEffect::Quit,
    }
    MenuEffect::None
}

/// The app-wide Do Not Disturb switch, which is what the tray toggle writes.
pub(super) fn do_not_disturb(app: &tauri::AppHandle) -> bool {
    app.try_state::<SettingsState>()
        .and_then(|state| state.settings.lock().ok().map(|read| read.do_not_disturb))
        .unwrap_or(false)
}

/// Sets one Instance's Do Not Disturb and saves it to settings. The context
/// menu's toggle and the do_not_disturb tool both call this.
pub(super) fn set_do_not_disturb(
    roster: &mut Roster,
    instance_id: &str,
    on: bool,
    settings: &Mutex<Settings>,
    settings_path: &std::path::Path,
) {
    let Some(instance) = roster.get_mut(instance_id) else {
        return;
    };
    if instance.do_not_disturb() == on {
        return;
    }
    instance.set_do_not_disturb(on);
    if let Ok(mut guard) = settings.lock() {
        guard.do_not_disturb = on;
        drop(guard);
        persist_settings(settings, settings_path);
    }
    eprintln!("switch: DND {}", if on { "on" } else { "off" });
}

/// Goes away or comes back, and saves it to settings. The context menu's Go
/// away and the away tool both call this. Returns `Hide` when the Characters
/// just went away.
pub(super) fn set_away(
    rules: &Mutex<HideRules>,
    on: bool,
    settings: &Mutex<Settings>,
    settings_path: &std::path::Path,
) -> MenuEffect {
    let Ok(mut r) = rules.lock() else {
        return MenuEffect::None;
    };
    if r.is_away() == on {
        return MenuEffect::None;
    }
    let saved = settings
        .lock()
        .map(|mut guard| settings::toggle_away(&mut r, &mut guard))
        .is_ok();
    let away = r.is_away();
    drop(r);
    if saved {
        persist_settings(settings, settings_path);
    }
    eprintln!("switch: {}", if away { "away" } else { "back" });
    if away {
        MenuEffect::Hide
    } else {
        MenuEffect::None
    }
}

/// What a menu click asks of the frame loop beyond the action itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuEffect {
    None,
    /// This Instance is possessed after the click, or it is not.
    Possession(bool),
    /// The Character was just sent away.
    Hide,
    Quit,
}

/// Leave without AppKit's `terminate:`. `PredefinedMenuItem::quit` deadlocks
/// overlay webviews from inside the tray tracking run loop; `process::exit`
/// skips that path and the window server drops the overlays with the process.
pub(super) fn quit_now() -> ! {
    eprintln!("quit");
    caffeinate::on_quit();
    harness::shutdown();
    std::process::exit(0);
}

/// One step of a console interrupt. The order is the behavior: WebView
/// `Close` has to run on the UI thread before that thread calls `exit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuitAction {
    Announce,
    ShutdownHarness,
    CloseWebviews,
    ExitEventLoop,
    ExitProcess,
}

/// What a console interrupt does, in order. Windows closes each WebView on
/// the UI thread before the event loop ends. `process::exit` from the
/// console handler kills that thread first, so `Chrome_WidgetWin_0` unregisters as 1411.
fn quit_actions(orderly_platform: bool, already_quitting: bool) -> &'static [QuitAction] {
    if already_quitting {
        &[QuitAction::ExitProcess]
    } else if orderly_platform {
        &[
            QuitAction::Announce,
            QuitAction::ShutdownHarness,
            QuitAction::CloseWebviews,
            QuitAction::ExitEventLoop,
        ]
    } else {
        &[
            QuitAction::Announce,
            QuitAction::ShutdownHarness,
            QuitAction::ExitProcess,
        ]
    }
}

/// Ctrl+C is not `RunEvent::Exit`. The Harness child is in its own process
/// group so that signal does not dump inside Node; this then kills it. The
/// handler goes in first, or `own_interrupt` refuses to isolate the child.
pub(super) fn quit_harness_on_interrupt(app: tauri::AppHandle) {
    crate::harness::own_interrupt(move || {
        let already = crate::harness::interrupt_already_quitting();
        for action in quit_actions(cfg!(windows), already) {
            perform_quit_action(*action, &mut AppQuit(&app));
        }
    });
}

/// What [`perform_quit_action`] asks the host to do. Tests record the calls.
/// `close_webview` is `Webview::close`.
trait QuitHost {
    fn announce(&mut self);
    fn shutdown_harness(&mut self);
    fn close_webview(&mut self);
    fn exit_event_loop(&mut self);
    fn exit_process(&mut self);
}

fn perform_quit_action(action: QuitAction, host: &mut impl QuitHost) {
    match action {
        QuitAction::Announce => host.announce(),
        QuitAction::ShutdownHarness => host.shutdown_harness(),
        QuitAction::CloseWebviews => host.close_webview(),
        QuitAction::ExitEventLoop => host.exit_event_loop(),
        QuitAction::ExitProcess => host.exit_process(),
    }
}

struct AppQuit<'a>(&'a tauri::AppHandle);

impl QuitHost for AppQuit<'_> {
    fn announce(&mut self) {
        eprintln!("quit");
    }

    fn shutdown_harness(&mut self) {
        crate::harness::shutdown();
    }

    fn close_webview(&mut self) {
        close_webviews_for_quit(self.0);
    }

    fn exit_event_loop(&mut self) {
        self.0.exit(0);
    }

    fn exit_process(&mut self) {
        // Ctrl+C exits here, not through `quit_now`. `exit` skips Caffeinate's
        // Drop, so turn Caffeinate off first.
        caffeinate::on_quit();
        std::process::exit(0);
    }
}

/// Posted before [`tauri::AppHandle::exit`], so the loop runs `Close` on the
/// UI thread and only then stops. Dropping the WebView calls
/// `ICoreWebView2Controller::Close` before the parent HWND goes away.
fn close_webviews_for_quit(app: &tauri::AppHandle) {
    for (label, window) in app.webview_windows() {
        // `Webview::close`, not the window. The window close destroys the
        // parent HWND first; the webview close runs `Controller::Close` first.
        if let Err(why) = tauri::Webview::close(window.as_ref()) {
            eprintln!("quit: {label} could not be closed: {why}");
        }
    }
}

/// Chat and menu presses, sent to the frame loop. A newtype, because managed
/// state is keyed by type.
pub(super) struct CaffeinateToggle(pub(super) mpsc::Sender<fidget_core::caffeinate::Request>);

/// The menu row for Caffeinate. Before the first tick it is off, and an empty
/// flag set disables the row.
pub(super) fn menu_caffeinate(
    settings: &Settings,
    frame: Option<&CaffeinateFrame>,
) -> menu::CaffeinateRow {
    match frame {
        Some(frame) => menu::CaffeinateRow {
            on: frame.on,
            enabled: frame.reason.is_none(),
        },
        None => menu::CaffeinateRow {
            on: false,
            enabled: settings.caffeinate_flags().is_ok(),
        },
    }
}

pub(super) fn describe_menu(
    installed: &[String],
    current: &str,
    roster: &Roster,
    instance_id: &str,
    rules: &HideRules,
    caffeinate: menu::CaffeinateRow,
    surface: menu::MenuSurface,
) -> menu::MenuDescription {
    let instances = roster.list();
    menu::describe(menu::MenuSnapshot {
        surface,
        installed,
        current_character: current,
        instances: &instances,
        do_not_disturb: roster
            .get(instance_id)
            .map(|instance| instance.do_not_disturb())
            .unwrap_or(false),
        possessed: roster
            .get(instance_id)
            .map(|instance| instance.possessed())
            .unwrap_or(false),
        hidden: rules.is_away(),
        caffeinate,
        voice: match perception::voice_state() {
            perception::VoiceState::Off => menu::VoiceRow::Off,
            perception::VoiceState::Connecting => menu::VoiceRow::Connecting,
            perception::VoiceState::On => menu::VoiceRow::On,
        },
    })
}

#[cfg(test)]
mod tests;
