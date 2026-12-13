use super::*;
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ShowWindow, SW_SHOWNA, WS_EX_NOACTIVATE, WS_POPUP,
};

/// Off every display and never activated, so nobody sees the window.
#[test]
fn a_window_leaves_the_list_when_it_is_cloaked() {
    // SAFETY: the class is a system one, and no argument outlives the call.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            windows_sys::w!("Static"),
            std::ptr::null(),
            WS_POPUP,
            -32000,
            -32000,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
    let listed = || visible_windows(false).iter().any(|w| w.id == hwnd as u64);

    // SAFETY: hwnd is this test's own live window.
    unsafe { ShowWindow(hwnd, SW_SHOWNA) };
    let before = listed();

    let cloak: BOOL = TRUE;
    // SAFETY: hwnd is live, and cloak is a live BOOL of the size passed.
    let cloaked = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK as u32,
            (&cloak as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
    };
    // SAFETY: as above.
    let still_visible = unsafe { IsWindowVisible(hwnd) } != 0;
    let after = listed();

    // SAFETY: hwnd is this thread's own window, destroyed once.
    unsafe { DestroyWindow(hwnd) };

    assert!(before, "a shown window is listed");
    assert!(cloaked >= 0, "DwmSetWindowAttribute: {cloaked:#x}");
    assert!(still_visible, "IsWindowVisible does not see the cloak");
    assert!(!after, "a cloaked window is not listed");
}

#[test]
fn a_window_dwm_cannot_answer_for_is_not_cloaked() {
    assert!(!is_cloaked(std::ptr::null_mut()));
}
