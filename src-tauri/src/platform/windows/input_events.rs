//! Where a mouse button went down, whether Fidget keeps the press, and a wake
//! for the idle frame loop.
//!
//! Windows picks the window a press goes to at the instant of the press, and
//! the frame loop flips click-through only as often as it reads the cursor. So
//! the hook decides: a press on a Character's art, where the overlay would pass
//! it through, is swallowed with its release and never reaches the window below.
//! A swallowed press never reaches `GetAsyncKeyState`, so the hook's record is
//! the button state for it, and the press is kept for the loop until it reads it.
//!
//! The hook also keeps the cursor at each button-down, the same point XI2 stores
//! for `press_point`: a drag has left the sprite by the time the loop wakes.
//!
//! Motion does not wake the loop. A wake per move would tick for every step
//! of the pointer across the desktop, which is the cost the back-off avoids.
//! The hook returns at once for a move, without taking the lock.
//! Windows removes a hook that runs past its timeout, so the hook only looks
//! up pixels and reads window state, and allocates nothing.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;

use fidget_core::overlay::{AlphaMask, SpriteRect};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL,
};

use super::super::press_origin::{self, PointerEdge, PressRecord};
use super::overlay::press_passes_fidget;
use super::pointer;
use crate::platform::{ButtonsDown, KeptPress};

/// One drawn Character, as the hook hit-tests it.
pub(crate) struct DrawnArt {
    /// Which Character, so a swallowed press reaches it whatever the next
    /// frame draws.
    pub id: Arc<str>,
    pub mask: Arc<AlphaMask>,
    /// Where it is drawn, in points.
    pub rect: SpriteRect,
    pub mirrored: bool,
}

static HOOK: Mutex<Hook> = Mutex::new(Hook::new());
static WAKE: OnceLock<SyncSender<()>> = OnceLock::new();

/// What the hook knows between messages.
struct Hook {
    press: PressRecord,
    art: Vec<DrawnArt>,
    /// Hook pixels over this are points, as for the frame loop's cursor.
    cursor_scale: f64,
    /// A swallowed down whose up is still to come.
    held: ButtonsDown,
    /// A swallowed down the frame loop has not read yet.
    clicked: ButtonsDown,
    /// The latest swallowed press, until the frame loop reads it.
    kept: Option<KeptPress>,
}

/// What the hook does with one message.
struct Heard {
    wake: bool,
    swallow: bool,
}

impl Hook {
    const fn new() -> Self {
        Self {
            press: PressRecord::new(),
            art: Vec::new(),
            cursor_scale: 1.0,
            held: ButtonsDown {
                primary: false,
                secondary: false,
            },
            clicked: ButtonsDown {
                primary: false,
                secondary: false,
            },
            kept: None,
        }
    }

    /// Replace the art, returning the old to be dropped outside the lock.
    fn publish(&mut self, art: Vec<DrawnArt>, cursor_scale: f64) -> Vec<DrawnArt> {
        self.cursor_scale = cursor_scale;
        std::mem::replace(&mut self.art, art)
    }

    /// The Character drawn on the pixel at `at`, rounded to points as the frame
    /// loop rounds the press it hit-tests. The last drawn is on top, as
    /// `press_target` picks.
    fn hit(&self, at: (i32, i32)) -> Option<&DrawnArt> {
        let x = (f64::from(at.0) / self.cursor_scale).round() as i32;
        let y = (f64::from(at.1) / self.cursor_scale).round() as i32;
        self.art
            .iter()
            .rev()
            .find(|art| art.mask.hit(&art.rect, x, y, art.mirrored))
    }

    /// Decide one message at `at`, in screen pixels. `passes_fidget` says no
    /// Fidget window would take the press, and runs only for a press on the art.
    fn hear(
        &mut self,
        edge: PointerEdge,
        at: (i32, i32),
        passes_fidget: impl FnOnce() -> bool,
    ) -> Heard {
        let wake = self.press.observe(edge, at);
        let swallow = match edge {
            PointerEdge::PrimaryDown | PointerEdge::SecondaryDown => {
                let on = self
                    .hit(at)
                    .filter(|_| passes_fidget())
                    .map(|art| Arc::clone(&art.id));
                let ours = on.is_some();
                let (held, clicked) = if edge == PointerEdge::PrimaryDown {
                    (&mut self.held.primary, &mut self.clicked.primary)
                } else {
                    (&mut self.held.secondary, &mut self.clicked.secondary)
                };
                *held = ours;
                *clicked |= ours;
                self.kept = on.map(|on| KeptPress { at, on });
                ours
            }
            PointerEdge::PrimaryUp => std::mem::take(&mut self.held.primary),
            PointerEdge::SecondaryUp => std::mem::take(&mut self.held.secondary),
            PointerEdge::Other => false,
        };
        Heard { wake, swallow }
    }

