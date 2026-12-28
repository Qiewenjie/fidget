//! The anchor window: an off-screen window kept off the taskbar.
//! Settings opens from the tray icon / right-click menu instead.

#[cfg(target_os = "windows")]
use super::dev_flags;
#[cfg(target_os = "windows")]
use super::menu_action::quit_now;
use super::settings_window::present_settings;

/// Off-screen park, in pixels. Win32 still carries some positions in a signed
/// 16-bit, and -32000 stays inside it, so a truncated coordinate cannot wrap
/// onto the desktop. A 200x200 window there misses a normal virtual screen.
const ANCHOR_PARK: (i32, i32) = (-32_000, -32_000);

fn anchor_origin(requested: (i32, i32), locked: bool) -> (i32, i32) {
    if locked {
        requested
    } else {
        ANCHOR_PARK
    }
}

#[cfg(any(test, target_os = "windows"))]
fn anchor_position_locked(flags: u32, nomove: u32) -> bool {
    (flags & nomove) != 0
}

/// Off-screen anchor, hidden from the taskbar. Main thread only. A webview here
/// would be a second WebKit process beside the overlay, and it draws nothing.
#[cfg(target_os = "linux")]
pub(super) fn build_anchor_window(
    app: &tauri::AppHandle,
) -> Result<(), Box<dyn std::error::Error>> {
    use gtk::prelude::*;

    if std::env::var("FIDGET_NO_ANCHOR").is_ok() {
        eprintln!("anchor: skipped (FIDGET_NO_ANCHOR is set)");
        return Ok(());
    }

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("Fidget");
    window.set_resizable(false);
    window.set_decorated(false);
    window.set_accept_focus(true);
    // A mapped window takes focus, and focus opens Settings. A launch must not.
    window.set_focus_on_map(false);
    window.set_skip_taskbar_hint(true);
    // GTK's unset size is 200×200, which would sit on the desktop. The button
    // is the point; the window itself stays one pixel. Opacity covers a window
    // manager that refuses the off-screen park and would otherwise leave a pixel.
    window.set_size_request(1, 1);
    window.set_default_size(1, 1);
    window.set_opacity(0.0);
    if let Ok(icon) = gdk_pixbuf::Pixbuf::from_read(std::io::Cursor::new(
        include_bytes!("../icons/icon.png").as_slice(),
    )) {
        window.set_icon(Some(&icon));
    }

    let app_handle = app.clone();
    window.connect_focus_in_event(move |_, _| {
        // `show_settings` is async for the Chat webview. This callback is the
        // shell thread, and dropping that future would never open Settings.
        present_settings(app_handle.clone());
        gtk::glib::Propagation::Proceed
    });

    let (x, y) = anchor_origin((0, 0), false);
    window.show_all();
    window.resize(1, 1);
    // Drop destroys the button. It has to live as long as the process.
    let anchor: &'static gtk::Window = Box::leak(Box::new(window));
    // move_ before the loop runs does not stick. Ask again once it is mapped.
    gtk::glib::idle_add_local_once(move || {
        anchor.resize(1, 1);
        anchor.move_(x, y);
        let (placed_x, placed_y) = anchor.position();
        eprintln!("anchor: 1x1 at ({placed_x},{placed_y})");
    });
    Ok(())
}

