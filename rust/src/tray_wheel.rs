use crate::{app, win::instance};
use std::cell::Cell;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    UI::{Shell::*, WindowsAndMessaging::*},
};

pub const MESSAGE: u32 = WM_APP + 13;

thread_local! {
    static TARGET: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

pub struct Listener(HHOOK);

impl Listener {
    pub unsafe fn start(owner: HWND) -> windows::core::Result<Self> {
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), instance(), 0)?;
        TARGET.set(owner);
        Ok(Self(hook))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        TARGET.set(HWND::default());
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}

unsafe extern "system" fn mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && message.0 == WM_MOUSEWHEEL as usize {
        let sample = &*(data.0 as *const MSLLHOOKSTRUCT);
        let owner = TARGET.get();
        if !owner.0.is_null() && sample.flags == 0 {
            let delta = (sample.mouseData >> 16) as i16;
            let point = sample.pt.x as u32 as u64 | ((sample.pt.y as u32 as u64) << 32);
            let _ = PostMessageW(
                owner,
                MESSAGE,
                WPARAM(delta as isize as usize),
                LPARAM(point as isize),
            );
        }
    }
    CallNextHookEx(None, code, message, data)
}

pub unsafe fn over_icon(owner: HWND, position: LPARAM) -> bool {
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: owner,
        guidItem: app::tray_guid(),
        uID: 1,
    };
    Shell_NotifyIconGetRect(&icon).is_ok_and(|bounds| contains(bounds, position.0 as u64))
}

fn contains(bounds: RECT, position: u64) -> bool {
    let x = position as i32;
    let y = (position >> 32) as i32;
    bounds.left <= x && x < bounds.right && bounds.top <= y && y < bounds.bottom
}

#[derive(Default)]
pub struct Steps {
    residual: i32,
    last_ms: Option<u64>,
}

impl Steps {
    pub fn accept(&mut self, over_icon: bool, delta: i16, now_ms: u64) -> i32 {
        if !over_icon {
            *self = Self::default();
            return 0;
        }
        if self
            .last_ms
            .is_none_or(|then| now_ms.saturating_sub(then) > 500)
            || self.residual.signum() != i32::from(delta).signum()
        {
            self.residual = 0;
        }
        self.last_ms = Some(now_ms);
        let units = self.residual + i32::from(delta);
        self.residual = units % 120;
        units / 120
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precision_steps_reset_outside_the_icon_after_a_pause_or_reversal() {
        let mut steps = Steps::default();
        for (inside, delta, ms, expected) in [
            (true, 40, 0, 0),
            (true, 40, 5, 0),
            (true, 40, 10, 1),
            (true, -100, 30, 0),
            (false, -120, 50, 0),
            (true, -20, 60, 0),
            (true, -100, 600, 0),
            (true, 20, 610, 0),
            (true, 100, 615, 1),
            (true, -240, 630, -2),
        ] {
            assert_eq!(steps.accept(inside, delta, ms), expected);
        }
        let bounds = RECT {
            left: -2040,
            top: 1080,
            right: -1990,
            bottom: 1130,
        };
        let inside = (-2000_i32 as u32) as u64 | (1100_u64 << 32);
        let right_edge = (-1990_i32 as u32) as u64 | (1100_u64 << 32);
        assert!(contains(bounds, inside));
        assert!(!contains(bounds, right_edge));
    }
}