    /// Whether each button is down: the one place Windows answers it.
    /// `session` is `GetAsyncKeyState`, which sees every press that reached a
    /// window. A press the hook swallowed never reaches it, so the hook's
    /// record answers for that one: held until its release, and a click the
    /// loop has not read yet.
    ///
    /// A hold whose release the hook lost ends when `session` sees the button:
    /// that press went past the hook.
    fn buttons_down(&mut self, session: ButtonsDown) -> ButtonsDown {
        ButtonsDown {
            primary: button_down(
                session.primary,
                &mut self.held.primary,
                &mut self.clicked.primary,
            ),
            secondary: button_down(
                session.secondary,
                &mut self.held.secondary,
                &mut self.clicked.secondary,
            ),
        }
    }
}

/// One button for `Hook::buttons_down`. Consumes the click.
fn button_down(session: bool, held: &mut bool, clicked: &mut bool) -> bool {
    if session {
        *held = false;
    }
    session | *held | std::mem::take(clicked)
}

fn hook() -> std::sync::MutexGuard<'static, Hook> {
    HOOK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Consume the latest recent button-down in `GetCursorPos` screen pixels.
/// A missing, consumed, or expired record falls back to the sampled cursor.
pub fn press_point() -> Option<(i32, i32)> {
    hook().press.at()
}

/// Consume the latest press the hook swallowed. It never expires: no other
/// window saw it, so dropping it would eat the click.
pub(crate) fn kept_press() -> Option<KeptPress> {
    hook().kept.take()
}

/// Hand the hook this turn's drawn art. Held only for the swap: the hook
/// takes the same lock on every message.
pub(crate) fn publish_art(art: Vec<DrawnArt>, cursor_scale: f64) {
    let old = hook().publish(art, cursor_scale);
    drop(old);
}

/// The buttons down this tick. See `Hook::buttons_down`.
pub fn buttons_down() -> ButtonsDown {
    hook().buttons_down(pointer::async_key_state())
}

/// The frame loop could not read the cursor: another desktop has the input
/// (UAC, the lock screen), and a release there never reaches the hook.
pub(crate) fn cursor_lost() {
    hook().held = ButtonsDown::default();
}

/// Listen for button edges. `None` if the hook will not install, and the
/// frame loop keeps the poll it already has.
pub fn spawn_press_listener() -> Option<Receiver<()>> {
    let (wake, woken) = mpsc::sync_channel(1);
    let (ready_tx, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("mouse-hook".to_string())
        .spawn(move || listen(wake, ready_tx))
        .ok()?;
    match ready_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(true) => Some(woken),
        _ => None,
    }
}

fn listen(wake: SyncSender<()>, ready: mpsc::Sender<bool>) {
    // Installed only after the sender is in place, so a press that lands
    // during setup still has somewhere to go.
    let _ = WAKE.set(wake);
    // SAFETY: the proc outlives the hook. It is unhooked before this thread
    // returns, and the process exit unhooks it if we do not get that far.
    // A null module names this executable, which is where the proc lives.
    let hook = unsafe {
        SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(heard),
            GetModuleHandleW(std::ptr::null()),
            0,
        )
    };
    if hook.is_null() {
        eprintln!("overlay: mouse hook did not install");
        let _ = ready.send(false);
        return;
    }
    let _ = ready.send(true);

    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    unsafe { UnhookWindowsHookEx(hook) };
}

