//! WinUI 3 Fluent 2 non-activating brightness OSD overlay.
use crate::{antialias::FluentIcon, theme::Palette, win::*};
use std::{
    mem::size_of,
    time::{Duration, Instant},
};
use windows::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::{
                BeginBufferedPaint, BufferedPaintInit, BufferedPaintUnInit, EndBufferedPaint,
                BPBF_COMPATIBLEBITMAP,
            },
            WindowsAndMessaging::*,
        },
    },
};

const TIMER_CLOSE: usize = 1;
const TIMER_FADE: usize = 2;
const HOLD_MS: u32 = 1350;
const FADE_DURATION: Duration = Duration::from_millis(140);
const FADE_TICK_MS: u32 = 14;
const OSD_ALPHA: u8 = 246;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsdContent {
    pub title: String,
    pub percent: Option<u32>,
    pub detail: String,
}

impl OsdContent {
    pub fn brightness(title: impl Into<String>, percent: u32, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            percent: Some(percent.min(100)),
            detail: detail.into(),
        }
    }

    pub fn message(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            percent: None,
            detail: detail.into(),
        }
    }
}

struct Osd {
    colors: Palette,
    brush: HBRUSH,
    border: HBRUSH,
    title_font: HFONT,
    value_font: HFONT,
    detail_font: HFONT,
    dpi: u32,
    content: OsdContent,
    buffered: bool,
    test_mode: bool,
    fade_started: Option<Instant>,
}

impl Drop for Osd {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.border);
            let _ = DeleteObject(self.title_font);
            let _ = DeleteObject(self.value_font);
            let _ = DeleteObject(self.detail_font);
            if self.buffered {
                let _ = BufferedPaintUnInit();
            }
        }
    }
}

unsafe fn state_mut(hwnd: HWND) -> Option<&'static mut Osd> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Osd).as_mut()
}

unsafe fn apply_chrome(hwnd: HWND, colors: Palette, test_mode: bool) {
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
    let border_color = colors.border;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        (&border_color as *const COLORREF).cast(),
        size_of::<COLORREF>() as u32,
    );
    if !test_mode && crate::theme::system_transparency_enabled() {
        let backdrop = DWMSBT_TRANSIENTWINDOW;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );
    }
}

/// Create or smoothly update an existing OSD in-place without destroy/recreate blink.
pub unsafe fn show_or_update(
    existing: HWND,
    owner: HWND,
    content: OsdContent,
    colors: Palette,
    test_mode: bool,
) -> Result<HWND, String> {
    if !existing.0.is_null() && IsWindow(existing).as_bool() {
        if let Some(osd) = state_mut(existing) {
            let theme_changed = osd.colors != colors;
            osd.content = content;
            osd.fade_started = None;
            let _ = KillTimer(existing, TIMER_FADE);
            if theme_changed {
                let old_brush = std::mem::replace(&mut osd.brush, CreateSolidBrush(colors.surface));
                let old_border =
                    std::mem::replace(&mut osd.border, CreateSolidBrush(colors.border));
                osd.colors = colors;
                let _ = DeleteObject(old_brush);
                let _ = DeleteObject(old_border);
                apply_chrome(existing, colors, test_mode);
            }
            let _ = SetLayeredWindowAttributes(existing, COLORREF(0), OSD_ALPHA, LWA_ALPHA);
            let _ = SetTimer(existing, TIMER_CLOSE, HOLD_MS, None);
            let _ = RedrawWindow(existing, None, None, RDW_INVALIDATE | RDW_UPDATENOW);
            return Ok(existing);
        }
    }

    register("SOGBrightnessOsd", Some(proc), HBRUSH::default())?;
    let area = match crate::panel::test_workarea(test_mode)? {
        Some(work) => work,
        None => {
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err("无法取得亮度提示的显示区域".into());
            }
            info.rcWork
        }
    };
    let title_w = wide(&content.title);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        w!("SOGBrightnessOsd"),
        windows::core::PCWSTR(title_w.as_ptr()),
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
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), OSD_ALPHA, LWA_ALPHA);
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
    let scale = |value: i32| (i64::from(value) * i64::from(dpi) / 96) as i32;
    let width = scale(320).min((area.right - area.left).max(1));
    let height = scale(68).min((area.bottom - area.top).max(1));
    let data = Box::new(Osd {
        colors,
        brush: CreateSolidBrush(colors.surface),
        border: CreateSolidBrush(colors.border),
        title_font: font(scale(13), 600),
        value_font: font(scale(18), 600),
        detail_font: font(scale(11), 400),
        dpi,
        content,
        buffered: BufferedPaintInit().is_ok(),
        test_mode,
        fade_started: None,
    });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
    if let Err(error) = SetWindowPos(
        hwnd,
        None,
        area.left + (area.right - area.left - width) / 2,
        (area.bottom - height - scale(52)).max(area.top),
        width,
        height,
        SWP_NOACTIVATE | SWP_NOZORDER,
    ) {
        close(hwnd);
        return Err(error.to_string());
    }
    apply_chrome(hwnd, colors, test_mode);
    if SetTimer(hwnd, TIMER_CLOSE, HOLD_MS, None) == 0 {
        close(hwnd);
        return Err("无法设置亮度提示的关闭计时器".into());
    }
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    let _ = UpdateWindow(hwnd);
    Ok(hwnd)
}

