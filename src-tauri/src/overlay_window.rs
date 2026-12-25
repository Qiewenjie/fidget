//! The overlay window: building it, placing it, and the commands its page
//! calls.

use super::chat::open_chat;
#[cfg(target_os = "windows")]
use super::is_overlay_label;
use super::menu_action::{do_not_disturb, CaffeinateToggle};
use super::{
    chat_label, chat_surface, dev_flags, instance_title, model, overlay_label, pill_focus,
    platform, possession, CaffeinateFrame, SettingsState,
};
use fidget_core::window_source::Rect;
use std::sync::Mutex;
use tauri::{Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder};

/// The overlay heard the primary button. A second witness beside the session
/// poll on Windows, the press itself on Wayland or an X11 without XI2; on macOS
/// it only settles what a Control-click means.
#[tauri::command]
pub fn overlay_primary(down: bool) {
    platform::set_overlay_primary(down);
    crate::doorbell::ring();
}

/// The overlay's quick message gained or lost the caret. Empty means none.
/// Read each tick, so a dropped invoke cannot leave the pet stuck.
#[tauri::command]
pub fn overlay_composing(instance: String) {
    platform::set_overlay_composing(Some(instance));
    crate::doorbell::ring();
}

/// The owning overlay's draft for one Instance, on every change. `None` is a
/// closed pill: sent, dismissed, dragged away empty, or the Instance gone.
#[tauri::command]
pub fn overlay_report_qm_draft(
    window: tauri::Window,
    instance: String,
    payload: Option<fidget_core::quick_message::QmDraft>,
) {
    // An overlay takes the keyboard while it has an open pill. Counted per window,
    // but only a close that empties the process hands it back, since a close may
    // be a move to another display. The main thread re-checks the latest report.
    let (flips, process_empty) = pill_focus::shared()
        .lock()
        .map(|mut pills| {
            let flips = pills.note(window.label(), &instance, payload.is_some());
            let clear = !pills.any_open();
            (flips, clear)
        })
        .unwrap_or((Vec::new(), true));
    apply_keyboard_flips(window.app_handle(), flips, process_empty);
    crate::doorbell::ring();
    if dev_flags::TRACE_BUBBLE.is_on() {
        match &payload {
            Some(draft) => eprintln!(
                "overlay: draft instance={instance} text={:?} focused={}",
                draft.text, draft.focused
            ),
            None => eprintln!("overlay: draft instance={instance} closed"),
        }
    }
    platform::set_qm_draft(instance, payload);
}

/// Focusable follows whoever holds the keyboard, a pill or a possession card. A
/// close hands it back only when nothing in the process still holds it.
pub(super) fn apply_keyboard_flips(
    app: &tauri::AppHandle,
    flips: Vec<(String, bool)>,
    process_empty: bool,
) {
    for (label, open) in flips {
        let Some(overlay) = app.get_webview_window(&label) else {
            continue;
        };
        if platform::overlay_focus_follows_pill() {
            if let Err(why) = overlay.set_focusable(open) {
                eprintln!("overlay: {label} could not set its key state: {why}");
            }
        }
        if !open && process_empty {
            let handed = overlay.clone();
            let _ = overlay.run_on_main_thread(move || {
                if pill_focus::shared()
                    .lock()
                    .map(|pills| pills.any_open())
                    .unwrap_or(false)
                {
                    return;
                }
                if let Err(why) = platform::hand_back_keyboard(&handed) {
                    eprintln!("overlay: {why}");
                }
            });
        }
    }
}

/// An overlay heard a possession key. Every overlay sends its keyups; the frame
/// loop's session drops any for a key it never saw go down.
#[tauri::command]
pub fn overlay_possession_key(window: tauri::Window, key: String, down: bool) {
    if dev_flags::TRACE_FRAMES.is_on() {
        let edge = if down { "down" } else { "up" };
        eprintln!("possession: key {} {key} {edge}", window.label());
    }
    possession::push_key(window.label(), &key, down);
}

/// The overlay heard the right button: the same witness as the primary's,
/// a trace line on macOS.
#[tauri::command]
pub fn overlay_secondary(down: bool) {
    platform::set_overlay_secondary(down);
    crate::doorbell::ring();
}

/// Whether reporting an off-art rectangle would actually win the click. Asked
/// directly rather than by sniffing for macOS, which agrees only until X11 or
/// Windows unions off-art rects into its input region.
#[tauri::command]
pub fn overlay_hit_tests_hotspots() -> bool {
    platform::hotspots_hit_tested()
}

