use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::AdjustWindowRectExForDpi, WindowsAndMessaging::*},
    },
};

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
pub fn instance() -> HINSTANCE {
    unsafe { HINSTANCE(GetModuleHandleW(PCWSTR::null()).expect("process module").0) }
}
pub fn text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }
}
pub unsafe fn animations_enabled() -> bool {
    let mut enabled = BOOL(1);
    let _ = SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        Some((&mut enabled as *mut BOOL).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    enabled.as_bool()
}
pub fn set_text(hwnd: HWND, value: &str) {
    // WM_SETTEXT resets native EDIT selection/caret even for identical text.
    if text(hwnd) == value {
        return;
    }
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide(value).as_ptr()));
    }
}
pub fn icon(px: i32) -> HICON {
    unsafe {
        LoadImageW(
            instance(),
            // MAKEINTRESOURCEW(1): an integer resource ID, never dereferenced.
            PCWSTR(std::ptr::without_provenance(1)),
            IMAGE_ICON,
            px,
            px,
            LR_SHARED,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default())
    }
}
pub unsafe fn register(name: &str, proc: WNDPROC, background: HBRUSH) -> Result<(), String> {
    let class_name = wide(name);
    let wc = WNDCLASSW {
        lpfnWndProc: proc,
        hInstance: instance(),
        hIcon: icon(32),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: background,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err(windows::core::Error::from_win32().to_string());
    }
    Ok(())
}
pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// 将期望的客户区尺寸换算为带标题栏和边框的窗口尺寸。
///
/// 编辑器的控件坐标按客户区布局；直接把客户区宽高传给
/// `CreateWindowExW` 会把非客户区也算进尺寸，导致右侧控件和底部按钮
/// 被裁剪。所有带标题栏的原生编辑器共用这一个换算，避免各自补不同的
/// 魔法数。
pub fn window_outer_size(
    client_width: i32,
    client_height: i32,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    dpi: u32,
) -> (i32, i32) {
    let mut area = RECT {
        left: 0,
        top: 0,
        right: client_width,
        bottom: client_height,
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut area, style, false, ex_style, dpi);
    }
    (area.right - area.left, area.bottom - area.top)
}

pub fn fit_window_size(
    preferred: (i32, i32),
    minimum: (i32, i32),
    work: RECT,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    dpi: u32,
) -> Option<(i32, i32)> {
    let frame = window_outer_size(0, 0, style, ex_style, dpi);
    let available = (
        work.right - work.left - frame.0,
        work.bottom - work.top - frame.1,
    );
    if available.0 < minimum.0 || available.1 < minimum.1 {
        return None;
    }
    // 小屏先压缩窗口外留白，再压缩表单留白，最下方字段和页脚始终完整。
    let margin = ((i64::from(dpi) * 24 / 96) as i32)
        .min(available.0 - minimum.0)
        .min(available.1 - minimum.1);
    Some((
        preferred.0.min(available.0 - margin) + frame.0,
        preferred.1.min(available.1 - margin) + frame.1,
    ))
}

pub unsafe fn window_work_area(owner: HWND) -> Result<RECT, String> {
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(
        MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST),
        &mut monitor,
    )
    .as_bool()
    {
        return Err("无法取得窗口所在显示器的工作区".into());
    }
    Ok(monitor.rcWork)
}

pub struct WindowRedrawBatch {
    hwnd: HWND,
    resume: bool,
}

impl WindowRedrawBatch {
    pub unsafe fn new(hwnd: HWND) -> Self {
        // WM_SETREDRAW(TRUE) 会显示隐藏窗口；嵌套更新也只能由最外层恢复。
        let resume = IsWindowVisible(hwnd).as_bool();
        if resume {
            SendMessageW(hwnd, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        }
        Self { hwnd, resume }
    }
}

impl Drop for WindowRedrawBatch {
    fn drop(&mut self) {
        if self.resume {
            unsafe {
                SendMessageW(self.hwnd, WM_SETREDRAW, WPARAM(1), LPARAM(0));
                let _ = RedrawWindow(
                    self.hwnd,
                    None,
                    None,
                    RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
            }
        }
    }
}

/// 将 Trackbar 客户区的点击位置转换为数值。
///
/// `TBM_GETCHANNELRECT` 的左右边界就是原生 Trackbar 的滑块中心端点。
/// 两个入口都使用这个换算，确保自绘轨道与点击命中使用同一组端点。
pub fn trackbar_click_value(x: i32, channel: RECT, thumb: RECT, min: i32, max: i32) -> Option<i32> {
    if x >= thumb.left && x < thumb.right {
        return None;
    }
    let (left, right) = (channel.left, channel.right);
    if right <= left {
        return None;
    }
    let span = right - left;
    let range = max.saturating_sub(min);
    if span <= 0 || range <= 0 {
        return Some(min);
    }
    let distance = (x - left).clamp(0, span);
    Some(
        min + ((i64::from(distance) * i64::from(range) + i64::from(span / 2)) / i64::from(span))
            as i32,
    )
}

pub fn signed_lparam_x(value: LPARAM) -> i32 {
    (value.0 as u32 as u16 as i16) as i32
}

pub unsafe fn label(
    dc: HDC,
    area: RECT,
    text: &str,
    font: HFONT,
    color: COLORREF,
    flags: DRAW_TEXT_FORMAT,
) {
    if text.is_empty() {
        return;
    }
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, color);
    let mut s: Vec<u16> = text.encode_utf16().collect();
    let mut area = area;
    DrawTextW(dc, &mut s, &mut area, flags | DT_NOPREFIX);
    SelectObject(dc, old);
}
pub unsafe fn font(px: i32, weight: i32) -> HFONT {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    if SystemParametersInfoW(
        SPI_GETNONCLIENTMETRICS,
        metrics.cbSize,
        Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
    .is_ok()
    {
        let mut face = metrics.lfMessageFont;
        face.lfHeight = -px;
        face.lfWidth = 0;
        face.lfWeight = weight;
        face.lfQuality = CLEARTYPE_QUALITY;
        return CreateFontIndirectW(&face);
    }
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        w!("Microsoft YaHei UI"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trackbar_click_maps_center_endpoints_to_range() {
        let channel = rect(10, 0, 180, 8);
        let thumb = rect(-100, 0, 20, 20);
        assert_eq!(trackbar_click_value(10, channel, thumb, 0, 100), Some(0));
        assert_eq!(trackbar_click_value(100, channel, thumb, 0, 100), Some(50));
        assert_eq!(trackbar_click_value(190, channel, thumb, 0, 100), Some(100));
    }

    #[test]
    fn trackbar_click_clamps_outside_and_ignores_thumb() {
        let channel = rect(10, 0, 180, 8);
        let thumb = rect(90, 0, 20, 20);
        assert_eq!(trackbar_click_value(0, channel, thumb, 0, 100), Some(0));
        assert_eq!(trackbar_click_value(300, channel, thumb, 0, 100), Some(100));
        assert_eq!(trackbar_click_value(95, channel, thumb, 0, 100), None);
    }
}