/// Off-screen anchor, hidden from the taskbar. Main thread only. A webview here
/// would be a second WebView2 process beside the overlay, and it draws nothing.
#[cfg(target_os = "windows")]
pub(super) fn build_anchor_window(
    app: &tauri::AppHandle,
) -> Result<(), Box<dyn std::error::Error>> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, GetWindowRect, LoadCursorW, RegisterClassExW, SendMessageW, SetWindowPos,
        ShowWindow, ICON_BIG, ICON_SMALL, IDC_ARROW, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOWNA,
        WM_SETICON, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    if std::env::var("FIDGET_NO_ANCHOR").is_ok() {
        eprintln!("anchor: skipped (FIDGET_NO_ANCHOR is set)");
        return Ok(());
    }

    // Set before CreateWindowExW. The class procedure can run before that call returns.
    ANCHOR_APP.set(app.clone()).ok();

    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    if instance.is_null() {
        return Err(format!("anchor: module: {}", std::io::Error::last_os_error()).into());
    }

    let (icon, small_icon) = anchor_icons();
    let class_name = windows_sys::w!("FidgetAnchor");
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(anchor_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: icon,
        hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name,
        hIconSm: small_icon,
    };
    if unsafe { RegisterClassExW(&class) } == 0 {
        let err = std::io::Error::last_os_error();
        const ERROR_CLASS_ALREADY_EXISTS: i32 = 1410;
        if err.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS) {
            return Err(format!("anchor: register class: {}", err).into());
        }
    }

    let (x, y) = anchor_origin((0, 0), false);
    // WS_EX_TOOLWINDOW keeps this off the taskbar and out of Alt+Tab;
    // the tray icon and right-click menu are the Settings door.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            windows_sys::w!("Fidget"),
            WS_POPUP,
            x,
            y,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(format!("anchor: create window: {}", std::io::Error::last_os_error()).into());
    }

    unsafe {
        if !icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
        }
        if !small_icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small_icon as isize);
        }
    }

    // SW_SHOW would take focus at launch. The button has to appear without that.
    unsafe {
        ShowWindow(hwnd, SW_SHOWNA);
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            1,
            1,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }

    let mut rect = RECT {
        left: x,
        top: y,
        right: x + 1,
        bottom: y + 1,
    };
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        rect.left = x;
        rect.top = y;
    }
    eprintln!("anchor: 1x1 at ({},{})", rect.left, rect.top);
    // Win32 does not destroy a window when this handle goes out of scope.
    // DestroyWindow would remove the taskbar button.
    Ok(())
}

/// Low word of `WM_ACTIVATE`. A click is `WA_CLICKACTIVE`. A show is `WA_ACTIVE`,
/// and a launch must not open Settings.
#[cfg(target_os = "windows")]
const fn anchor_click_opens_settings(active: u16) -> bool {
    active == windows_sys::Win32::UI::WindowsAndMessaging::WA_CLICKACTIVE as u16
}

#[cfg(target_os = "windows")]
static ANCHOR_APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
unsafe extern "system" fn anchor_wndproc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, SWP_NOMOVE, SWP_NOSIZE, WINDOWPOS, WM_ACTIVATE, WM_CLOSE,
        WM_WINDOWPOSCHANGING,
    };

    if msg == WM_CLOSE {
        quit_now();
    }
    if msg == WM_WINDOWPOSCHANGING {
        let pos = lparam as *mut WINDOWPOS;
        if !pos.is_null() {
            let flags = (*pos).flags;
            let nomove = anchor_position_locked(flags, SWP_NOMOVE);
            let requested = ((*pos).x, (*pos).y);
            let (x, y) = anchor_origin(requested, nomove);
            (*pos).x = x;
            (*pos).y = y;
            // A taskbar restore can grow the window onto the desktop.
            if !anchor_position_locked(flags, SWP_NOSIZE) {
                (*pos).cx = 1;
                (*pos).cy = 1;
            }
        }
    }
    if msg == WM_ACTIVATE && dev_flags::TRACE_FRAMES.is_on() {
        // Verify scripts time their startup checks from this line.
        eprintln!("anchor: activated wa={}", wparam & 0xFFFF);
    }
    if msg == WM_ACTIVATE && anchor_click_opens_settings((wparam & 0xFFFF) as u16) {
        if let Some(app) = ANCHOR_APP.get() {
            present_settings(app.clone());
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Taskbar icons, big and small, from the `.ico` tauri-build links into the exe.
/// The class keeps both handles until process exit, and `DestroyIcon` would
/// blank the button. A null handle leaves that slot to the system default.
#[cfg(target_os = "windows")]
fn anchor_icons() -> (
    windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    windows_sys::Win32::UI::WindowsAndMessaging::HICON,
) {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, IMAGE_ICON, LR_DEFAULTCOLOR, SM_CXSMICON, SM_CYSMICON,
    };
    const APP_ICON: windows_sys::core::PCWSTR =
        tauri::utils::platform::WINDOWS_APP_ICON_RESOURCE_ID as usize as windows_sys::core::PCWSTR;
    // The shell's largest icon slot; a bigger one only costs memory.
    const JUMBO: i32 = 256;

    // Not LR_SHARED: it caches one handle per resource, so the second size could be the first.
    let load = |width, height| {
        let icon = unsafe {
            LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                APP_ICON,
                IMAGE_ICON,
                width,
                height,
                LR_DEFAULTCOLOR,
            )
        };
        if icon.is_null() {
            eprintln!(
                "anchor: icon {width}x{height}: {}",
                std::io::Error::last_os_error()
            );
        }
        icon
    };
    let (small_width, small_height) =
        unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
    (load(JUMBO, JUMBO), load(small_width, small_height))
}

#[cfg(test)]
mod tests;