/// `FIDGET_TRACE_CADENCE`, a bench switch rather than a Development row: the
/// overlay records its display frames and the frame loop counts its ticks.
pub(super) fn tracing_cadence() -> bool {
    model::env_switch("FIDGET_TRACE_CADENCE").unwrap_or(false)
}

/// Whether the overlay records its display frames for `overlay_cadence`.
#[tauri::command]
pub fn overlay_traces_cadence() -> bool {
    tracing_cadence()
}

/// The variable that owns the Development tab's hover delay row. Test
/// scripts set it to shorten the dwell.
pub(super) const HOVER_DELAY_MS_VAR: &str = "FIDGET_HOVER_DELAY_MS";

/// How long the pointer rests on the Character before the quick message pill
/// opens, in ms. The only default: the row's placeholder names it, and every
/// frame carries the delay in force to the overlay.
const HOVER_DELAY_MS: u64 = 2500;

/// The hover delay in force: the variable, then the Development row, then the default.
pub(super) fn hover_delay_ms() -> u64 {
    dev_flags::hover_delay_ms().unwrap_or(HOVER_DELAY_MS)
}

/// What an empty hover delay row means, in ms.
pub(super) fn hover_delay_placeholder() -> String {
    HOVER_DELAY_MS.to_string()
}

/// Display frames an overlay drew, in Unix ms: when it ran, whether it asked
/// for another, and the two arrivals it drew between. For scripts/frame-cadence.mjs.
#[tauri::command]
pub fn overlay_cadence(window: tauri::Window, frames: Vec<(f64, bool, Option<f64>, f64)>) {
    for (now, rearmed, previous, latest) in frames {
        let previous = previous.map_or_else(|| "-".to_string(), |at| format!("{at:.3}"));
        eprintln!(
            "cadence: {} {now:.3} {} {previous} {latest:.3}",
            window.label(),
            u8::from(rearmed)
        );
    }
}

/// What this overlay draws outside the art, in its own coordinates. Only the
/// renderer knows where, because it lays the bubble and the pill out; the
/// frame loop converts and takes a click over the clickable ones.
#[tauri::command]
pub fn overlay_rects(window: tauri::Window, rects: Vec<fidget_core::overlay_region::OverlayRect>) {
    platform::set_overlay_rects(window.label(), rects);
}

/// The overlay's page now hears frames; until then its reply line is kept.
#[tauri::command]
pub fn overlay_listening(window: tauri::Window) {
    platform::set_overlay_listening(window.label(), true);
    crate::doorbell::ring();
}

/// The overlay's page has put this Instance's art on screen, so a launch
/// Instance under it may start moving.
#[tauri::command]
pub fn overlay_drew(window: tauri::Window, id: String) {
    platform::set_overlay_drew(window.label(), &id);
    crate::doorbell::ring();
}

/// A page that starts loading again no longer hears frames until it says so.
fn overlay_page_loading(label: &str, event: tauri::webview::PageLoadEvent) {
    if event == tauri::webview::PageLoadEvent::Started {
        platform::overlay_page_load_started(label);
    }
}

/// Trace frontend bubble events to stderr when FIDGET_TRACE_BUBBLE is on.
#[tauri::command]
pub fn overlay_trace_bubble(app: tauri::AppHandle, label: String, message: String) {
    if dev_flags::TRACE_BUBBLE.is_on() {
        let dnd = do_not_disturb(&app);
        eprintln!(
            "overlay {}: {} dnd={}",
            label,
            message,
            if dnd { "on" } else { "off" }
        );
    }
}

/// Open Chat from the bubble control, not as a Summon: the Engine hears
/// nothing. `async` is load-bearing on Windows: a sync command runs on
/// WebView2's pump thread and building a second webview there deadlocks.
#[tauri::command]
pub async fn overlay_open_chat(app: tauri::AppHandle, id: String) {
    if dev_flags::TRACE_BUBBLE.is_on() {
        eprintln!("bubble: open-chat invoked instance={id}");
    }
    let title = app
        .try_state::<SettingsState>()
        .and_then(|state| {
            state
                .instances
                .lock()
                .ok()
                .map(|rows| instance_title(&rows, &id))
        })
        .unwrap_or_else(|| id.clone());
    open_chat(&app, &id, title, None);
}

