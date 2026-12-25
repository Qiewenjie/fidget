//! Region selection for Ctrl+Alt+A: freeze the screen, let the person
//! drag a rectangle over it, then send just that rectangle (with an
//! optional one-line note) to Muse. This is the interaction the old
//! pet had through Flameshot; a full-screen straight send surprised
//! the person, so the hotkey asks first.
//!
//! The selection layer is a plain Win32 window owned by the adapter
//! process, not the app's overlay: the overlay is click-through with
//! an input region shaped like the sprite, and fighting that for a
//! full-screen drag would risk the pet's own input. A topmost window
//! here covers the pet and its bubble while selecting, which is also
//! what keeps them out of the way. Annotation (drawing on the shot)
//! is deliberately not here yet; the note box covers "say one thing
//! about this" for now.
//!
//! Coordinates are physical pixels end to end. The hotkey thread sets
//! per-monitor DPI awareness before capturing, so the frozen bitmap,
//! the window, and mouse positions all share one space even at 125%
//! scaling — mixing logical and physical pixels is what clipped the
//! sprite in the overlay region bug.

/// A rectangle in frozen-image pixels, normalized so left < right and
/// top < bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Region {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Region {
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }

    /// Below this in either dimension a drag is a misclick, not a
    /// selection worth sending.
    pub fn too_small(self) -> bool {
        self.width() < MIN_REGION || self.height() < MIN_REGION
    }
}

const MIN_REGION: i32 = 8;

/// Normalize a drag between two corners into a region clamped to the
/// image. Dragging up-left works the same as down-right.
pub(crate) fn region_from_drag(
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    image_w: i32,
    image_h: i32,
) -> Region {
    Region {
        left: x0.min(x1).clamp(0, image_w),
        top: y0.min(y1).clamp(0, image_h),
        right: x0.max(x1).clamp(0, image_w),
        bottom: y0.max(y1).clamp(0, image_h),
    }
}

/// Crop `region` out of a BGRA frame into packed RGB for
/// `prepare_rgb`. The region must already be clamped to the frame.
pub(crate) fn crop_bgra_to_rgb(
    bgra: &[u8],
    frame_w: i32,
    frame_h: i32,
    region: Region,
) -> Option<Vec<u8>> {
    if region.too_small()
        || region.left < 0
        || region.top < 0
        || region.right > frame_w
        || region.bottom > frame_h
        || bgra.len() < frame_w as usize * frame_h as usize * 4
    {
        return None;
    }
    let mut rgb = Vec::with_capacity(region.width() as usize * region.height() as usize * 3);
    for y in region.top..region.bottom {
        let row = (y * frame_w + region.left) as usize * 4;
        for x in 0..region.width() as usize {
            let pixel = row + x * 4;
            rgb.extend_from_slice(&[bgra[pixel + 2], bgra[pixel + 1], bgra[pixel]]);
        }
    }
    Some(rgb)
}

/// The bridge message for a sent region. The note is optional: empty
/// (or only whitespace) sends the picture alone, filled rides along
/// quoted as the person's own words.
pub(crate) fn selection_prompt(note: &str) -> String {
    let note = note.trim();
    if note.is_empty() {
        "【文杰发来截图】文杰框选了屏幕上的一块发给你看，附图就是他框的那块。".to_string()
    } else {
        format!("【文杰发来截图】文杰框选了屏幕上的一块发给你看，附图就是他框的那块。他还附了一句话：「{note}」")
    }
}

/// Where the note box and buttons sit for a finished selection:
/// below the region when there is room, above it when there is not,
/// clamped inside the image either way. Returns (x, y) of the bar's
/// top-left; the bar is `bar_w` x `bar_h`.
pub(crate) fn bar_position(
    region: Region,
    image_w: i32,
    image_h: i32,
    bar_w: i32,
    bar_h: i32,
) -> (i32, i32) {
    let gap = 8;
    let y = if region.bottom + gap + bar_h <= image_h {
        region.bottom + gap
    } else if region.top - gap - bar_h >= 0 {
        region.top - gap - bar_h
    } else {
        (image_h - bar_h).max(0)
    };
    let x = region.left.min((image_w - bar_w).max(0)).max(0);
    (x, y)
}

#[cfg(windows)]
pub(crate) use win::{capture_frame, select_region};