/// Low-level mouse hook. Records a button-down, wakes on a button edge, and
/// swallows a press on the art with its release.
unsafe extern "system" fn heard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        // SAFETY: for a low-level mouse hook, `lparam` is a pointer to
        // `MSLLHOOKSTRUCT` for this call.
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        let edge = press_origin::edge_of(wparam as u32);
        if edge == PointerEdge::Other {
            // SAFETY: a null hook handle asks for the next proc.
            return unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) };
        }
        let heard = hook().hear(edge, (info.pt.x, info.pt.y), || {
            press_passes_fidget(info.pt)
        });
        if heard.wake {
            // Full means a wake is already waiting. Disconnected means the
            // frame loop has gone, and the next press still keeps its point.
            if let Some(sender) = WAKE.get() {
                let _ = sender.try_send(());
            }
            crate::doorbell::ring();
        }
        if heard.swallow {
            // Nonzero without the next hook: no window sees this press.
            return 1;
        }
    }
    // SAFETY: a null hook handle asks for the next proc.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use fidget_core::overlay::{AlphaMask, SpriteRect};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
    };

    use super::{DrawnArt, Hook};
    use crate::platform::press_origin::{self, PointerEdge};
    use crate::platform::ButtonsDown;

    /// The diagonal at twice its size, two by two and drawn at top right and
    /// bottom left only, its top-left at `(x, y)` in points.
    fn diagonal(id: &str, x: i32, y: i32, mirrored: bool) -> DrawnArt {
        let png = include_bytes!("../../../../crates/core/tests/fixtures/alpha-2x2.png");
        DrawnArt {
            id: id.into(),
            mask: Arc::new(AlphaMask::from_png(png, 128).expect("the fixture decodes")),
            rect: SpriteRect { x, y, scale: 2 },
            mirrored,
        }
    }

    /// One Character at `(x, y)` in points, with the cursor at `cursor_scale`
    /// pixels a point.
    fn hook_with_art(x: i32, y: i32, mirrored: bool, cursor_scale: f64) -> Hook {
        let mut hook = Hook::new();
        hook.publish(vec![diagonal("pip", x, y, mirrored)], cursor_scale);
        hook
    }

    fn swallows(hook: &mut Hook, edge: PointerEdge, at: (i32, i32)) -> bool {
        hook.hear(edge, at, || true).swallow
    }

    #[test]
    fn a_press_on_the_art_is_swallowed_and_one_beside_it_is_not() {
        let mut hook = hook_with_art(100, 100, false, 1.0);
        assert!(
            swallows(&mut hook, PointerEdge::PrimaryDown, (103, 100)),
            "top right is drawn"
        );
        assert!(swallows(&mut hook, PointerEdge::PrimaryUp, (103, 100)));
        assert!(
            !swallows(&mut hook, PointerEdge::PrimaryDown, (100, 100)),
            "top left is the gap inside the art's box"
        );
        assert!(!swallows(&mut hook, PointerEdge::PrimaryUp, (100, 100)));
        assert!(
            !swallows(&mut hook, PointerEdge::SecondaryDown, (104, 100)),
            "just right of it"
        );
        assert!(
            swallows(&mut hook, PointerEdge::SecondaryDown, (100, 103)),
            "bottom left"
        );
    }

    #[test]
    fn a_mirrored_character_is_hit_where_it_is_drawn() {
        let mut hook = hook_with_art(100, 100, true, 1.0);
        assert!(swallows(&mut hook, PointerEdge::PrimaryDown, (100, 100)));
        assert!(swallows(&mut hook, PointerEdge::PrimaryUp, (100, 100)));
        assert!(!swallows(&mut hook, PointerEdge::PrimaryDown, (103, 100)));
    }

    #[test]
    fn a_press_on_a_scaled_display_left_of_the_primary_is_hit_in_points() {
        // At 150%: the drawn top right covers points -798 and -797, pixels -1197 to -1195.
        let mut hook = hook_with_art(-800, 100, false, 1.5);
        assert!(swallows(&mut hook, PointerEdge::PrimaryDown, (-1196, 151)));
        assert!(swallows(&mut hook, PointerEdge::PrimaryUp, (-1196, 151)));
        assert!(
            swallows(&mut hook, PointerEdge::PrimaryDown, (-1195, 151)),
            "-796.67 points rounds to -797, as the frame loop rounds"
        );
        assert!(swallows(&mut hook, PointerEdge::PrimaryUp, (-1195, 151)));
        assert!(
            !swallows(&mut hook, PointerEdge::PrimaryDown, (-1199, 151)),
            "the gap at top left"
        );
        assert!(
            !swallows(&mut hook, PointerEdge::PrimaryDown, (-797, 101)),
            "the drawn pixel's points read as pixels"
        );
    }

    #[test]
    fn the_release_of_a_swallowed_press_is_swallowed_wherever_it_lands() {
        let mut hook = hook_with_art(100, 100, false, 1.0);
        assert!(swallows(&mut hook, PointerEdge::PrimaryDown, (103, 100)));
        hook.publish(Vec::new(), 1.0);
        assert!(
            swallows(&mut hook, PointerEdge::PrimaryUp, (900, 900)),
            "the Character was dragged away and its art went with it"
        );
        assert!(
            !swallows(&mut hook, PointerEdge::PrimaryUp, (900, 900)),
            "a second release has no press of ours to finish"
        );
    }

    #[test]
    fn nothing_is_swallowed_without_art_or_when_a_window_covers_it() {
        let mut bare = Hook::new();
        assert!(!swallows(&mut bare, PointerEdge::PrimaryDown, (0, 0)));
        assert!(!swallows(&mut bare, PointerEdge::SecondaryDown, (0, 0)));

        let mut hook = hook_with_art(100, 100, false, 1.0);
        assert!(
            !hook
                .hear(PointerEdge::PrimaryDown, (103, 100), || false)
                .swallow,
            "Chat, Settings, another app's window, or the overlay itself takes this press"
        );
        assert!(!swallows(&mut hook, PointerEdge::PrimaryUp, (103, 100)));
    }

    #[test]
    fn motion_is_never_swallowed_and_never_wakes() {
        let mut hook = hook_with_art(100, 100, false, 1.0);
        let heard = hook.hear(PointerEdge::Other, (103, 100), || true);
        assert!(!heard.swallow && !heard.wake);
        assert!(
            hook.hear(PointerEdge::PrimaryDown, (103, 100), || true)
                .wake
        );
    }

    #[test]
    fn a_swallowed_press_is_the_button_state_until_its_release() {
        let up = ButtonsDown::default();
        let mut hook = hook_with_art(100, 100, false, 1.0);
        assert_eq!(hook.buttons_down(up), up);

        swallows(&mut hook, PointerEdge::PrimaryDown, (103, 100));
        let primary = ButtonsDown {
            primary: true,
            secondary: false,
        };
        assert_eq!(hook.buttons_down(up), primary, "held");
        assert_eq!(hook.buttons_down(up), primary, "still held");
        swallows(&mut hook, PointerEdge::PrimaryUp, (103, 100));
        assert_eq!(hook.buttons_down(up), up, "released");

        swallows(&mut hook, PointerEdge::SecondaryDown, (103, 100));
        swallows(&mut hook, PointerEdge::SecondaryUp, (103, 100));
        let secondary = ButtonsDown {
            primary: false,
            secondary: true,
        };
        assert_eq!(
            hook.buttons_down(up),
            secondary,
            "a click between two reads"
        );
        assert_eq!(hook.buttons_down(up), up, "and only once");

        swallows(&mut hook, PointerEdge::PrimaryDown, (100, 100));
        assert_eq!(
            hook.buttons_down(up),
            up,
            "a press that went past is the session's"
        );
    }

    #[test]
    fn a_press_the_session_saw_ends_a_hold_whose_release_never_came() {
        let up = ButtonsDown::default();
        let mut hook = hook_with_art(100, 100, false, 1.0);
        swallows(&mut hook, PointerEdge::PrimaryDown, (103, 100));
        // The hook stopped hearing, and the next press went past it.
        hook.buttons_down(ButtonsDown {
            primary: true,
            secondary: false,
        });
        assert_eq!(hook.buttons_down(up), up);
    }

    #[test]
    fn a_swallowed_press_is_kept_for_the_loop_with_the_character_on_top() {
        let mut hook = Hook::new();
        hook.publish(
            vec![
                diagonal("under", 100, 100, false),
                diagonal("over", 100, 100, false),
            ],
            1.0,
        );
        assert!(swallows(&mut hook, PointerEdge::PrimaryDown, (103, 100)));
        hook.hear(PointerEdge::Other, (500, 500), || true);
        hook.publish(Vec::new(), 1.0);
        let kept = hook.kept.take().expect("motion and new art keep it");
        assert_eq!(kept.at, (103, 100), "where the hook hit-tested it");
        assert_eq!(&*kept.on, "over", "the last drawn is on top");
        assert!(hook.kept.is_none(), "read once");
    }

    #[test]
    fn a_press_that_passes_is_not_mistaken_for_an_earlier_kept_one() {
        let mut hook = hook_with_art(100, 100, false, 1.0);
        swallows(&mut hook, PointerEdge::PrimaryDown, (103, 100));
        swallows(&mut hook, PointerEdge::PrimaryUp, (103, 100));
        assert!(!swallows(&mut hook, PointerEdge::SecondaryDown, (100, 100)));
        assert!(hook.kept.is_none());
    }

    #[test]
    fn the_hook_messages_match_the_press_record() {
        assert_eq!(
            press_origin::edge_of(WM_LBUTTONDOWN),
            PointerEdge::PrimaryDown
        );
        assert_eq!(press_origin::edge_of(WM_LBUTTONUP), PointerEdge::PrimaryUp);
        assert_eq!(
            press_origin::edge_of(WM_RBUTTONDOWN),
            PointerEdge::SecondaryDown
        );
        assert_eq!(
            press_origin::edge_of(WM_RBUTTONUP),
            PointerEdge::SecondaryUp
        );
        assert_eq!(press_origin::edge_of(WM_MOUSEMOVE), PointerEdge::Other);
    }
}