/// The Chat button asks the frame loop to turn Caffeinate on or off. The frame
/// loop owns the child, the inhibitors or the power requests.
#[tauri::command]
pub fn toggle_caffeinate(toggle: tauri::State<'_, CaffeinateToggle>) {
    let _ = toggle.0.send(fidget_core::caffeinate::Request::Toggle);
}

/// Caffeinate as Chat last heard it. `None` where there is no Caffeinate, and
/// before the first tick.
#[tauri::command]
pub fn caffeinate_view(shown: tauri::State<'_, CaffeinateShown>) -> Option<CaffeinateFrame> {
    shown.0.lock().ok().and_then(|guard| guard.clone())
}

/// Push Caffeinate to every open Chat when it changes, and remember it for a
/// window that opens between ticks.
pub(super) fn note_caffeinate_view<'a>(
    app: &tauri::AppHandle,
    ids: impl IntoIterator<Item = &'a str>,
    previous: &mut Option<CaffeinateFrame>,
    next: Option<CaffeinateFrame>,
) {
    if *previous == next {
        return;
    }
    *previous = next.clone();
    if let Some(shown) = app.try_state::<CaffeinateShown>() {
        if let Ok(mut guard) = shown.0.lock() {
            *guard = next.clone();
        }
    }
    for id in ids {
        let _ = app.emit_to(chat_label(id), chat_surface::CAFFEINATE_EVENT, &next);
    }
}

/// Whether this overlay is the foreground window, asked once per page blur:
/// WebView2 fires one while SetForegroundWindow activates the overlay. False
/// off Windows, so a blur closes the pill there.
#[tauri::command]
pub fn overlay_has_foreground(window: tauri::Window) -> bool {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        let Ok(handle) = window.window_handle() else {
            return false;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return false;
        };
        // SAFETY: GetForegroundWindow takes no arguments and only reads
        // which window is in front.
        let foreground = unsafe { GetForegroundWindow() } as isize;
        pill_focus::holds_foreground(foreground, win32.hwnd.get())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        false
    }
}

/// The pill reopening on a new owner takes the caret. Windows refuses
/// SetForegroundWindow to a background thread, so the overlay borrows the
/// foreground thread's input for the call.
#[tauri::command]
pub fn overlay_request_focus(window: tauri::WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        };

        #[link(name = "user32")]
        extern "system" {
            fn AttachThreadInput(idattach: u32, idattachto: u32, fattach: i32) -> i32;
        }

        let raw_handle = window
            .window_handle()
            .map_err(|e| format!("Window handle not available: {e}"))?;
        if let RawWindowHandle::Win32(win32_handle) = raw_handle.as_raw() {
            let hwnd = win32_handle.hwnd.get() as HWND;
            // SAFETY: hwnd is this live overlay's window; the thread ids come from
            // Win32 for live windows, and any attach is undone before returning.
            unsafe {
                let foreground = GetForegroundWindow();
                let mut overlays: Vec<HWND> = window
                    .app_handle()
                    .webview_windows()
                    .into_iter()
                    .filter(|(label, _)| is_overlay_label(label))
                    .filter_map(|(_, overlay)| overlay.hwnd().ok().map(|handle| handle.0 as HWND))
                    .collect();
                // The caller is an overlay even when its label was not listed.
                if !overlays.contains(&hwnd) {
                    overlays.push(hwnd);
                }
                platform::remember_foreground(foreground, &overlays);
                let mut attached = None;
                if !foreground.is_null() {
                    let foreground_thread =
                        GetWindowThreadProcessId(foreground, std::ptr::null_mut());
                    let overlay_thread = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());

                    if foreground_thread != overlay_thread
                        && AttachThreadInput(overlay_thread, foreground_thread, 1) != 0
                    {
                        attached = Some((overlay_thread, foreground_thread));
                    }
                }
                let set_result = SetForegroundWindow(hwnd);
                if let Some((overlay_thread, foreground_thread)) = attached {
                    AttachThreadInput(overlay_thread, foreground_thread, 0);
                }
                if dev_flags::TRACE_BUBBLE.is_on() {
                    let foreground_after = GetForegroundWindow();
                    eprintln!(
                        "overlay: pill open SetForegroundWindow({:#x}) -> {} GetForegroundWindow() -> {:#x}",
                        hwnd as usize, set_result, foreground_after as usize
                    );
                }
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        // macOS and X11: the overlay refuses focus until now. On macOS, making
        // it key is what routes keys to the pill once the app is already
        // active; on X11 the window manager skips it otherwise.
        if platform::overlay_focus_follows_pill() {
            window.set_focusable(true).map_err(|e| e.to_string())?;
        }
        #[cfg(target_os = "macos")]
        window
            .run_on_main_thread(platform::remember_front_app)
            .map_err(|e| e.to_string())?;
        #[cfg(all(unix, not(target_os = "macos")))]
        platform::remember_foreground(&window);
        window.set_focus().map_err(|e| e.to_string())
    }
}

