//! Turning a Tauri window into a non-activating overlay panel.

use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};
use std::sync::OnceLock;

use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, MessageReceiver, Sel};
use objc2::{msg_send, sel};
use objc2_app_kit::{
    NSFloatingWindowLevel, NSWindowCollectionBehavior, NSWindowLevel, NSWindowSharingType,
    NSWindowStyleMask,
};

/// An `NSPanel` subclass that never becomes main and becomes key only while
/// tao's `focusable` is set, so a sprite click leaves the keyboard where it was
/// but the quick message pill can take it.
fn overlay_panel_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();

    CLASS.get_or_init(|| {
        let superclass = AnyClass::get(c"NSPanel").expect("AppKit always defines NSPanel");
        let mut builder = ClassBuilder::new(c"FidgetOverlayPanel", superclass)
            .expect("the class name is ours and registered once");
        // Tauri's window is tao's `TaoWindow`, an NSWindow plus this BOOL. Where
        // NSWindow's ivars end 8-aligned the BOOL grows the instance, so the swap
        // needs the same ivar to keep sizes equal, and tao still reads it by name.
        builder.add_ivar::<Bool>(c"focusable");

        extern "C" fn refuse(_this: &AnyObject, _sel: Sel) -> Bool {
            Bool::NO
        }

        fn focusable(this: &AnyObject) -> bool {
            let ivar = this.class().instance_variable(c"focusable").unwrap();
            // SAFETY: the class declares `focusable` as a BOOL.
            unsafe { (*ivar.load::<Bool>(this)).as_bool() }
        }

        extern "C" fn can_become_key(this: &AnyObject, _sel: Sel) -> Bool {
            Bool::new(focusable(this))
        }

        /// AppKit runs NSPanel's default after `canBecomeKeyWindow` refuses,
        /// which leaves a closed overlay's web view holding the keyboard.
        /// Skipping it here is what lets a sprite click pass the next key on.
        extern "C" fn become_key(this: &AnyObject, _sel: Sel) {
            if !focusable(this) {
                return;
            }
            let superclass = AnyClass::get(c"NSPanel").expect("AppKit always defines NSPanel");
            // SAFETY: NSPanel implements becomeKeyWindow; no arguments.
            let _: () =
                unsafe { this.send_super_message::<(), ()>(superclass, sel!(becomeKeyWindow), ()) };
        }

        // SAFETY: each selector's argument and return shape matches the
        // function pointer: the two can... methods return BOOL, becomeKeyWindow
        // returns void, and all three take no arguments.
        unsafe {
            builder.add_method(
                sel!(canBecomeKeyWindow),
                can_become_key as extern "C" fn(_, _) -> Bool,
            );
            builder.add_method(sel!(becomeKeyWindow), become_key as extern "C" fn(_, _));
            builder.add_method(
                sel!(canBecomeMainWindow),
                refuse as extern "C" fn(_, _) -> Bool,
            );
        }

        builder.register()
    })
}

/// Whether `window` is an overlay: only `configure_overlay` gives a window
/// this class.
pub(super) fn is_overlay(window: &AnyObject) -> bool {
    std::ptr::eq(window.class(), overlay_panel_class())
}

