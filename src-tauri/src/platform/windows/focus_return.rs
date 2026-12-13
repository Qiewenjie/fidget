//! Keyboard hand-back on Windows when an overlay's last quick message pill
//! closes: back to the window in front at pill-open, or a step aside.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow, SetForegroundWindow,
};

use crate::pill_focus::{hand_back, worth_remembering, HandBack};

use super::super::windows_hand_back::step_aside_target;
use super::window_source::visible_windows;

/// The foreground window when a pill took the keyboard; 0 is none.
static FOREGROUND_BEFORE_PILL: AtomicIsize = AtomicIsize::new(0);

fn owner_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: a plain query; a stale hwnd leaves pid at 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid
}

/// Remember `foreground` before the pill takes the keyboard, unless it is
/// one of Fidget's overlays or none. Chat is remembered, so the close can
/// return to it instead of to the overlay on the other display.
pub fn remember_foreground(foreground: HWND, overlays: &[HWND]) {
    let overlays: Vec<u64> = overlays.iter().map(|hwnd| *hwnd as u64).collect();
    if worth_remembering(foreground as u64, &overlays) {
        FOREGROUND_BEFORE_PILL.store(foreground as isize, Ordering::Relaxed);
    }
}

/// Fidget's own or minimized: no window to step aside to. `visible_windows`
/// already leaves out the cloaked ones.
fn skipped(hwnd: HWND, own_pid: u32) -> bool {
    // SAFETY: a plain query on a window from visible_windows' walk.
    owner_pid(hwnd) == own_pid || unsafe { IsIconic(hwnd) } != 0
}

/// The overlay's last pill closed: give the keyboard back. Main thread.
pub fn hand_back_keyboard(overlay: HWND) -> Result<(), String> {
    // SAFETY: Win32 queries and SetForegroundWindow on window handles;
    // IsWindow vets the remembered one first.
    let (decision, target) = unsafe {
        let holding = GetForegroundWindow() == overlay;
        // Only the hand-back spends the remembered window. A Stay (the user
        // moved on while the last pill closed) leaves it for the next pill to
        // hand to; an unconditional drain stepped aside to nothing on two
        // displays. The gate in `overlay_report_qm_draft` keeps a mid-session
        // close from reaching here, but it only sees reports that arrived: a
        // close that slips past its report-order re-check still lands here,
        // and keeping the pid is what lets the eventual last close restore
        // instead of step aside.
        let previous = if holding {
            FOREGROUND_BEFORE_PILL.swap(0, Ordering::Relaxed)
        } else {
            FOREGROUND_BEFORE_PILL.load(Ordering::Relaxed)
        } as HWND;
        let alive = !previous.is_null() && IsWindow(previous) != 0;
        let decision = hand_back(holding, alive);
        let target = match decision {
            HandBack::Restore => Some(previous),
            HandBack::StepAside => {
                let own_pid = std::process::id();
                let ids: Vec<u64> = visible_windows(false).iter().map(|w| w.id).collect();
                step_aside_target(&ids, |id| skipped(id as HWND, own_pid)).map(|id| id as HWND)
            }
            HandBack::Stay => None,
        };
        (decision, target)
    };
    // SAFETY: target is a live top-level window from the checks above.
    let result = target.map(|hwnd| unsafe { SetForegroundWindow(hwnd) });
    if crate::dev_flags::TRACE_BUBBLE.is_on() {
        eprintln!(
            "{}",
            hand_back_line(decision, target.map(|h| h as usize), result)
        );
    }
    Ok(())
}

/// The trace a scenario waits on after a pill closes.
fn hand_back_line(decision: HandBack, target: Option<usize>, result: Option<i32>) -> String {
    match (target, result) {
        (Some(hwnd), Some(result)) => {
            format!("overlay: hand back {decision:?} to {hwnd:#x} -> {result}")
        }
        _ => format!("overlay: hand back {decision:?} to none"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hand_back_line_names_the_decision_target_and_result() {
        assert_eq!(
            hand_back_line(HandBack::Restore, Some(0x1a2b), Some(1)),
            "overlay: hand back Restore to 0x1a2b -> 1"
        );
        assert_eq!(
            hand_back_line(HandBack::StepAside, None, None),
            "overlay: hand back StepAside to none"
        );
        assert_eq!(
            hand_back_line(HandBack::Stay, None, None),
            "overlay: hand back Stay to none"
        );
    }
}
