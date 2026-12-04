//! Short-lived desktop source numbers, with no hardware or input operations.
use crate::{theme::Palette, win::*};
use sog::{config::display_is_selected, native::DisplayInfo};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
};

const TIMER_DISMISS: usize = 1;
const VISIBLE_MS: u32 = 1800;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Marker {
    number: u32,
    bounds: [i32; 4],
}

pub(crate) fn windows_screen_number(source: &str) -> Option<u32> {
    const PREFIX: &str = r"\\.\DISPLAY";
    let (prefix, digits) = source.split_at_checked(PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(PREFIX) || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok().filter(|number| *number != 0)
}

pub(crate) fn plan(
    displays: &[DisplayInfo],
    restrict_id: Option<&str>,
) -> Result<Vec<Marker>, String> {
    let mut markers = BTreeMap::new();
    let included = |display: &DisplayInfo| {
        restrict_id.is_none_or(|id| {
            display.id.eq_ignore_ascii_case(id)
                || display_is_selected(id, Some(std::slice::from_ref(&display.id)))
        })
    };
    for display in displays.iter().filter(|display| included(display)) {
        let number = windows_screen_number(&display.source)
            .ok_or_else(|| format!("无法读取显示源 {} 的屏幕号", display.source))?;
        let bounds = display.rect;
        let [left, top, right, bottom] = bounds;
        if !right.checked_sub(left).is_some_and(|width| width > 0)
            || !bottom.checked_sub(top).is_some_and(|height| height > 0)
        {
            return Err("显示器桌面范围无效".into());
        }
        if displays
            .iter()
            .filter(|other| !included(other))
            .any(|other| {
                let [x1, y1, x2, y2] = other.rect;
                display.source.eq_ignore_ascii_case(&other.source)
                    || (left < x2 && right > x1 && top < y2 && bottom > y1)
            })
        {
            return Err("所选屏幕与其他显示器共用桌面区域，无法单独识别".into());
        }
        if markers
            .insert(number, Marker { number, bounds })
            .is_some_and(|previous: Marker| previous.bounds != bounds)
        {
            return Err("同一个屏幕号对应多个桌面区域，请刷新显示器".into());
        }
    }
    if markers.is_empty() {
        return Err("没有可识别的已连接显示器".into());
    }
    Ok(markers.into_values().collect())
}

impl Marker {
    fn center(&self) -> (i32, i32) {
        let [left, top, right, bottom] = self.bounds;
        (left + (right - left) / 2, top + (bottom - top) / 2)
    }

    fn placement(&self, dpi: u32) -> RECT {
        let (x, y) = self.center();
        let [left, top, right, bottom] = self.bounds;
        let width = scale(152, dpi).min(right - left);
        let height = scale(92, dpi).min(bottom - top);
        rect(x - width / 2, y - height / 2, width, height)
    }
}

fn scale(dip: i32, dpi: u32) -> i32 {
    (i64::from(dip) * i64::from(dpi) / 96) as i32
}

#[derive(Default)]
pub(crate) struct Windows(Vec<Rc<Cell<HWND>>>);

pub(crate) fn close(windows: Windows) {
    drop(windows);
}

impl Drop for Windows {
    fn drop(&mut self) {
        for handle in &self.0 {
            let hwnd = handle.get();
            if !hwnd.0.is_null() {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

struct Badge {
    handle: Rc<Cell<HWND>>,
    colors: Palette,
    brush: HBRUSH,
    font: HFONT,
    text: String,
}

impl Drop for Badge {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.font);
        }
    }
}

pub(crate) unsafe fn show(
    owner: HWND,
    markers: &[Marker],
    colors: Palette,
) -> Result<Windows, String> {
    register("SOGDisplayIdentity", Some(proc), HBRUSH::default())?;
    let mut windows = Windows::default();
    for marker in markers {
        let (x, y) = marker.center();
        let caption = wide(&format!("屏幕 {}", marker.number));
        // Create invisibly on the destination monitor to obtain that monitor's DPI.
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            w!("SOGDisplayIdentity"),
            PCWSTR(caption.as_ptr()),
            WS_POPUP,
            x,
            y,
            1,
            1,
            owner,
            None,
            instance(),
            None,
        )
        .map_err(|error| error.to_string())?;
        let handle = Rc::new(Cell::new(hwnd));
        windows.0.push(Rc::clone(&handle));
        let dpi = GetDpiForWindow(hwnd).max(96);
        let bounds = marker.placement(dpi);
        let data = Box::new(Badge {
            handle,
            colors,
            brush: CreateSolidBrush(colors.surface),
            font: font(scale(56, dpi), 600),
            text: marker.number.to_string(),
        });
        if data.brush.0.is_null() || data.font.0.is_null() {
            return Err("无法初始化屏幕号提示的绘制资源".into());
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
            .map_err(|error| error.to_string())?;
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            SWP_NOACTIVATE,
        )
        .map_err(|error| error.to_string())?;
        if SetTimer(hwnd, TIMER_DISMISS, VISIBLE_MS, None) == 0 {
            return Err("无法设置屏幕号提示的关闭计时器".into());
        }
    }
    for handle in &windows.0 {
        let hwnd = handle.get();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(hwnd);
    }
    Ok(windows)
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCDESTROY {
        let _ = KillTimer(hwnd, TIMER_DISMISS);
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Badge;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !raw.is_null() {
            let boxed = Box::from_raw(raw);
            boxed.handle.set(HWND::default());
            drop(boxed);
        }
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    if message == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    let Some(badge) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Badge).as_ref() else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut painting = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut painting);
            let mut bounds = RECT::default();
            let _ = GetClientRect(hwnd, &mut bounds);
            FillRect(dc, &bounds, badge.brush);
            label(
                dc,
                bounds,
                &badge.text,
                badge.font,
                badge.colors.ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            let _ = EndPaint(hwnd, &painting);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_DISMISS => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(id: &str, source: &str, rect: [i32; 4]) -> DisplayInfo {
        DisplayInfo {
            id: id.into(),
            name: "同型号".into(),
            source: source.into(),
            internal: false,
            rect,
        }
    }

    #[test]
    fn numbering_uses_the_numeric_source_suffix_and_ignores_enumeration_order() {
        assert_eq!(windows_screen_number(r"\\.\display10"), Some(10));
        for invalid in [r"\\.\DISPLAY0", r"\\.\DISPLAY+4", "DISPLAY1", "某某显示器"] {
            assert_eq!(windows_screen_number(invalid), None);
        }
        let left = display("type-c", r"\\.\DISPLAY2", [-1600, -220, 0, 900]);
        let right = display("hdmi", r"\\.\DISPLAY10", [0, 0, 1920, 1080]);
        let first = plan(&[right.clone(), left.clone()], None).unwrap();
        let second = plan(&[left, right], None).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            first.iter().map(|marker| marker.number).collect::<Vec<_>>(),
            [2, 10]
        );
    }

    #[test]
    fn restriction_keeps_only_the_exact_target_and_rejects_shared_regions() {
        let type_c = display("type-c-full-id", r"\\.\DISPLAY2", [-1600, -220, 0, 900]);
        let hdmi = display("hdmi-full-id", r"\\.\DISPLAY10", [0, 0, 1920, 1080]);
        let independent = [type_c.clone(), hdmi.clone()];
        assert_eq!(plan(&independent, Some("TYPE-C-FULL-ID")).unwrap().len(), 1);
        assert!(plan(&independent, Some("type-c")).is_err());
        let mirrored = [
            type_c.clone(),
            display(&hdmi.id, r"\\.\display2", type_c.rect),
        ];
        assert_eq!(plan(&mirrored, None).unwrap().len(), 1);
        assert!(plan(&mirrored, Some(&type_c.id)).is_err());
        let overlap = [
            type_c.clone(),
            display(&hdmi.id, &hdmi.source, [-5, 0, 1920, 1080]),
        ];
        assert!(plan(&overlap, Some(&type_c.id)).is_err());
    }

    #[test]
    fn badge_bounds_stay_inside_the_desktop_source_at_mixed_dpi() {
        let displays = [
            display("left", r"\\.\DISPLAY2", [-1600, -220, 0, 900]),
            display("right", r"\\.\DISPLAY10", [0, 0, 520, 140]),
        ];
        let markers = plan(&displays, None).unwrap();
        for (marker, dpi) in markers.iter().zip([96, 192]) {
            let area = marker.placement(dpi);
            let [left, top, right, bottom] = marker.bounds;
            assert!(area.left >= left && area.top >= top);
            assert!(area.right <= right && area.bottom <= bottom);
            assert!(area.right > area.left && area.bottom > area.top);
        }
    }
}