/// Make the overlay a floating, non-activating panel that follows the user
/// across Spaces and stays out of the application switcher. Capturable by
/// default (ADR-0024); Presence or `FIDGET_CAPTURABLE=0` excludes it.
pub fn configure_overlay(window: &tauri::WebviewWindow) -> Result<(), String> {
    let ptr = window
        .ns_window()
        .map_err(|e| format!("overlay has no native window handle: {e}"))?
        as *mut AnyObject;

    // SAFETY: Tauri hands us a live NSWindow for a window it is still holding.
    let ns_window = unsafe { &*ptr };

    // Re-class to our NSPanel subclass: NSPanel adds no ivars beyond NSWindow,
    // so with tao's ivar mirrored only the method table moves.
    let (from, to) = (ns_window.class(), overlay_panel_class());
    if from.instance_size() != to.instance_size() {
        return Err(format!(
            "cannot re-class {} ({} bytes) as {} ({} bytes)",
            from.name().to_string_lossy(),
            from.instance_size(),
            to.name().to_string_lossy(),
            to.instance_size()
        ));
    }
    // SAFETY: the new class is an NSPanel, hence an NSWindow, of the same size;
    // toolkit messages stay valid.
    unsafe { AnyObject::set_class(ns_window, to) };
    // tao built it focusable; only the pill's focus request turns that on.
    // SAFETY: the class declares `focusable` as a BOOL.
    unsafe {
        *to.instance_variable(c"focusable")
            .unwrap()
            .load_ptr::<Bool>(ns_window) = Bool::NO
    };

    let behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle
        | NSWindowCollectionBehavior::FullScreenAuxiliary;

    // SAFETY: all four are plain AppKit setters on NSWindow/NSPanel, called on
    // the main thread from Tauri's setup hook.
    unsafe {
        let style: NSWindowStyleMask = msg_send![ns_window, styleMask];
        let _: () = msg_send![
            ns_window,
            setStyleMask: style | NSWindowStyleMask::NonactivatingPanel
        ];
        // The style alone still lets a sprite click activate Fidget, and the
        // public way, configuring before the first show, does not stop it. So
        // this private setter stays, guarded.
        let prevents = sel!(_setPreventsActivation:);
        let responds: bool = msg_send![ns_window, respondsToSelector: prevents];
        if responds {
            let _: () = msg_send![ns_window, _setPreventsActivation: Bool::YES];
        }
        let _: () = msg_send![ns_window, setLevel: NSFloatingWindowLevel as NSWindowLevel];
        let _: () = msg_send![ns_window, setCollectionBehavior: behavior];
        let _: () = msg_send![ns_window, setHidesOnDeactivate: false];
        // AppKit warns that an uncapturable window cannot take part in some
        // system services. The overlay uses none of them: it draws a sprite,
        // takes no focus, and prints nothing.
        let _: () = msg_send![ns_window, setSharingType: sharing_type()];
    }

    Ok(())
}

/// Whether this run allows itself to be captured. See `configure_overlay`.
fn sharing_type() -> NSWindowSharingType {
    if crate::dev_flags::CAPTURABLE.is_on() {
        NSWindowSharingType::ReadOnly
    } else {
        NSWindowSharingType::None
    }
}

/// Another app's pid when a pill took the keyboard from it. 0 when the
/// memory is Fidget's own window, or when nothing was remembered.
static FRONT_BEFORE_PILL: AtomicI32 = AtomicI32::new(0);
/// Fidget's own key window number when the pill opened over it; 0 otherwise.
static FRONT_WINDOW_BEFORE_PILL: AtomicIsize = AtomicIsize::new(0);

/// Remember the frontmost app before the pill activates Fidget. Main thread.
pub fn remember_front_app() {
    let workspace = AnyClass::get(c"NSWorkspace").expect("AppKit defines NSWorkspace");
    let application = AnyClass::get(c"NSApplication").expect("AppKit defines NSApplication");
    // SAFETY: plain NSWorkspace / NSApplication / NSRunningApplication getters.
    unsafe {
        let shared: *mut AnyObject = msg_send![workspace, sharedWorkspace];
        let front: *mut AnyObject = msg_send![shared, frontmostApplication];
        if front.is_null() {
            return;
        }
        let pid: i32 = msg_send![front, processIdentifier];
        if pid == std::process::id() as i32 {
            // The pill opened over Fidget's own Chat or Settings. Remember that
            // window, so closing the pill returns the keyboard to it instead of
            // stepping aside from the app the user was already in.
            let app: *mut AnyObject = msg_send![application, sharedApplication];
            let key: *mut AnyObject = msg_send![app, keyWindow];
            if key.is_null() {
                return;
            }
            let key = &*key;
            // Another pill's overlay is already key: keep what the first pill
            // remembered, not the overlay.
            if std::ptr::eq(key.class(), overlay_panel_class()) {
                return;
            }
            let number: isize = msg_send![key, windowNumber];
            FRONT_WINDOW_BEFORE_PILL.store(number, Ordering::Relaxed);
            FRONT_BEFORE_PILL.store(0, Ordering::Relaxed);
        } else {
            FRONT_BEFORE_PILL.store(pid, Ordering::Relaxed);
            FRONT_WINDOW_BEFORE_PILL.store(0, Ordering::Relaxed);
        }
    }
}