/// Put the overlay over one display. Size before move: growing a window
/// anchors bottom-left, so resize-after-place pushes the top edge off the
/// display it was just put on.
fn cover_display(window: &tauri::WebviewWindow, display: Rect) -> Result<(), tauri::Error> {
    window.set_size(LogicalSize::new(display.width, display.height))?;
    window.set_position(LogicalPosition::new(display.x, display.y))
}

/// The trace once a window's own document loads. Scenarios chain on the
/// overlay's, between its first frame and first draft report. `about:blank`
/// finishes first and is skipped.
pub(super) fn page_loaded_line(
    who: &str,
    label: &str,
    finished: bool,
    url: &str,
) -> Option<String> {
    (finished && !url.starts_with("about:")).then(|| format!("{who}: {label} page loaded"))
}

/// X11: build the overlay refusing focus, or the window manager focuses it at
/// startup. `focused(false)` alone does not stick, as tao restores accept-focus
/// after the first draw. macOS refuses key in its panel setup instead.
fn refuses_focus_at_start() -> bool {
    cfg!(all(unix, not(target_os = "macos"))) && platform::overlay_focus_follows_pill()
}

/// Build one overlay, configure it, and put it over its display. The only
/// place an overlay is made, so click-through, window level, Spaces and hide
/// rules stay one set. Main thread only: it builds a window and calls AppKit.
fn build_overlay(
    app: &tauri::AppHandle,
    label: &str,
    display: Rect,
) -> Result<(), Box<dyn std::error::Error>> {
    // WebView2 spawned here inherits ignore Ctrl+C, including a display that
    // arrives after the quit handler is already installed.
    let _spawned_ctrl_c = platform::SpawnedCtrlC::hold();
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::default())
        .title("Fidget")
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .accept_first_mouse(true)
        .focused(false)
        .focusable(!refuses_focus_at_start())
        .resizable(false)
        .skip_taskbar(true)
        .visible(false)
        .on_page_load(|webview, payload| {
            overlay_page_loading(webview.label(), payload.event());
            if !dev_flags::TRACE_BUBBLE.is_on() {
                return;
            }
            let finished = payload.event() == tauri::webview::PageLoadEvent::Finished;
            if let Some(line) =
                page_loaded_line("overlay", webview.label(), finished, payload.url().as_str())
            {
                eprintln!("{line}");
            }
        });
    // Drag-and-drop is on by default on every platform (tao's Windows
    // `drag_and_drop` and the webview handler both default true, and the
    // config sets no `dragDropEnabled: false`); say so on Windows anyway,
    // because dropping a file on the sprite is a feature now, not a default
    // to drift.
    #[cfg(windows)]
    let builder = builder.drag_and_drop(true);
    let window = builder.build()?;

    // Files dropped on the sprite go to the adapter through the perception
    // inbox. The overlay is fullscreen and click-through outside the
    // sprite's region, so only a drop that lands on the sprite reaches
    // here — which is the gesture the settings help describes. Writing the
    // request is the whole job; it runs off the event callback so a slow
    // disk cannot stall the window.
    window.on_window_event(|event| {
        if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
            if paths.is_empty() {
                return;
            }
            let paths = paths.clone();
            std::thread::spawn(move || {
                if let Err(why) = crate::perception::request_drop(&paths) {
                    eprintln!("overlay: dropped files could not reach the inbox: {why}");
                }
            });
        }
    });

    // On Linux/GTK, the GdkWindow handle is unavailable until realize (at
    // show). On Windows/macOS, the native handle exists while hidden.
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    platform::set_overlay_click_through(&window, true)?;

    #[cfg(not(unix))]
    {
        let watched = window.clone();
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                platform::cleanup_overlay_window(&watched);
            }
        });
    }

    // X11: the window manager may put the overlay somewhere other than asked
    // (xfwm4 pushes it out of a desktop panel's reserved strip). Heard before
    // the first show, so the move that maps it is not missed.
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let watched = window.clone();
        let owner = label.to_string();
        window.on_window_event(move |event| match event {
            tauri::WindowEvent::Moved(at) => {
                let at = at.to_logical::<f64>(watched.scale_factor().unwrap_or(1.0));
                if platform::overlay_origin(&owner) != Some((at.x, at.y)) {
                    eprintln!("overlay: {owner} is at ({:.0},{:.0})", at.x, at.y);
                }
                platform::set_overlay_origin(&owner, (at.x, at.y));
            }
            tauri::WindowEvent::Focused(focused) => {
                possession::push_focus(&owner, *focused);
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            tauri::WindowEvent::Destroyed => {
                platform::cleanup_overlay_window(&watched);
            }
            _ => {}
        });
    }

    // macOS and Windows have no move watcher. Focus loss is what pauses possession.
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let owner = label.to_string();
        window.on_window_event(move |event| {
            if let tauri::WindowEvent::Focused(focused) = event {
                possession::push_focus(&owner, *focused);
            }
        });
    }

    cover_display(&window, display)?;

    // Windows: configure before show to prevent white flash.
    // HWND exists while hidden, so all operations succeed.
    #[cfg(windows)]
    platform::configure_overlay(&window)?;

    // On Linux/GTK this realizes the widget and creates the X11 window ID that
    // configure_overlay needs.
    window.show()?;

    // Linux: configure_overlay after show. May fail if the widget is not yet
    // realized; the frame loop retries until success.
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Err(why) = platform::configure_overlay(&window) {
        eprintln!("overlay: {label} EWMH config deferred: {why}");
    }

    // macOS: configure after show. Configured as a panel before its first
    // show, the overlay plays an open animation and overshoots the display.
    #[cfg(target_os = "macos")]
    platform::configure_overlay(&window)?;

    eprintln!(
        "overlay: {label} covers {:.0}x{:.0} at ({:.0},{:.0})",
        display.width, display.height, display.x, display.y,
    );

    Ok(())
}