/// One frozen virtual-screen frame: origin, size, BGRA pixels.
#[cfg(windows)]
pub(crate) struct Frame {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub bgra: Vec<u8>,
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use super::{bar_position, region_from_drag, Frame, Region};
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
        CreatePen, DeleteDC, DeleteObject, EndPaint, GetDC, GetDIBits, GetStockObject,
        InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TextOutW, BITMAPINFO,
        CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_RETURN,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MoveWindow,
        PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
        ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HMENU,
        IDC_CROSS, MSG, SW_HIDE, SW_SHOW, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_ERASEBKGND,
        WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN,
        WM_SETCURSOR, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };

    const CLASS_NAME: &str = "FidgetMuseSelect";
    const ID_SEND: usize = 101;
    const ID_CANCEL: usize = 102;
    const ID_NOTE: usize = 103;
    /// EM_SETCUEBANNER: placeholder text for the note box.
    const EM_SETCUEBANNER: u32 = 0x1501;
    // Bar layout: note box, then send, then cancel, one row.
    const BAR_H: i32 = 36;
    const NOTE_W: i32 = 320;
    const BUTTON_W: i32 = 96;
    const BAR_GAP: i32 = 8;
    const BAR_W: i32 = NOTE_W + BAR_GAP + BUTTON_W + BAR_GAP + BUTTON_W;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Capture the whole virtual screen as raw BGRA. The hotkey thread
    /// is DPI-aware (see `select_region`), so metrics and pixels are
    /// physical.
    pub fn capture_frame() -> Result<Frame, String> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        // SAFETY: metrics take an index constant, return plain ints.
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
        // SAFETY: textbook compatible-bitmap capture; every handle is
        // checked and released on all paths below.
        let bgra = unsafe {
            let screen_dc = GetDC(null_mut());
            if screen_dc.is_null() {
                return Err("GetDC failed".to_string());
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bitmap = if mem_dc.is_null() {
                null_mut()
            } else {
                CreateCompatibleBitmap(screen_dc, width, height)
            };
            let previous = if bitmap.is_null() {
                null_mut()
            } else {
                SelectObject(mem_dc, bitmap)
            };
            let blitted = !bitmap.is_null()
                && BitBlt(
                    mem_dc,
                    0,
                    0,
                    width,
                    height,
                    screen_dc,
                    x,
                    y,
                    SRCCOPY | CAPTUREBLT,
                ) != 0;
            let mut bgra = vec![0u8; width as usize * height as usize * 4];
            let lines = if blitted {
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
                info.bmiHeader.biWidth = width;
                info.bmiHeader.biHeight = -height;
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                GetDIBits(
                    mem_dc,
                    bitmap,
                    0,
                    height as u32,
                    bgra.as_mut_ptr() as *mut c_void,
                    &mut info,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };
            if !previous.is_null() {
                SelectObject(mem_dc, previous);
            }
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            if !mem_dc.is_null() {
                DeleteDC(mem_dc);
            }
            ReleaseDC(null_mut(), screen_dc);
            if lines != height {
                return Err(format!("capture got {lines} of {height} lines"));
            }
            bgra
        };
        Ok(Frame {
            x,
            y,
            width,
            height,
            bgra,
        })
    }

    struct State {
        frame_w: i32,
        frame_h: i32,
        /// Frozen screen, and the same darkened for outside the region.
        bright: HBITMAP,
        dim: HBITMAP,
        drag_start: Option<(i32, i32)>,
        region: Option<Region>,
        /// A too-small drag just happened; show the hint until the
        /// next drag starts.
        hint_small: bool,
        note: HWND,
        send: HWND,
        cancel: HWND,
        /// Some(region, note) on send, None on cancel; `done` ends the
        /// modal loop either way.
        outcome: Option<(Region, String)>,
        done: bool,
    }

    impl State {
        fn state_mut(hwnd: HWND) -> Option<&'static mut State> {
            // SAFETY: GWLP_USERDATA holds the Box<State> pointer set in
            // WM_CREATE; it outlives the window (freed after destroy).
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut State;
            if ptr.is_null() {
                None
            } else {
                Some(unsafe { &mut *ptr })
            }
        }

        fn show_bar(&mut self, hwnd: HWND) {
            let Some(region) = self.region else { return };
            let (x, y) = bar_position(region, self.frame_w, self.frame_h, BAR_W, BAR_H);
            // SAFETY: child handles from WM_CREATE; MoveWindow/ShowWindow
            // take plain geometry.
            unsafe {
                MoveWindow(self.note, x, y, NOTE_W, BAR_H, 1);
                MoveWindow(self.send, x + NOTE_W + BAR_GAP, y, BUTTON_W, BAR_H, 1);
                MoveWindow(
                    self.cancel,
                    x + NOTE_W + BAR_GAP + BUTTON_W + BAR_GAP,
                    y,
                    BUTTON_W,
                    BAR_H,
                    1,
                );
                ShowWindow(self.note, SW_SHOW);
                ShowWindow(self.send, SW_SHOW);
                ShowWindow(self.cancel, SW_SHOW);
                // Focus the note box so typing works immediately; it
                // may stay empty, Enter sends either way.
                SetFocus(self.note);
                InvalidateRect(hwnd, null_mut(), 0);
            }
        }

        fn hide_bar(&mut self) {
            // SAFETY: child handles from WM_CREATE.
            unsafe {
                ShowWindow(self.note, SW_HIDE);
                ShowWindow(self.send, SW_HIDE);
                ShowWindow(self.cancel, SW_HIDE);
            }
        }

        fn finish_send(&mut self) {
            let Some(region) = self.region else { return };
            if region.too_small() {
                return;
            }
            // SAFETY: note is the EDIT child; length then text into a
            // buffer sized for it plus the terminator.
            let note = unsafe {
                let len = GetWindowTextLengthW(self.note);
                if len <= 0 {
                    String::new()
                } else {
                    let mut buf = vec![0u16; len as usize + 1];
                    let got = GetWindowTextW(self.note, buf.as_mut_ptr(), buf.len() as i32);
                    String::from_utf16_lossy(&buf[..got.max(0) as usize])
                }
            };
            self.outcome = Some((region, note));
            self.done = true;
        }

        fn finish_cancel(&mut self) {
            self.outcome = None;
            self.done = true;
        }
    }

    fn dib_from_bgra(width: i32, height: i32, bgra: &[u8], darken: bool) -> HBITMAP {
        // SAFETY: CreateDIBSection with a top-down 32bpp header hands
        // back a bitmap and a writable pixel pointer of width*height*4.
        unsafe {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut bits: *mut c_void = null_mut();
            let bitmap =
                CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                return null_mut();
            }
            let dst = std::slice::from_raw_parts_mut(bits as *mut u8, bgra.len());
            if darken {
                // 45% brightness outside the region: dark enough to
                // read as "not selected", light enough to aim by.
                for (d, s) in dst.iter_mut().zip(bgra.iter()) {
                    *d = (*s as u16 * 45 / 100) as u8;
                }
            } else {
                dst.copy_from_slice(bgra);
            }
            bitmap
        }
    }

    fn paint(hwnd: HWND, state: &State) {
        // SAFETY: BeginPaint/EndPaint bracket the draw; DCs and the pen
        // are created and deleted inside, bitmaps belong to State.
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            if dc.is_null() {
                return;
            }
            let mem = CreateCompatibleDC(dc);
            if !mem.is_null() {
                let previous = SelectObject(mem, state.dim);
                BitBlt(dc, 0, 0, state.frame_w, state.frame_h, mem, 0, 0, SRCCOPY);
                if let Some(region) = state.region {
                    SelectObject(mem, state.bright);
                    BitBlt(
                        dc,
                        region.left,
                        region.top,
                        region.width(),
                        region.height(),
                        mem,
                        region.left,
                        region.top,
                        SRCCOPY,
                    );
                    // Border + size label.
                    let pen = CreatePen(PS_SOLID, 2, 0x00FF_FFFF);
                    let old_pen = SelectObject(mem, pen);
                    let hollow = GetStockObject(5); // HOLLOW_BRUSH
                    let old_brush = SelectObject(dc, hollow);
                    SelectObject(dc, pen);
                    windows_sys::Win32::Graphics::Gdi::Rectangle(
                        dc,
                        region.left,
                        region.top,
                        region.right,
                        region.bottom,
                    );
                    SelectObject(dc, old_brush);
                    SelectObject(mem, old_pen);
                    DeleteObject(pen);
                    let label = wide(&format!("{} × {}", region.width(), region.height()));
                    SetBkMode(dc, TRANSPARENT as i32);
                    SetTextColor(dc, 0x00FF_FFFF);
                    let label_y = if region.top >= 24 {
                        region.top - 22
                    } else {
                        region.bottom + 4
                    };
                    TextOutW(
                        dc,
                        region.left,
                        label_y,
                        label.as_ptr(),
                        (label.len() - 1) as i32,
                    );
                } else {
                    // No selection yet: one line of guidance, centered
                    // near the top so it never hides under the bar.
                    let text = if state.hint_small {
                        "框得太小了，重新拖一块，或按 Esc 取消"
                    } else {
                        "拖拽框选要发给她的区域，Esc 取消"
                    };
                    let label = wide(text);
                    SetBkMode(dc, TRANSPARENT as i32);
                    SetTextColor(dc, 0x00FF_FFFF);
                    TextOutW(
                        dc,
                        (state.frame_w / 2 - 160).max(8),
                        24,
                        label.as_ptr(),
                        (label.len() - 1) as i32,
                    );
                }
                SelectObject(mem, previous);
                DeleteDC(mem);
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn mouse_pos(lparam: LPARAM) -> (i32, i32) {
        // Client coords pack x/y as signed 16-bit halves.
        let x = (lparam & 0xFFFF) as i16 as i32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        (x, y)
    }

    extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: messages arrive on the thread that created the window;
        // State lives in GWLP_USERDATA from WM_CREATE until after
        // DestroyWindow, and child handles are only used while alive.
        unsafe {
            match msg {
                WM_CREATE => {
                    let create = &*(lparam as *const CREATESTRUCTW);
                    let state = create.lpCreateParams as *mut State;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
                    let state = &mut *state;
                    let instance = GetModuleHandleW(null_mut());
                    let font = GetStockObject(17); // DEFAULT_GUI_FONT
                    let make = |class: &str, text: &str, style: u32, id: usize| -> HWND {
                        let child = CreateWindowExW(
                            0,
                            wide(class).as_ptr(),
                            wide(text).as_ptr(),
                            style,
                            0,
                            0,
                            10,
                            10,
                            hwnd,
                            id as HMENU,
                            instance,
                            null_mut(),
                        );
                        if !child.is_null() {
                            SendMessageW(child, 0x0030, font as WPARAM, 1); // WM_SETFONT
                        }
                        child
                    };
                    // ES_AUTOHSCROLL | WS_BORDER = 0x80 | 0x00800000.
                    state.note = make("EDIT", "", WS_CHILD | 0x80 | 0x0080_0000, ID_NOTE);
                    let cue = wide("附一句话（可不填）");
                    SendMessageW(state.note, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
                    state.send = make("BUTTON", "发送给她", WS_CHILD, ID_SEND);
                    state.cancel = make("BUTTON", "取消", WS_CHILD, ID_CANCEL);
                    0
                }
                WM_PAINT => {
                    if let Some(state) = State::state_mut(hwnd) {
                        paint(hwnd, state);
                    }
                    0
                }
                WM_ERASEBKGND => 1,
                WM_SETCURSOR => {
                    let cursor = LoadCursorW(null_mut(), IDC_CROSS);
                    windows_sys::Win32::UI::WindowsAndMessaging::SetCursor(cursor);
                    1
                }
                WM_LBUTTONDOWN => {
                    if let Some(state) = State::state_mut(hwnd) {
                        let (x, y) = mouse_pos(lparam);
                        state.drag_start = Some((x, y));
                        state.region = None;
                        state.hint_small = false;
                        state.hide_bar();
                        SetCapture(hwnd);
                        InvalidateRect(hwnd, null_mut(), 0);
                    }
                    0
                }
                WM_MOUSEMOVE => {
                    if let Some(state) = State::state_mut(hwnd) {
                        if let Some((x0, y0)) = state.drag_start {
                            let (x, y) = mouse_pos(lparam);
                            state.region =
                                Some(region_from_drag(x0, y0, x, y, state.frame_w, state.frame_h));
                            InvalidateRect(hwnd, null_mut(), 0);
                        }
                    }
                    0
                }
                WM_LBUTTONUP => {
                    if let Some(state) = State::state_mut(hwnd) {
                        if GetCapture() == hwnd {
                            ReleaseCapture();
                        }
                        let was_dragging = state.drag_start.take().is_some();
                        if was_dragging {
                            match state.region {
                                Some(region) if !region.too_small() => state.show_bar(hwnd),
                                _ => {
                                    state.region = None;
                                    state.hint_small = true;
                                    InvalidateRect(hwnd, null_mut(), 0);
                                }
                            }
                        }
                    }
                    0
                }
                WM_RBUTTONDOWN => {
                    if let Some(state) = State::state_mut(hwnd) {
                        state.finish_cancel();
                    }
                    0
                }
                WM_KEYDOWN => {
                    if let Some(state) = State::state_mut(hwnd) {
                        if wparam as u16 == VK_ESCAPE {
                            state.finish_cancel();
                        } else if wparam as u16 == VK_RETURN {
                            state.finish_send();
                        }
                    }
                    0
                }
                WM_COMMAND => {
                    let id = wparam & 0xFFFF;
                    if let Some(state) = State::state_mut(hwnd) {
                        if id == ID_SEND {
                            state.finish_send();
                        } else if id == ID_CANCEL {
                            state.finish_cancel();
                        }
                    }
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    /// Show the frozen frame and run the modal selection loop on this
    /// thread. Returns the chosen region and note, or None on cancel.
    pub fn select_region(frame: &Frame) -> Option<(Region, String)> {
        // SAFETY: all Win32 calls below are the standard window-class /
        // create / modal-loop sequence on this thread; State is boxed,
        // handed to the window via lpCreateParams, and reclaimed only
        // after DestroyWindow returns.
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = GetModuleHandleW(null_mut());
            let class_name = wide(CLASS_NAME);
            let mut class: WNDCLASSW = std::mem::zeroed();
            class.style = CS_HREDRAW | CS_VREDRAW;
            class.lpfnWndProc = Some(wnd_proc);
            class.hInstance = instance;
            class.lpszClassName = class_name.as_ptr();
            // Re-registering the same class on later presses fails
            // harmlessly; the first registration stands.
            RegisterClassW(&class);

            let bright = dib_from_bgra(frame.width, frame.height, &frame.bgra, false);
            let dim = dib_from_bgra(frame.width, frame.height, &frame.bgra, true);
            if bright.is_null() || dim.is_null() {
                if !bright.is_null() {
                    DeleteObject(bright);
                }
                if !dim.is_null() {
                    DeleteObject(dim);
                }
                eprintln!("muse-acp: selection layer could not build its bitmaps");
                return None;
            }
            let mut state = Box::new(State {
                frame_w: frame.width,
                frame_h: frame.height,
                bright,
                dim,
                drag_start: None,
                region: None,
                hint_small: false,
                note: null_mut(),
                send: null_mut(),
                cancel: null_mut(),
                outcome: None,
                done: false,
            });
            let title = wide("框选截图");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
                frame.x,
                frame.y,
                frame.width,
                frame.height,
                null_mut(),
                null_mut(),
                instance,
                &mut *state as *mut State as *const c_void,
            );
            if hwnd.is_null() {
                let code = GetLastError();
                eprintln!("muse-acp: selection window failed, error {code}");
                DeleteObject(state.bright);
                DeleteObject(state.dim);
                return None;
            }
            SetForegroundWindow(hwnd);
            let mut msg: MSG = std::mem::zeroed();
            while !state.done {
                let got = GetMessageW(&mut msg, null_mut(), 0, 0);
                if got <= 0 {
                    break;
                }
                // Enter/Esc must work while the note box has focus,
                // where WM_KEYDOWN goes to the EDIT child, not us.
                if msg.message == WM_KEYDOWN {
                    if msg.wParam as u16 == VK_ESCAPE {
                        state.finish_cancel();
                        continue;
                    }
                    if msg.wParam as u16 == VK_RETURN && state.region.is_some() {
                        state.finish_send();
                        continue;
                    }
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let outcome = state.outcome.take();
            DestroyWindow(hwnd);
            // Drain the WM_QUIT DestroyWindow posted so the hotkey
            // loop's next GetMessageW is not ended by it.
            let mut drain: MSG = std::mem::zeroed();
            while windows_sys::Win32::UI::WindowsAndMessaging::PeekMessageW(
                &mut drain,
                null_mut(),
                0,
                0,
                windows_sys::Win32::UI::WindowsAndMessaging::PM_REMOVE,
            ) != 0
            {
                if drain.message != windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    TranslateMessage(&drain);
                    DispatchMessageW(&drain);
                }
            }
            DeleteObject(state.bright);
            DeleteObject(state.dim);
            outcome
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_normalizes_any_direction_and_clamps() {
        let region = region_from_drag(300, 200, 100, 50, 1920, 1080);
        assert_eq!(
            region,
            Region {
                left: 100,
                top: 50,
                right: 300,
                bottom: 200
            }
        );
        let clamped = region_from_drag(-50, -20, 5000, 4000, 1920, 1080);
        assert_eq!((clamped.left, clamped.top), (0, 0));
        assert_eq!((clamped.right, clamped.bottom), (1920, 1080));
    }

    #[test]
    fn tiny_drag_is_too_small() {
        assert!(region_from_drag(10, 10, 14, 40, 800, 600).too_small());
        assert!(region_from_drag(10, 10, 40, 13, 800, 600).too_small());
        assert!(!region_from_drag(10, 10, 60, 60, 800, 600).too_small());
    }

    #[test]
    fn crop_picks_the_region_and_swaps_channels() {
        // 4x3 frame, each pixel BGRA = (x, y, 99, 255).
        let mut bgra = Vec::new();
        for y in 0..3u8 {
            for x in 0..4u8 {
                bgra.extend_from_slice(&[x, y, 99, 255]);
            }
        }
        let region = Region {
            left: 1,
            top: 1,
            right: 3,
            bottom: 3,
        };
        // too_small guards real sends; crop itself is exercised via a
        // region the guard accepts by scaling the frame up instead.
        assert!(crop_bgra_to_rgb(&bgra, 4, 3, region).is_none());
        let mut big = Vec::new();
        for y in 0..16u8 {
            for x in 0..16u8 {
                big.extend_from_slice(&[x, y, 99, 255]);
            }
        }
        let region = Region {
            left: 2,
            top: 3,
            right: 12,
            bottom: 13,
        };
        let rgb = crop_bgra_to_rgb(&big, 16, 16, region).unwrap();
        assert_eq!(rgb.len(), 10 * 10 * 3);
        // First cropped pixel is frame (2,3): RGB = (99, 3, 2).
        assert_eq!(&rgb[..3], &[99, 3, 2]);
        // Last is frame (11,12).
        assert_eq!(&rgb[rgb.len() - 3..], &[99, 12, 11]);
        // Out-of-frame regions refuse rather than panic.
        let outside = Region {
            left: 0,
            top: 0,
            right: 99,
            bottom: 99,
        };
        assert!(crop_bgra_to_rgb(&big, 16, 16, outside).is_none());
    }

    #[test]
    fn note_is_optional_and_quoted_when_present() {
        let bare = selection_prompt("");
        assert!(bare.contains("框选"));
        assert!(!bare.contains("附了一句话"));
        let blank = selection_prompt("   ");
        assert_eq!(bare, blank, "whitespace note sends picture alone");
        let noted = selection_prompt("看这个价格");
        assert!(noted.contains("「看这个价格」"));
        for prompt in [&bare, &noted] {
            assert!(!prompt.contains("系统感知"), "{prompt}");
            assert!(!prompt.contains("behavior:"), "{prompt}");
            assert!(!prompt.contains("隐私"), "{prompt}");
        }
    }

    #[test]
    fn bar_sits_below_then_above_then_clamped() {
        let mid = Region {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        assert_eq!(bar_position(mid, 1920, 1080, 544, 36), (100, 408));
        let low = Region {
            left: 1500,
            top: 800,
            right: 1900,
            bottom: 1060,
        };
        let (x, y) = bar_position(low, 1920, 1080, 544, 36);
        assert_eq!(y, 800 - 8 - 36, "no room below, goes above");
        assert_eq!(x, 1920 - 544, "clamped inside the right edge");
        let full = Region {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let (_, y) = bar_position(full, 1920, 1080, 544, 36);
        assert_eq!(y, 1080 - 36);
    }
}