/// Whether `remembered` still exists, so a close can tell a hand-back from a
/// step aside. Main thread, on the objects `hand_back_keyboard` just fetched.
unsafe fn front_still_there(
    app: *mut AnyObject,
    running: &AnyClass,
    remembered: crate::pill_focus::RememberedFront,
) -> bool {
    match remembered {
        crate::pill_focus::RememberedFront::None => false,
        crate::pill_focus::RememberedFront::OwnWindow(number) => {
            let window: *mut AnyObject = msg_send![app, windowWithWindowNumber: number];
            !window.is_null()
        }
        crate::pill_focus::RememberedFront::OtherApp(pid) => {
            let previous: *mut AnyObject =
                msg_send![running, runningApplicationWithProcessIdentifier: pid];
            !previous.is_null() && {
                let gone: bool = msg_send![previous, isTerminated];
                !gone
            }
        }
    }
}

/// The last pill on `window` closed: give up key status and hand activation
/// back to the remembered app, unless the user already moved to another
/// window. Main thread.
pub fn hand_back_keyboard(window: &tauri::WebviewWindow) -> Result<(), String> {
    let ns_window = window
        .ns_window()
        .map_err(|e| format!("overlay has no native window handle: {e}"))?
        as *mut AnyObject;
    let application = AnyClass::get(c"NSApplication").expect("AppKit defines NSApplication");
    let running = AnyClass::get(c"NSRunningApplication").expect("AppKit defines it");
    // SAFETY: AppKit getters and one action on live objects, on the main thread.
    unsafe {
        let app: *mut AnyObject = msg_send![application, sharedApplication];
        let active: bool = msg_send![app, isActive];
        let key: *mut AnyObject = msg_send![app, keyWindow];
        let holding = active && (key.is_null() || key == ns_window);
        let pid = FRONT_BEFORE_PILL.load(Ordering::Relaxed);
        let remembered_window = FRONT_WINDOW_BEFORE_PILL.load(Ordering::Relaxed);
        let remembered = crate::pill_focus::remembered_front(pid, remembered_window);
        let alive = front_still_there(app, running, remembered);
        let mut choice = crate::pill_focus::plan_hand_back(holding, remembered, alive);
        // A Stay writes its payload back. A hand-back writes none, so the next
        // close cannot restore a window this one already used.
        let (keep_pid, keep_window) = match crate::pill_focus::remembered_after(choice) {
            Some(crate::pill_focus::RememberedFront::OtherApp(kept)) => (kept, 0),
            Some(crate::pill_focus::RememberedFront::OwnWindow(number)) => (0, number),
            Some(crate::pill_focus::RememberedFront::None) | None => (0, 0),
        };
        FRONT_BEFORE_PILL.store(keep_pid, Ordering::Relaxed);
        FRONT_WINDOW_BEFORE_PILL.store(keep_window, Ordering::Relaxed);
        if let crate::pill_focus::HandBackPlan::RestoreWindow(number) = choice {
            let remembered: *mut AnyObject = msg_send![app, windowWithWindowNumber: number];
            if !remembered.is_null() {
                let _: () =
                    msg_send![remembered, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
                if crate::dev_flags::TRACE_BUBBLE.is_on() {
                    eprintln!("app: hand back window holding={holding} window={number}");
                }
                return Ok(());
            }
            choice = crate::pill_focus::HandBackPlan::StepAside;
        }
        match choice {
            crate::pill_focus::HandBackPlan::Stay(_) => {}
            crate::pill_focus::HandBackPlan::RestoreApp(pid) => {
                let previous: *mut AnyObject =
                    msg_send![running, runningApplicationWithProcessIdentifier: pid];
                if !previous.is_null() {
                    let _: bool = msg_send![previous, activateWithOptions: 0usize];
                }
            }
            // Nothing left to give the keyboard back to. macOS 14 can ignore
            // `deactivate`, so activate the next app in front, and deactivate
            // only when there is none. Hiding would hide the sprite too.
            crate::pill_focus::HandBackPlan::RestoreWindow(_)
            | crate::pill_focus::HandBackPlan::StepAside => {
                let next = crate::pill_focus::next_app_in_front(
                    &app_windows(),
                    std::process::id() as i32,
                    regular_app,
                );
                let target: *mut AnyObject = match next {
                    Some(next) => msg_send![running, runningApplicationWithProcessIdentifier: next],
                    None => std::ptr::null_mut(),
                };
                if target.is_null() {
                    let _: () = msg_send![app, deactivate];
                } else {
                    let _: bool = msg_send![target, activateWithOptions: 0usize];
                }
            }
        }
        if crate::dev_flags::TRACE_BUBBLE.is_on() {
            let decision = match choice {
                crate::pill_focus::HandBackPlan::Stay(_) => crate::pill_focus::HandBack::Stay,
                crate::pill_focus::HandBackPlan::RestoreApp(_) => {
                    crate::pill_focus::HandBack::Restore
                }
                crate::pill_focus::HandBackPlan::RestoreWindow(_)
                | crate::pill_focus::HandBackPlan::StepAside => {
                    crate::pill_focus::HandBack::StepAside
                }
            };
            eprintln!(
                "app: hand back {decision:?} holding={holding} remembered={pid} window={remembered_window} alive={alive}"
            );
        }
    }
    Ok(())
}

/// On-screen windows front to back, each with its owner's pid and layer.
/// No permission needed.
fn app_windows() -> Vec<crate::pill_focus::AppWindow> {
    use objc2_foundation::{ns_string, NSNumber};
    super::window_source::walk_visible(|e| {
        let number = |key| {
            e.objectForKey(key)
                .and_then(|o| o.downcast::<NSNumber>().ok())
                .map(|n| n.as_i64())
        };
        Some(crate::pill_focus::AppWindow {
            pid: number(ns_string!("kCGWindowOwnerPID"))? as i32,
            layer: number(ns_string!("kCGWindowLayer"))?,
        })
    })
}

/// Whether `pid` is a regular app, one with a Dock icon.
fn regular_app(pid: i32) -> bool {
    let running = AnyClass::get(c"NSRunningApplication").expect("AppKit defines it");
    // SAFETY: plain NSRunningApplication getters; 0 is Regular.
    unsafe {
        let owner: *mut AnyObject =
            msg_send![running, runningApplicationWithProcessIdentifier: pid];
        !owner.is_null() && {
            let policy: isize = msg_send![owner, activationPolicy];
            policy == 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape `tao` registers as `TaoWindow`: an NSWindow plus one BOOL.
    fn tao_window_shape() -> &'static AnyClass {
        let superclass = AnyClass::get(c"NSWindow").expect("AppKit always defines NSWindow");
        let mut builder = ClassBuilder::new(c"FidgetTaoWindowShape", superclass)
            .expect("registered once per test binary");
        builder.add_ivar::<Bool>(c"focusable");
        builder.register()
    }

    #[test]
    fn the_panel_keeps_the_tao_window_layout_it_replaces() {
        let tao = tao_window_shape();
        let panel = overlay_panel_class();

        let focusable = panel
            .instance_variable(c"focusable")
            .expect("tao still reads its focusable ivar after the swap");
        let tao_focusable = tao.instance_variable(c"focusable").unwrap();
        assert_eq!(focusable.offset(), tao_focusable.offset());
        assert_eq!(focusable.type_encoding(), tao_focusable.type_encoding());
        assert_eq!(panel.instance_size(), tao.instance_size());
    }

    extern "C" {
        fn class_createInstance(class: &AnyClass, extra: usize) -> *mut AnyObject;
        fn object_dispose(object: *mut AnyObject) -> *mut AnyObject;
    }

    /// The pill takes the keyboard by making the overlay key, so
    /// `canBecomeKeyWindow` must follow tao's ivar. Main stays refused.
    #[test]
    fn the_panel_becomes_key_only_while_focusable() {
        let panel = overlay_panel_class();
        let ivar = panel.instance_variable(c"focusable").unwrap();
        // SAFETY: a bare instance, never initialised; only our two methods and
        // the ivar are touched before it is disposed.
        unsafe {
            let raw = class_createInstance(panel, 0);
            let object = &*raw;
            for focusable in [false, true, false] {
                *ivar.load_ptr::<Bool>(object) = Bool::new(focusable);
                let key: Bool = msg_send![object, canBecomeKeyWindow];
                let main: Bool = msg_send![object, canBecomeMainWindow];
                assert_eq!(key.as_bool(), focusable);
                assert!(!main.as_bool());
            }
            object_dispose(raw);
        }
    }
}