/// What each `overlay-{n}` should cover after a display change. `Inactive`
/// outlived its display and stays hidden, not closed: closing a webview during
/// reconfiguration throws an Objective-C exception across `extern "C"`, aborting.
#[derive(Clone, Copy, Debug, PartialEq)]
enum OverlayTarget {
    Display(Rect),
    Inactive,
}

/// One target per label in use, which is one per display plus every overlay
/// left over from a larger arrangement.
fn overlay_targets(displays: &[Rect], existing: usize) -> Vec<OverlayTarget> {
    (0..displays.len().max(existing))
        .map(|index| {
            displays
                .get(index)
                .copied()
                .map_or(OverlayTarget::Inactive, OverlayTarget::Display)
        })
        .collect()
}

/// One overlay per display. A spanning window is invisible off its Space, so
/// a seam needs both overlays. Idempotent as displays move; every display is
/// attempted even after one fails, or the rest of the desktop would go blank.
pub(super) fn place_overlays(app: &tauri::AppHandle, displays: &[Rect]) -> Result<(), String> {
    let mut failed = Vec::new();
    // Probed, not remembered: an overlay that lost its display is hidden and
    // still there, and it is the one this has to find again. Labels are handed
    // out in order, so the first missing one ends the set.
    let existing = (0..)
        .take_while(|index| app.get_webview_window(&overlay_label(*index)).is_some())
        .count();

    for (index, target) in overlay_targets(displays, existing).into_iter().enumerate() {
        let label = overlay_label(index);
        let placed = match (app.get_webview_window(&label), target) {
            // Shown, not just covered: this is the path a returning display
            // takes, and `build_overlay` shows for the same reason.
            (Some(window), OverlayTarget::Display(display)) => cover_display(&window, display)
                .and_then(|()| window.show())
                .map_err(|why| why.to_string()),
            (None, OverlayTarget::Display(display)) => {
                build_overlay(app, &label, display).map_err(|why| why.to_string())
            }
            (Some(window), OverlayTarget::Inactive) => {
                eprintln!("overlay: {label} has no display left to cover");
                window.hide().map_err(|why| why.to_string())
            }
            (None, OverlayTarget::Inactive) => Ok(()),
        };
        if let Err(why) = placed {
            failed.push(format!("{label}: {why}"));
        }
    }

    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

/// The Caffeinate state Chat was last shown. The frame loop writes it and
/// `caffeinate_view` reads it.
pub(super) struct CaffeinateShown(pub(super) Mutex<Option<CaffeinateFrame>>);

#[cfg(test)]
mod tests;
