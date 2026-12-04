//! Lightweight non-activating brightness status overlay.
use crate::{theme::Palette, win::*};
use std::mem::size_of;
use windows::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::WindowsAndMessaging::*,
    },
};

const TIMER_CLOSE: usize = 1;

struct Osd {
    colors: Palette,
    brush: HBRUSH,
    border: HBRUSH,
    font: HFONT,
    dpi: u32,
    text: String,
}

impl Drop for Osd {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.border);
            let _ = DeleteObject(self.font);
        }
    }
}

unsafe fn state(hwnd: HWND) -> Option<&'static Osd> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Osd).as_ref()
}

pub unsafe fn show(
    owner: HWND,
    text: &str,
    colors: Palette,
    test_mode: bool,
) -> Result<HWND, String> {
    register("SOGBrightnessOsd", Some(proc), HBRUSH::default())?;
    let area = if test_mode {
        crate::panel::test_workarea(true)?.ok_or("缺少隔离测试工作区")?
    } else {
        let mut point = POINT::default();
        GetCursorPos(&mut point).map_err(|e| e.to_string())?;
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("无法取得亮度提示的显示区域".into());
        }
        info.rcWork
    };
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        w!("SOGBrightnessOsd"),
        windows::core::PCWSTR(wide(text).as_ptr()),
        WS_POPUP,
        area.left,
        area.top,
        0,
        0,
        owner,
        None,
        instance(),
        None,
    )
    .map_err(|e| e.to_string())?;
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
    let scale = |value: i32| (i64::from(value) * i64::from(dpi) / 96) as i32;
    let width = scale(360).min((area.right - area.left).max(1));
    let height = scale(72).min((area.bottom - area.top).max(1));
    let data = Box::new(Osd {
        colors,
        brush: CreateSolidBrush(colors.surface),
        border: CreateSolidBrush(colors.border),
        font: font(scale(17), 600),
        dpi,
        text: text.into(),
    });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
    if let Err(error) = SetWindowPos(
        hwnd,
        None,
        area.left + (area.right - area.left - width) / 2,
        (area.bottom - height - scale(48)).max(area.top),
        width,
        height,
        SWP_NOACTIVATE | SWP_NOZORDER,
    ) {
        close(hwnd);
        return Err(error.to_string());
    }
    let dark = BOOL::from(colors.dark);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const BOOL).cast(),
        size_of::<BOOL>() as u32,
    );
    let corner = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
        size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
    );
    if SetTimer(hwnd, TIMER_CLOSE, 1300, None) == 0 {
        close(hwnd);
        return Err("无法设置亮度提示的关闭计时器".into());
    }
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    let _ = UpdateWindow(hwnd);
    Ok(hwnd)
}

pub unsafe fn close(hwnd: HWND) {
    if IsWindow(hwnd).as_bool() {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCDESTROY {
        let _ = KillTimer(hwnd, TIMER_CLOSE);
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Osd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !raw.is_null() {
            drop(Box::from_raw(raw));
        }
        crate::app::brightness_osd_closed(hwnd);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let Some(osd) = state(hwnd) else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut area = RECT::default();
            let _ = GetClientRect(hwnd, &mut area);
            FillRect(dc, &area, osd.brush);
            let radius = 10.0 * osd.dpi as f32 / 96.0;
            if !crate::antialias::shape(
                dc,
                area,
                radius,
                Some(osd.colors.surface),
                Some(osd.colors.border),
                false,
            ) {
                let _ = FrameRect(dc, &area, osd.border);
            }
            let pad = (16i64 * i64::from(osd.dpi) / 96) as i32;
            label(
                dc,
                rect(pad, 0, (area.right - 2 * pad).max(1), area.bottom),
                &osd.text,
                osd.font,
                osd.colors.ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
