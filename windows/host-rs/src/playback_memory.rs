use std::cell::Cell;
use windows::Win32::Foundation::HWND;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, KillTimer, SetTimer, GA_ROOTOWNER,
};

pub(crate) const TIMER: usize = 0x4c57;
const IDLE_MS: u32 = 15_000;
const CHECK_MS: u32 = 500;

#[derive(Default)]
pub(super) struct PlaybackMemory {
    pub(super) audible: Cell<Option<bool>>,
    pub(super) targets: Cell<Option<(bool, bool)>>,
    timer: Cell<Option<HWND>>,
}

impl PlaybackMemory {
    // Only the visible, playing guest needs to notice input. Hidden audio needs no timer.
    pub(super) unsafe fn watch(&self, window: HWND, needed: bool) {
        if needed && self.timer.get().is_none() {
            if SetTimer(window.0, TIMER, CHECK_MS, None) != 0 {
                self.timer.set(Some(window));
            }
        } else if !needed {
            self.stop();
        }
    }

    fn stop(&self) {
        if let Some(window) = self.timer.take() {
            unsafe { KillTimer(window.0, TIMER); }
        }
    }
}

impl Drop for PlaybackMemory {
    fn drop(&mut self) { self.stop(); }
}

pub(super) unsafe fn listening_without_input(window: HWND) -> bool {
    let foreground = GetForegroundWindow();
    if !foreground.is_null() && foreground != window.0 && GetAncestor(foreground, GA_ROOTOWNER) != window.0 {
        return true;
    }
    let mut input = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    if GetLastInputInfo(&mut input) == 0 { return false; }
    let elapsed = GetTickCount().wrapping_sub(input.dwTime);
    // Windows can report a last-input timestamp ahead of this tick. Prefer responsiveness.
    (IDLE_MS..=i32::MAX as u32).contains(&elapsed)
}

pub(super) fn targets(visible: bool, parked: bool, audio: Option<bool>, enabled: bool, idle: bool) -> (bool, bool) {
    let listening = enabled && audio == Some(true);
    let studio_low = !visible || (listening && idle);
    let guest_low = if enabled {
        !visible || parked || (listening && idle)
    } else {
        !visible && audio == Some(false)
    };
    (studio_low, guest_low)
}

#[cfg(test)]
mod tests {
    use super::targets;

    #[test]
    fn listening_budgets_follow_input_surface_and_opt_out() {
        assert_eq!(targets(true, false, Some(true), true, false), (false,false));
        assert_eq!(targets(true, false, Some(true), true, true), (true,true));
        assert_eq!(targets(true, false, Some(false), true, true), (false,false));
        assert_eq!(targets(true, false, None, true, true), (false,false));
        assert_eq!(targets(false, false, Some(true), true, false), (true,true));
        assert_eq!(targets(true, true, Some(true), true, false), (false,true));
        assert_eq!(targets(false, false, Some(true), false, true), (true,false));
        assert_eq!(targets(false, false, Some(false), false, true), (true,true));
        assert_eq!(targets(true, false, Some(true), false, true), (false,false));
    }
}