#[allow(dead_code)]
pub unsafe fn show(
    owner: HWND,
    text: &str,
    colors: Palette,
    test_mode: bool,
) -> Result<HWND, String> {
    show_or_update(
        HWND::default(),
        owner,
        OsdContent::message(text, ""),
        colors,
        test_mode,
    )
}

pub unsafe fn close(hwnd: HWND) {
    if IsWindow(hwnd).as_bool() {
        let _ = DestroyWindow(hwnd);
    }
}

fn fade_alpha(elapsed: Duration) -> u8 {
    let progress = (elapsed.as_secs_f32() / FADE_DURATION.as_secs_f32()).clamp(0.0, 1.0);
    let remaining = 1.0 - progress;
    ((f32::from(OSD_ALPHA) * remaining * remaining).round() as i32).clamp(0, i32::from(OSD_ALPHA))
        as u8
}

unsafe fn paint_osd(dc: HDC, area: RECT, osd: &Osd) {
    let scale = |value: i32| (i64::from(value) * i64::from(osd.dpi) / 96) as i32;
    FillRect(dc, &area, osd.brush);
    let radius = 10.0 * osd.dpi as f32 / 96.0;
    if !crate::antialias::elevated_rounded_rect(
        dc,
        area,
        radius,
        osd.colors.surface,
        osd.colors.border,
        osd.colors.border_elevation,
        osd.colors.dark,
    ) {
        let _ = FrameRect(dc, &area, osd.border);
    }

    let icon_cx = scale(26) as f32;
    let icon_cy = area.bottom as f32 * 0.5;
    let _ = crate::antialias::fluent_icon(
        dc,
        FluentIcon::Sun,
        icon_cx,
        icon_cy,
        scale(20) as f32,
        osd.colors.accent,
        None,
    );

    let left = scale(48);
    if let Some(percent) = osd.content.percent {
        let value_w = scale(54);
        let right_pad = scale(16);
        let track_right = (area.right - right_pad - value_w - scale(10)).max(left + scale(40));
        let track_w = (track_right - left).max(1);

        // Title + optional detail on the top row above the Fluent bar.
        let top_h = scale(18);
        let top_y = scale(13);
        if osd.content.detail.is_empty() {
            label(
                dc,
                rect(left, top_y, track_w, top_h),
                &osd.content.title,
                osd.title_font,
                osd.colors.ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else {
            let detail_w = (track_w / 2).max(scale(60));
            let title_w = (track_w - detail_w - scale(6)).max(scale(40));
            label(
                dc,
                rect(left, top_y, title_w, top_h),
                &osd.content.title,
                osd.title_font,
                osd.colors.ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            label(
                dc,
                rect(left + title_w + scale(6), top_y, detail_w, top_h),
                &osd.content.detail,
                osd.detail_font,
                osd.colors.secondary,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        // Sleek 6dp rounded Fluent 2 progress capsule.
        let bar_h = scale(6).max(4);
        let bar_y = scale(41);
        let bar_rect = rect(left, bar_y, track_w, bar_h);
        let bar_radius = bar_h as f32 * 0.5;
        let _ = crate::antialias::shape(
            dc,
            bar_rect,
            bar_radius,
            Some(osd.colors.track),
            None,
            false,
        );
        if percent > 0 {
            let fill_w = ((i64::from(track_w) * i64::from(percent.min(100)) + 50) / 100) as i32;
            let fill_w = fill_w.max(bar_h).min(track_w);
            let _ = crate::antialias::shape(
                dc,
                rect(left, bar_y, fill_w, bar_h),
                bar_radius,
                Some(osd.colors.accent),
                None,
                false,
            );
        }

        // Bold percentage readout on the right.
        let value_text = format!("{percent}%");
        label(
            dc,
            rect(area.right - right_pad - value_w, 0, value_w, area.bottom),
            &value_text,
            osd.value_font,
            osd.colors.ink,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
    } else {
        let right_pad = scale(18);
        let text_w = (area.right - left - right_pad).max(1);
        if osd.content.detail.is_empty() {
            label(
                dc,
                rect(left, 0, text_w, area.bottom),
                &osd.content.title,
                osd.title_font,
                osd.colors.ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else {
            label(
                dc,
                rect(left, scale(14), text_w, scale(20)),
                &osd.content.title,
                osd.title_font,
                osd.colors.ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            label(
                dc,
                rect(left, scale(36), text_w, scale(18)),
                &osd.content.detail,
                osd.detail_font,
                osd.colors.secondary,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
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
        let _ = KillTimer(hwnd, TIMER_FADE);
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Osd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !raw.is_null() {
            drop(Box::from_raw(raw));
        }
        crate::app::brightness_osd_closed(hwnd);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let Some(osd) = state_mut(hwnd) else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let target = BeginPaint(hwnd, &mut ps);
            let mut area = RECT::default();
            let _ = GetClientRect(hwnd, &mut area);
            let mut mem_dc = HDC::default();
            let handle =
                BeginBufferedPaint(target, &area, BPBF_COMPATIBLEBITMAP, None, &mut mem_dc);
            let dc = if handle == 0 { target } else { mem_dc };
            paint_osd(dc, area, osd);
            if handle != 0 {
                let _ = EndBufferedPaint(handle, true);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_CLOSE => {
            let _ = KillTimer(hwnd, TIMER_CLOSE);
            if osd.test_mode || !animations_enabled() {
                let _ = DestroyWindow(hwnd);
            } else {
                osd.fade_started = Some(Instant::now());
                if SetTimer(hwnd, TIMER_FADE, FADE_TICK_MS, None) == 0 {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_FADE => {
            let Some(started) = osd.fade_started else {
                let _ = KillTimer(hwnd, TIMER_FADE);
                return LRESULT(0);
            };
            let elapsed = started.elapsed();
            if elapsed >= FADE_DURATION {
                let _ = KillTimer(hwnd, TIMER_FADE);
                let _ = DestroyWindow(hwnd);
            } else {
                let alpha = fade_alpha(elapsed);
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_alpha_starts_opaque_and_decays_monotonically_to_zero() {
        let start = fade_alpha(Duration::ZERO);
        let mid = fade_alpha(FADE_DURATION / 2);
        let end = fade_alpha(FADE_DURATION);
        assert_eq!(start, OSD_ALPHA);
        assert!(mid < start && mid > 0);
        assert_eq!(end, 0);
    }

    #[test]
    fn osd_content_clamps_percent_to_100() {
        let content = OsdContent::brightness("亮度", 145, "HDR");
        assert_eq!(content.percent, Some(100));
        assert_eq!(content.title, "亮度");
        assert_eq!(content.detail, "HDR");
    }
}
