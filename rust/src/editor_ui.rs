//! Shared Fluent/Classic card chrome, owner-drawn list rows, and custom-drawn button styling for native editors.
use crate::{antialias, theme::Palette, win::*};
use sog::{
    config::InterfaceStyle,
    i18n::{tr, Locale},
};
use std::mem::size_of;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::*,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
            Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

const EDIT_SUBCLASS_ID: usize = 0x534F_4745;
const LISTBOX_SUBCLASS_ID: usize = 0x534F_474C;

#[derive(Clone, Copy)]
struct EditStyle {
    palette: Palette,
    dpi: u32,
    font: HFONT,
    on_card: bool,
}

struct ListboxStyle {
    palette: Palette,
    dpi: u32,
    on_card: bool,
    empty_text: String,
    empty_font: HFONT,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Danger,
    Checkbox,
    PillToggle,
}

pub(crate) struct ListRow<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub badge: Option<(&'a str, bool)>,
}

pub(crate) struct SectionHeader<'a> {
    pub area: RECT,
    pub title: &'a str,
    pub icon: Option<antialias::FluentIcon>,
}

pub(crate) fn scale(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi) + 48) / 96) as i32
}

pub(crate) fn footer_bg(palette: Palette) -> COLORREF {
    if palette.style == InterfaceStyle::Fluent {
        palette.footer_bg
    } else {
        palette.bg
    }
}

pub(crate) fn edit_bg(palette: Palette) -> COLORREF {
    if palette.style == InterfaceStyle::Fluent {
        palette.control
    } else {
        palette.surface
    }
}

/// Resolve a clean, human-friendly display label without empty segments or dangling separators.
pub(crate) fn display_friendly_name(
    raw_name: &str,
    source: &str,
    internal: bool,
    custom_name: Option<&str>,
    locale: Locale,
) -> String {
    fn clean(value: &str) -> Option<&str> {
        let trimmed = value
            .trim()
            .trim_matches(|c: char| c.is_whitespace() || c == '·');
        (!trimmed.is_empty()).then_some(trimmed)
    }
    let base = custom_name
        .and_then(clean)
        .or_else(|| clean(raw_name))
        .unwrap_or_else(|| {
            if internal {
                tr(locale, "内置显示器", "Built-in Display")
            } else {
                tr(locale, "显示器", "Display")
            }
        });
    let short_source = source
        .rsplit('\\')
        .next()
        .unwrap_or(source)
        .trim()
        .trim_matches(|c: char| c.is_whitespace() || c == '·');
    if !short_source.is_empty()
        && !base
            .to_ascii_lowercase()
            .contains(&short_source.to_ascii_lowercase())
    {
        format!("{base} · {short_source}")
    } else {
        base.to_owned()
    }
}

fn blend(fg: COLORREF, bg: COLORREF, alpha_num: u32, alpha_den: u32) -> COLORREF {
    let mix = |a: u32, b: u32| -> u8 {
        ((a * alpha_num + b * (alpha_den - alpha_num) + alpha_den / 2) / alpha_den).min(255) as u8
    };
    let r = mix(fg.0 & 0xff, bg.0 & 0xff);
    let g = mix((fg.0 >> 8) & 0xff, (bg.0 >> 8) & 0xff);
    let b = mix((fg.0 >> 16) & 0xff, (bg.0 >> 16) & 0xff);
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

pub(crate) unsafe fn restore_owner(owner: HWND, focus: HWND, activate: bool) {
    if owner.0.is_null() || !IsWindow(owner).as_bool() {
        return;
    }
    let _ = EnableWindow(owner, true);
    if activate && IsWindowVisible(owner).as_bool() {
        let _ = SetForegroundWindow(owner);
    }
    if (activate || GetForegroundWindow() == owner)
        && !focus.0.is_null()
        && IsChild(owner, focus).as_bool()
        && IsWindowVisible(focus).as_bool()
        && IsWindowEnabled(focus).as_bool()
    {
        let _ = SetFocus(focus);
    }
    if IsWindowVisible(owner).as_bool() {
        let _ = RedrawWindow(
            owner,
            None,
            None,
            RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
        );
    }
}

pub(crate) unsafe fn apply_chrome(hwnd: HWND, palette: Palette) {
    let dark = BOOL::from(palette.dark);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const BOOL).cast(),
        size_of::<BOOL>() as u32,
    );
    if palette.style == InterfaceStyle::Fluent {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let border = palette.line;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border as *const COLORREF).cast(),
            size_of::<COLORREF>() as u32,
        );
    }
}

pub(crate) unsafe fn set_edit_padding(edit: HWND, dpi: u32) {
    let margin = scale(8, dpi).clamp(4, 20) as usize;
    SendMessageW(
        edit,
        EM_SETMARGINS,
        WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
        LPARAM(((margin << 16) | margin) as isize),
    );
}

/// Subclass a single-line native `EDIT` control so text is vertically centered
/// inside its box via `WM_NCCALCSIZE` and framed with a themed rounded border
/// in `WM_NCPAINT`. Safe to call again on layout or DPI/theme updates.
pub(crate) unsafe fn style_edit(
    edit: HWND,
    palette: Palette,
    dpi: u32,
    font: HFONT,
    on_card: bool,
) {
    if edit.0.is_null() || !IsWindow(edit).as_bool() {
        return;
    }
    let next = EditStyle {
        palette,
        dpi,
        font,
        on_card,
    };
    let mut existing = 0usize;
    if GetWindowSubclass(
        edit,
        Some(edit_subclass_proc),
        EDIT_SUBCLASS_ID,
        Some(&mut existing),
    )
    .as_bool()
        && existing != 0
    {
        *(existing as *mut EditStyle) = next;
    } else {
        let raw = Box::into_raw(Box::new(next)) as usize;
        if !SetWindowSubclass(edit, Some(edit_subclass_proc), EDIT_SUBCLASS_ID, raw).as_bool() {
            drop(Box::from_raw(raw as *mut EditStyle));
            set_edit_padding(edit, dpi);
            return;
        }
    }
    // Strip native WS_BORDER / WS_EX_CLIENTEDGE and UxTheme border chrome so
    // only our single antialiased rounded border is painted in WM_NCPAINT.
    let cur_style = GetWindowLongW(edit, GWL_STYLE);
    if cur_style & WS_BORDER.0 as i32 != 0 {
        SetWindowLongW(edit, GWL_STYLE, cur_style & !(WS_BORDER.0 as i32));
    }
    let cur_ex = GetWindowLongW(edit, GWL_EXSTYLE);
    if cur_ex & WS_EX_CLIENTEDGE.0 as i32 != 0 {
        SetWindowLongW(edit, GWL_EXSTYLE, cur_ex & !(WS_EX_CLIENTEDGE.0 as i32));
    }
    let _ = SetWindowTheme(edit, w!(""), w!(""));
    // Horizontal padding is provided by WM_NCCALCSIZE, so clear EM_SETMARGINS.
    SendMessageW(
        edit,
        EM_SETMARGINS,
        WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
        LPARAM(0),
    );
    let _ = SetWindowPos(
        edit,
        None,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    );
}

unsafe fn paint_edit_nc(hwnd: HWND, dc: HDC, style: EditStyle) {
    let mut wr = RECT::default();
    let mut cr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_err() || GetClientRect(hwnd, &mut cr).is_err() {
        return;
    }
    let w = (wr.right - wr.left).max(1);
    let h = (wr.bottom - wr.top).max(1);
    let mut origin = POINT::default();
    let _ = ClientToScreen(hwnd, &mut origin);
    let cx = origin.x - wr.left;
    let cy = origin.y - wr.top;
    let saved = SaveDC(dc);
    ExcludeClipRect(dc, cx, cy, cx + cr.right, cy + cr.bottom);
    let enabled = IsWindowEnabled(hwnd).as_bool();
    let focused = GetFocus() == hwnd;
    let outer_bg = if style.on_card {
        style.palette.surface
    } else {
        style.palette.bg
    };
    let fluent = style.palette.style == InterfaceStyle::Fluent;
    let inner_bg = if enabled {
        if fluent {
            style.palette.control
        } else {
            style.palette.surface
        }
    } else if style.on_card {
        style.palette.surface
    } else {
        style.palette.bg
    };
    let border = if !enabled {
        style.palette.line
    } else if focused && !fluent {
        style.palette.accent
    } else {
        style.palette.border
    };
    let full = rect(0, 0, w, h);
    fill(dc, full, outer_bg);
    if fluent {
        let bottom_line = if !enabled {
            style.palette.line
        } else if focused {
            style.palette.accent
        } else {
            style.palette.input_bottom
        };
        if !antialias::textbox_frame(
            dc,
            full,
            scale(4, style.dpi) as f32,
            inner_bg,
            border,
            bottom_line,
            focused && enabled,
            style.dpi,
        ) {
            rounded_rect(dc, full, scale(4, style.dpi) as f32, inner_bg, Some(border));
        }
    } else {
        rounded_rect(dc, full, scale(3, style.dpi) as f32, inner_bg, Some(border));
    }
    let _ = RestoreDC(dc, saved);
}

unsafe fn edit_text_height(font: HFONT, dpi: u32) -> i32 {
    let fallback = scale(18, dpi).max(12);
    if font.0.is_null() {
        return fallback;
    }
    let dc = CreateCompatibleDC(None);
    if dc.0.is_null() {
        return fallback;
    }
    let prev = SelectObject(dc, font);
    let mut tm = TEXTMETRICW::default();
    let ok = GetTextMetricsW(dc, &mut tm).as_bool();
    SelectObject(dc, prev);
    let _ = DeleteDC(dc);
    if ok && tm.tmHeight > 0 {
        tm.tmHeight
    } else {
        fallback
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(edit_subclass_proc), subclass_id);
        if ref_data != 0 {
            drop(Box::from_raw(ref_data as *mut EditStyle));
        }
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }
    let Some(style) = (ref_data as *const EditStyle).as_ref().copied() else {
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_NCCALCSIZE => {
            let area = if wparam.0 != 0 {
                &mut (*(lparam.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0]
            } else {
                &mut *(lparam.0 as *mut RECT)
            };
            let total_w = area.right - area.left;
            let total_h = area.bottom - area.top;
            let win_style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let multiline = win_style & ES_MULTILINE as u32 != 0;
            let centered = win_style & ES_CENTER as u32 != 0;
            let pad_x = if centered {
                scale(4, style.dpi).clamp(2, 10)
            } else {
                scale(8, style.dpi).clamp(4, 16)
            }
            .min(((total_w - 4) / 2).max(1));
            let (pad_top, pad_bottom) = if multiline {
                let v = scale(5, style.dpi).clamp(2, 10);
                (v, v)
            } else {
                let text_h = edit_text_height(style.font, style.dpi);
                let top = ((total_h - text_h) / 2).max(2);
                let bottom = (total_h - text_h - top).max(2);
                (top, bottom)
            };
            if total_h > pad_top + pad_bottom + 2 && total_w > pad_x * 2 + 2 {
                area.left += pad_x;
                area.right -= pad_x;
                area.top += pad_top;
                area.bottom -= pad_bottom;
            }
            LRESULT(0)
        }
        WM_NCPAINT => {
            let dc = GetWindowDC(hwnd);
            if !dc.0.is_null() {
                paint_edit_nc(hwnd, dc, style);
                let _ = ReleaseDC(hwnd, dc);
            }
            LRESULT(0)
        }
        WM_PRINT => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            if lparam.0 as u32 & PRF_NONCLIENT as u32 != 0 {
                let dc = HDC(wparam.0 as *mut _);
                if !dc.0.is_null() {
                    paint_edit_nc(hwnd, dc, style);
                }
            }
            res
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            let _ = RedrawWindow(hwnd, None, None, RDW_FRAME | RDW_INVALIDATE | RDW_UPDATENOW);
            res
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

pub(crate) unsafe fn style_combo(combo: HWND, palette: Palette) {
    if combo.0.is_null() || !IsWindow(combo).as_bool() {
        return;
    }
    let theme = if palette.dark {
        w!("DarkMode_CFD")
    } else {
        w!("Explorer")
    };
    let _ = SetWindowTheme(combo, theme, PCWSTR::null());
}

pub(crate) unsafe fn set_combo_height(combo: HWND, total_h: i32) {
    if combo.0.is_null() || !IsWindow(combo).as_bool() {
        return;
    }
    // CB_SETITEMHEIGHT with wParam = -1 sets the selection field height (total height minus ~6px border).
    SendMessageW(
        combo,
        CB_SETITEMHEIGHT,
        WPARAM(usize::MAX),
        LPARAM((total_h - 6).max(16) as isize),
    );
}

/// Strip sharp Win32 borders from a `LISTBOX`, apply themed scrollbars, and
/// subclass non-client painting to draw a Fluent rounded card-matched frame.
pub(crate) unsafe fn style_listbox(listbox: HWND, palette: Palette, dpi: u32, on_card: bool) {
    if listbox.0.is_null() || !IsWindow(listbox).as_bool() {
        return;
    }
    let mut existing = 0usize;
    if GetWindowSubclass(
        listbox,
        Some(listbox_subclass_proc),
        LISTBOX_SUBCLASS_ID,
        Some(&mut existing),
    )
    .as_bool()
        && existing != 0
    {
        let current = &mut *(existing as *mut ListboxStyle);
        current.palette = palette;
        current.dpi = dpi;
        current.on_card = on_card;
    } else {
        let raw = Box::into_raw(Box::new(ListboxStyle {
            palette,
            dpi,
            on_card,
            empty_text: String::new(),
            empty_font: HFONT::default(),
        })) as usize;
        if !SetWindowSubclass(
            listbox,
            Some(listbox_subclass_proc),
            LISTBOX_SUBCLASS_ID,
            raw,
        )
        .as_bool()
        {
            drop(Box::from_raw(raw as *mut ListboxStyle));
            return;
        }
    }
    let cur_style = GetWindowLongW(listbox, GWL_STYLE);
    if cur_style & WS_BORDER.0 as i32 != 0 {
        SetWindowLongW(listbox, GWL_STYLE, cur_style & !(WS_BORDER.0 as i32));
    }
    let cur_ex = GetWindowLongW(listbox, GWL_EXSTYLE);
    if cur_ex & WS_EX_CLIENTEDGE.0 as i32 != 0 {
        SetWindowLongW(listbox, GWL_EXSTYLE, cur_ex & !(WS_EX_CLIENTEDGE.0 as i32));
    }
    let theme = if palette.dark {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };
    let _ = SetWindowTheme(listbox, theme, PCWSTR::null());
    let _ = SetWindowPos(
        listbox,
        None,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    );
}

/// Configure a centered muted empty-state hint painted inside a styled `LISTBOX`
/// whenever it contains zero items.
pub(crate) unsafe fn set_listbox_empty_text(listbox: HWND, text: &str, font: HFONT) {
    if listbox.0.is_null() || !IsWindow(listbox).as_bool() {
        return;
    }
    let mut existing = 0usize;
    if GetWindowSubclass(
        listbox,
        Some(listbox_subclass_proc),
        LISTBOX_SUBCLASS_ID,
        Some(&mut existing),
    )
    .as_bool()
        && existing != 0
    {
        let current = &mut *(existing as *mut ListboxStyle);
        current.empty_text.clear();
        current.empty_text.push_str(text);
        current.empty_font = font;
        let _ = InvalidateRect(listbox, None, false);
    }
}

unsafe fn paint_listbox_nc(hwnd: HWND, dc: HDC, style: &ListboxStyle) {
    const STATE_INVISIBLE: u32 = 0x0000_8000;
    const STATE_OFFSCREEN: u32 = 0x0001_0000;
    let mut wr = RECT::default();
    let mut cr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_err() || GetClientRect(hwnd, &mut cr).is_err() {
        return;
    }
    let w = (wr.right - wr.left).max(1);
    let h = (wr.bottom - wr.top).max(1);
    let mut origin = POINT::default();
    let _ = ClientToScreen(hwnd, &mut origin);
    let cx = origin.x - wr.left;
    let cy = origin.y - wr.top;
    let saved = SaveDC(dc);
    ExcludeClipRect(dc, cx, cy, cx + cr.right, cy + cr.bottom);
    let mut sbi = SCROLLBARINFO {
        cbSize: size_of::<SCROLLBARINFO>() as u32,
        ..Default::default()
    };
    if GetScrollBarInfo(hwnd, OBJID_VSCROLL, &mut sbi).is_ok()
        && (sbi.rgstate[0] & (STATE_INVISIBLE | STATE_OFFSCREEN)) == 0
        && sbi.rcScrollBar.right > sbi.rcScrollBar.left
    {
        let sb_left = (sbi.rcScrollBar.left - wr.left).max(1);
        let sb_top = (sbi.rcScrollBar.top - wr.top).max(2);
        let sb_right = (sbi.rcScrollBar.right - wr.left).min(w - 1);
        let sb_bottom = (sbi.rcScrollBar.bottom - wr.top).min(h - 2);
        if sb_right > sb_left && sb_bottom > sb_top {
            ExcludeClipRect(dc, sb_left, sb_top, sb_right, sb_bottom);
        }
    }
    let outer_bg = if style.on_card {
        style.palette.surface
    } else {
        style.palette.bg
    };
    let radius = if style.palette.style == InterfaceStyle::Fluent {
        scale(6, style.dpi) as f32
    } else {
        scale(4, style.dpi) as f32
    };
    let full = rect(0, 0, w, h);
    fill(dc, full, outer_bg);
    rounded_rect(
        dc,
        full,
        radius,
        style.palette.surface,
        Some(style.palette.line),
    );
    let _ = RestoreDC(dc, saved);
}

unsafe fn paint_listbox_empty(hwnd: HWND, dc: HDC, style: &ListboxStyle) {
    if style.empty_text.is_empty() || SendMessageW(hwnd, LB_GETCOUNT, WPARAM(0), LPARAM(0)).0 != 0 {
        return;
    }
    let mut cr = RECT::default();
    if GetClientRect(hwnd, &mut cr).is_err() || cr.right <= 0 || cr.bottom <= 0 {
        return;
    }
    let pad = scale(12, style.dpi);
    let max_w = (cr.right - pad * 2).max(1);
    let mut measure = rect(pad, 0, max_w, cr.bottom);
    let old = if !style.empty_font.0.is_null() {
        Some(SelectObject(dc, style.empty_font))
    } else {
        None
    };
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, style.palette.secondary);
    let mut wide_text: Vec<u16> = style.empty_text.encode_utf16().collect();
    let text_h = DrawTextW(
        dc,
        &mut wide_text,
        &mut measure,
        DT_CENTER | DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX,
    );
    let top = ((cr.bottom - text_h) / 2).max(pad);
    let mut target = rect(pad, top, max_w, (cr.bottom - top).max(1));
    DrawTextW(
        dc,
        &mut wide_text,
        &mut target,
        DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
    );
    if let Some(prev) = old {
        SelectObject(dc, prev);
    }
}

unsafe extern "system" fn listbox_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(listbox_subclass_proc), subclass_id);
        if ref_data != 0 {
            drop(Box::from_raw(ref_data as *mut ListboxStyle));
        }
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }
    let Some(style) = (ref_data as *const ListboxStyle).as_ref() else {
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_NCCALCSIZE => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            let area = if wparam.0 != 0 {
                &mut (*(lparam.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0]
            } else {
                &mut *(lparam.0 as *mut RECT)
            };
            let pad = scale(2, style.dpi).clamp(2, 4);
            let w = area.right - area.left;
            let h = area.bottom - area.top;
            if w > pad * 2 + 4 && h > pad * 2 + 4 {
                area.left += pad;
                area.right -= pad;
                area.top += pad;
                area.bottom -= pad;
            }
            res
        }
        WM_NCPAINT => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            let dc = GetWindowDC(hwnd);
            if !dc.0.is_null() {
                paint_listbox_nc(hwnd, dc, style);
                let _ = ReleaseDC(hwnd, dc);
            }
            res
        }
        WM_PAINT => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            if !style.empty_text.is_empty()
                && SendMessageW(hwnd, LB_GETCOUNT, WPARAM(0), LPARAM(0)).0 == 0
            {
                if wparam.0 != 0 {
                    paint_listbox_empty(hwnd, HDC(wparam.0 as *mut _), style);
                } else {
                    let dc = GetDC(hwnd);
                    if !dc.0.is_null() {
                        paint_listbox_empty(hwnd, dc, style);
                        let _ = ReleaseDC(hwnd, dc);
                    }
                }
            }
            res
        }
        WM_PRINTCLIENT => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            let dc = HDC(wparam.0 as *mut _);
            if !dc.0.is_null() {
                paint_listbox_empty(hwnd, dc, style);
            }
            res
        }
        WM_PRINT => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            if lparam.0 as u32 & PRF_NONCLIENT as u32 != 0 {
                let dc = HDC(wparam.0 as *mut _);
                if !dc.0.is_null() {
                    paint_listbox_nc(hwnd, dc, style);
                }
            }
            res
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE => {
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            let _ = RedrawWindow(hwnd, None, None, RDW_FRAME | RDW_INVALIDATE);
            res
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// Offscreen double-buffered WinUI 3 owner-drawn `LISTBOX` row renderer with
/// rounded selection pill, 3dp left accent indicator bar, primary/subtitle text,
/// and optional right-aligned status badge.
pub(crate) unsafe fn draw_list_item(
    draw: &DRAWITEMSTRUCT,
    row: &ListRow<'_>,
    palette: Palette,
    dpi: u32,
    title_font: HFONT,
    sub_font: HFONT,
) {
    let rc = draw.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let target = draw.hDC;
    let mem = CreateCompatibleDC(target);
    let (dc, bitmap, old) = if !mem.0.is_null() {
        let bmp = CreateCompatibleBitmap(target, w, h);
        if !bmp.0.is_null() {
            let prev = SelectObject(mem, bmp);
            (mem, Some(bmp), Some(prev))
        } else {
            let _ = DeleteDC(mem);
            (target, None, None)
        }
    } else {
        (target, None, None)
    };
    let (ox, oy) = if bitmap.is_some() {
        (0, 0)
    } else {
        (rc.left, rc.top)
    };

    let full = rect(ox, oy, w, h);
    fill(dc, full, palette.surface);

    let selected = (draw.itemState.0 & ODS_SELECTED.0) != 0;
    let disabled = (draw.itemState.0 & ODS_DISABLED.0) != 0;
    let fluent = palette.style == InterfaceStyle::Fluent;

    if selected {
        let inset_x = scale(4, dpi);
        let inset_y = scale(2, dpi);
        let pill = rect(
            ox + inset_x,
            oy + inset_y,
            (w - inset_x * 2).max(1),
            (h - inset_y * 2).max(1),
        );
        // On dark Fluent cards (`#2D2D2D`), `subtle_selected` (`#2E2E2E`) is nearly
        // identical to `surface`, so lift the selected pill to `palette.hover` (`#3F3F3F`).
        let pill_bg = if palette.dark && fluent {
            palette.hover
        } else {
            palette.subtle_selected
        };
        let pill_radius = if fluent {
            scale(5, dpi) as f32
        } else {
            scale(4, dpi) as f32
        };
        rounded_rect(dc, pill, pill_radius, pill_bg, None);

        let ind_w = scale(3, dpi).max(3);
        let pill_h = (pill.bottom - pill.top).max(1);
        let ind_h = (pill_h * 52 / 100).clamp(scale(12, dpi).min(pill_h), scale(22, dpi));
        let ind_y = pill.top + (pill_h - ind_h) / 2;
        let ind_rect = rect(pill.left + scale(1, dpi), ind_y, ind_w, ind_h);
        if !antialias::shape(
            dc,
            ind_rect,
            ind_w as f32 * 0.5,
            Some(palette.accent),
            None,
            false,
        ) {
            fill(dc, ind_rect, palette.accent);
        }
    }

    let mut text_right = ox + w - scale(10, dpi);
    if let Some((badge_text, active)) = row.badge {
        if !badge_text.is_empty() {
            let mut measure = rect(0, 0, w / 2, h);
            let prev = SelectObject(dc, sub_font);
            let mut wide_badge: Vec<u16> = badge_text.encode_utf16().collect();
            let _ = DrawTextW(
                dc,
                &mut wide_badge,
                &mut measure,
                DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX,
            );
            SelectObject(dc, prev);
            let pad_x = scale(8, dpi);
            let badge_h = scale(20, dpi).min((h - scale(8, dpi)).max(14));
            let badge_w = (measure.right - measure.left + pad_x * 2)
                .clamp(scale(32, dpi), (w * 36 / 100).max(scale(36, dpi)));
            let badge_left = ox + w - scale(10, dpi) - badge_w;
            let badge_top = oy + (h - badge_h) / 2;
            let badge_rect = rect(badge_left, badge_top, badge_w, badge_h);
            let (badge_bg, badge_ink) = if active {
                let tint = if palette.dark {
                    blend(palette.accent, palette.surface, 20, 100)
                } else {
                    blend(palette.accent, palette.surface, 13, 100)
                };
                (tint, palette.accent)
            } else {
                let neutral = if palette.dark {
                    blend(palette.ink, palette.surface, 11, 100)
                } else {
                    blend(palette.ink, palette.surface, 7, 100)
                };
                (neutral, palette.secondary)
            };
            rounded_rect(dc, badge_rect, badge_h as f32 * 0.5, badge_bg, None);
            label(
                dc,
                badge_rect,
                badge_text,
                sub_font,
                if disabled {
                    palette.disabled
                } else {
                    badge_ink
                },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            text_right = badge_left - scale(8, dpi);
        }
    }

    let text_left = ox + scale(14, dpi);
    let text_w = (text_right - text_left).max(1);
    let title_color = if disabled {
        palette.disabled
    } else {
        palette.ink
    };
    let sub_color = if disabled {
        palette.disabled
    } else {
        palette.secondary
    };
    if row.subtitle.is_empty() {
        label(
            dc,
            rect(text_left, oy, text_w, h),
            row.title,
            title_font,
            title_color,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    } else {
        let top_pad = scale(5, dpi);
        let title_h = (h / 2 - top_pad + scale(2, dpi)).max(1);
        let sub_top = oy + h / 2 + scale(1, dpi);
        let sub_h = (oy + h - sub_top - scale(4, dpi)).max(1);
        label(
            dc,
            rect(text_left, oy + top_pad, text_w, title_h),
            row.title,
            title_font,
            title_color,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        label(
            dc,
            rect(text_left, sub_top, text_w, sub_h),
            row.subtitle,
            sub_font,
            sub_color,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    if let (Some(bmp), Some(prev)) = (bitmap, old) {
        let _ = BitBlt(target, rc.left, rc.top, w, h, dc, 0, 0, SRCCOPY);
        SelectObject(dc, prev);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
    }
}

unsafe fn fill(dc: HDC, area: RECT, color: COLORREF) {
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    SetDCBrushColor(dc, color);
    FillRect(dc, &area, brush);
}

unsafe fn rounded_rect(dc: HDC, area: RECT, radius: f32, bg: COLORREF, border: Option<COLORREF>) {
    if !antialias::shape(dc, area, radius, Some(bg), border, false) {
        fill(dc, area, bg);
        if let Some(border) = border {
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, border);
            FrameRect(dc, &area, brush);
        }
    }
}

/// Double-buffered background painting with rounded section cards, section
/// headings (with optional Fluent icons), and an optional tinted footer strip.
pub(crate) unsafe fn paint_surface_ex(
    hwnd: HWND,
    palette: Palette,
    dpi: u32,
    cards: &[RECT],
    headers: &[SectionHeader<'_>],
    section_font: HFONT,
    footer_divider_y: Option<i32>,
) {
    let mut ps = PAINTSTRUCT::default();
    let target = BeginPaint(hwnd, &mut ps);
    if target.0.is_null() {
        return;
    }
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
        let _ = EndPaint(hwnd, &ps);
        return;
    }
    let width = client.right;
    let height = client.bottom;
    let mem = CreateCompatibleDC(target);
    let (dc, bitmap, old) = if !mem.0.is_null() {
        let bmp = CreateCompatibleBitmap(target, width, height);
        if !bmp.0.is_null() {
            let prev = SelectObject(mem, bmp);
            (mem, Some(bmp), Some(prev))
        } else {
            let _ = DeleteDC(mem);
            (target, None, None)
        }
    } else {
        (target, None, None)
    };

    fill(dc, client, palette.bg);
    let fluent = palette.style == InterfaceStyle::Fluent;
    if let Some(y) = footer_divider_y {
        if fluent {
            if y < height {
                fill(dc, rect(0, y, width, height - y), palette.footer_bg);
            }
            fill(dc, rect(0, y, width, 1), palette.line);
        } else {
            let margin = scale(20, dpi);
            fill(
                dc,
                rect(margin, y, (width - margin * 2).max(1), 1),
                palette.line,
            );
        }
    }
    let card_radius = if fluent {
        scale(6, dpi) as f32
    } else {
        scale(4, dpi) as f32
    };
    for &card in cards {
        if card.right > card.left && card.bottom > card.top {
            rounded_rect(dc, card, card_radius, palette.surface, Some(palette.line));
        }
    }
    for header in headers {
        let area = header.area;
        if !header.title.is_empty() && area.right > area.left && area.bottom > area.top {
            let mut text_area = area;
            if let Some(icon) = header.icon {
                let icon_size = scale(15, dpi) as f32;
                let cx = area.left as f32 + icon_size * 0.5;
                let cy = (area.top + area.bottom) as f32 * 0.5;
                if antialias::fluent_icon(
                    dc,
                    icon,
                    cx,
                    cy,
                    icon_size,
                    palette.accent,
                    Some(palette.accent),
                ) {
                    text_area.left = (area.left + scale(21, dpi)).min(area.right);
                }
            }
            label(
                dc,
                text_area,
                header.title,
                section_font,
                palette.ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
    }

    if let (Some(bmp), Some(prev)) = (bitmap, old) {
        let _ = BitBlt(target, 0, 0, width, height, dc, 0, 0, SRCCOPY);
        SelectObject(dc, prev);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
    }
    let _ = EndPaint(hwnd, &ps);
}

/// Double-buffered background painting with rounded section cards, section
/// headings, and an optional footer divider line.
#[allow(dead_code)]
pub(crate) unsafe fn paint_surface(
    hwnd: HWND,
    palette: Palette,
    dpi: u32,
    cards: &[RECT],
    headers: &[(RECT, &str)],
    section_font: HFONT,
    divider_y: Option<i32>,
) {
    let items: Vec<SectionHeader<'_>> = headers
        .iter()
        .map(|&(area, title)| SectionHeader {
            area,
            title,
            icon: None,
        })
        .collect();
    paint_surface_ex(hwnd, palette, dpi, cards, &items, section_font, divider_y);
}

/// Custom-draw modern themed buttons, checkboxes, and selectable pill toggles
/// inside `WM_NOTIFY` (`NM_CUSTOMDRAW`) with offscreen double-buffering.
#[allow(dead_code)]
pub(crate) unsafe fn custom_draw_button(
    draw: &NMCUSTOMDRAW,
    palette: Palette,
    dpi: u32,
    body_font: HFONT,
    kind: ButtonKind,
    on_card: bool,
) -> LRESULT {
    let backdrop = if on_card { palette.surface } else { palette.bg };
    custom_draw_button_with_backdrop(draw, palette, dpi, body_font, kind, on_card, backdrop)
}

/// Variant of `custom_draw_button` allowing an explicit backdrop color (such as
/// `editor_ui::footer_bg(palette)` for buttons placed on a tinted footer strip).
pub(crate) unsafe fn custom_draw_button_with_backdrop(
    draw: &NMCUSTOMDRAW,
    palette: Palette,
    dpi: u32,
    body_font: HFONT,
    kind: ButtonKind,
    on_card: bool,
    backdrop: COLORREF,
) -> LRESULT {
    if draw.dwDrawStage != CDDS_PREPAINT {
        return LRESULT(CDRF_DODEFAULT as isize);
    }
    let control = draw.hdr.hwndFrom;
    let target = draw.hdc;
    let mut area = RECT::default();
    if GetClientRect(control, &mut area).is_err() || area.right <= 0 || area.bottom <= 0 {
        return LRESULT(CDRF_DODEFAULT as isize);
    }
    let width = area.right;
    let height = area.bottom;
    let mem = CreateCompatibleDC(target);
    let (dc, bitmap, old) = if !mem.0.is_null() {
        let bmp = CreateCompatibleBitmap(target, width, height);
        if !bmp.0.is_null() {
            let prev = SelectObject(mem, bmp);
            (mem, Some(bmp), Some(prev))
        } else {
            let _ = DeleteDC(mem);
            (target, None, None)
        }
    } else {
        (target, None, None)
    };

    fill(dc, area, backdrop);
    let enabled = IsWindowEnabled(control).as_bool();
    let focused = GetFocus() == control;
    let state = SendMessageW(control, BM_GETSTATE, WPARAM(0), LPARAM(0)).0 as u32;
    let pressed = state & BST_PUSHED != 0;
    let hot = (state & BST_HOT != 0) || (draw.uItemState.0 & CDIS_HOT.0 != 0);
    let fluent = palette.style == InterfaceStyle::Fluent;
    let radius = if fluent {
        scale(5, dpi) as f32
    } else {
        scale(4, dpi) as f32
    };

    match kind {
        ButtonKind::Checkbox => {
            let checked = state & BST_CHECKED.0 != 0;
            let box_size = scale(18, dpi).max(14);
            let box_top = (height - box_size) / 2;
            let box_rect = rect(scale(2, dpi), box_top, box_size, box_size);
            let box_bg = if !enabled {
                palette.bg
            } else if checked {
                if pressed {
                    palette.primary_pressed
                } else if hot {
                    palette.primary_hover
                } else {
                    palette.primary
                }
            } else if pressed {
                palette.pressed
            } else if hot {
                palette.hover
            } else if fluent {
                palette.control
            } else {
                palette.surface
            };
            let box_border = if !enabled {
                palette.line
            } else if checked {
                box_bg
            } else if focused {
                palette.accent
            } else if hot {
                palette.ink
            } else {
                palette.off
            };
            rounded_rect(dc, box_rect, scale(4, dpi) as f32, box_bg, Some(box_border));
            if checked {
                let tick_color = if enabled {
                    palette.primary_ink
                } else {
                    palette.disabled
                };
                if !antialias::checkmark(dc, box_rect, tick_color, dpi) {
                    label(
                        dc,
                        box_rect,
                        "✓",
                        body_font,
                        tick_color,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }
            }
            let text_left = box_rect.right + scale(8, dpi);
            label(
                dc,
                rect(text_left, 0, (width - text_left).max(1), height),
                &text(control),
                body_font,
                if enabled {
                    palette.ink
                } else {
                    palette.disabled
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
        ButtonKind::PillToggle => {
            let checked = state & BST_CHECKED.0 != 0;
            let face = RECT {
                left: area.left + 1,
                top: area.top + 1,
                right: area.right - 1,
                bottom: area.bottom - 1,
            };
            let base_bg = if fluent {
                palette.control
            } else if on_card {
                palette.bg
            } else {
                palette.surface
            };
            let (bg, border, ink, elevated) = if !enabled {
                (
                    if checked { palette.line } else { base_bg },
                    palette.line,
                    palette.disabled,
                    false,
                )
            } else if checked {
                if pressed {
                    (
                        palette.primary_pressed,
                        palette.primary_pressed,
                        palette.primary_ink,
                        false,
                    )
                } else if hot {
                    (
                        palette.primary_hover,
                        palette.primary_hover,
                        palette.primary_ink,
                        false,
                    )
                } else {
                    (
                        palette.primary,
                        if focused {
                            palette.ink
                        } else {
                            palette.primary
                        },
                        palette.primary_ink,
                        false,
                    )
                }
            } else if pressed {
                (palette.pressed, palette.border, palette.ink, false)
            } else if hot {
                (palette.hover, palette.border, palette.ink, fluent)
            } else {
                (
                    base_bg,
                    if focused {
                        palette.accent
                    } else {
                        palette.border
                    },
                    palette.ink,
                    fluent && !focused,
                )
            };
            if elevated
                && antialias::elevated_rounded_rect(
                    dc,
                    face,
                    radius,
                    bg,
                    border,
                    palette.border_elevation,
                    palette.dark,
                )
            {
            } else {
                rounded_rect(dc, face, radius, bg, Some(border));
            }
            let content = RECT {
                left: face.left + scale(2, dpi),
                top: face.top,
                right: face.right - scale(2, dpi),
                bottom: face.bottom,
            };
            label(
                dc,
                content,
                &text(control),
                body_font,
                ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
        ButtonKind::Primary | ButtonKind::Secondary | ButtonKind::Danger => {
            let face = RECT {
                left: area.left + 1,
                top: area.top + 1,
                right: area.right - 1,
                bottom: area.bottom - 1,
            };
            let (bg, border, ink, elevated) = match kind {
                ButtonKind::Primary => {
                    if !enabled {
                        (palette.surface, palette.line, palette.disabled, false)
                    } else if pressed {
                        (
                            palette.primary_pressed,
                            palette.primary_pressed,
                            palette.primary_ink,
                            false,
                        )
                    } else if hot {
                        (
                            palette.primary_hover,
                            palette.primary_hover,
                            palette.primary_ink,
                            false,
                        )
                    } else {
                        (palette.primary, palette.primary, palette.primary_ink, false)
                    }
                }
                ButtonKind::Danger => {
                    let danger_ink = if palette.dark {
                        COLORREF(0x00A4_99FF) // #FF99A4
                    } else {
                        COLORREF(0x001C_2BC4) // #C42B1C
                    };
                    let danger_hover = if palette.dark {
                        COLORREF(0x0026_203E)
                    } else {
                        COLORREF(0x00EE_ECFD)
                    };
                    let danger_pressed = if palette.dark {
                        COLORREF(0x002D_244C)
                    } else {
                        COLORREF(0x00E0_DCF9)
                    };
                    let base = if fluent {
                        palette.control
                    } else if on_card {
                        palette.bg
                    } else {
                        palette.surface
                    };
                    if !enabled {
                        (base, palette.line, palette.disabled, false)
                    } else if pressed {
                        (danger_pressed, danger_ink, danger_ink, false)
                    } else if hot {
                        (danger_hover, danger_ink, danger_ink, false)
                    } else {
                        (
                            base,
                            if focused { danger_ink } else { palette.border },
                            danger_ink,
                            fluent && !focused,
                        )
                    }
                }
                ButtonKind::Secondary => {
                    let base_bg = if fluent {
                        palette.control
                    } else if on_card {
                        palette.bg
                    } else {
                        palette.surface
                    };
                    if !enabled {
                        (base_bg, palette.line, palette.disabled, false)
                    } else if pressed {
                        (palette.pressed, palette.border, palette.ink, false)
                    } else if hot {
                        (palette.hover, palette.border, palette.ink, fluent)
                    } else {
                        (
                            base_bg,
                            if focused {
                                palette.accent
                            } else {
                                palette.border
                            },
                            palette.ink,
                            fluent && !focused,
                        )
                    }
                }
                ButtonKind::Checkbox | ButtonKind::PillToggle => unreachable!(),
            };
            if elevated
                && antialias::elevated_rounded_rect(
                    dc,
                    face,
                    radius,
                    bg,
                    border,
                    palette.border_elevation,
                    palette.dark,
                )
            {
            } else {
                rounded_rect(dc, face, radius, bg, Some(border));
            }
            let content = RECT {
                left: face.left + scale(6, dpi),
                top: face.top,
                right: face.right - scale(6, dpi),
                bottom: face.bottom,
            };
            label(
                dc,
                content,
                &text(control),
                body_font,
                ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
    }

    if let (Some(bmp), Some(prev)) = (bitmap, old) {
        let _ = BitBlt(target, 0, 0, width, height, dc, 0, 0, SRCCOPY);
        SelectObject(dc, prev);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
    }
    LRESULT(CDRF_SKIPDEFAULT as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_friendly_name_resolves_empty_edid_and_custom_names_cleanly() {
        assert_eq!(
            display_friendly_name("", r"\\.\DISPLAY1", true, None, Locale::Zh),
            "内置显示器 · DISPLAY1"
        );
        assert_eq!(
            display_friendly_name("", r"\\.\DISPLAY1", true, None, Locale::En),
            "Built-in Display · DISPLAY1"
        );
        assert_eq!(
            display_friendly_name("   ", r"\\.\DISPLAY2", false, None, Locale::Zh),
            "显示器 · DISPLAY2"
        );
        assert_eq!(
            display_friendly_name("   ", r"\\.\DISPLAY2", false, None, Locale::En),
            "Display · DISPLAY2"
        );
        assert_eq!(
            display_friendly_name(
                "DELL U2720Q",
                r"\\.\DISPLAY2",
                false,
                Some("主屏"),
                Locale::Zh
            ),
            "主屏 · DISPLAY2"
        );
        assert_eq!(
            display_friendly_name("DELL U2720Q", "", false, Some("  "), Locale::En),
            "DELL U2720Q"
        );
        assert_eq!(
            display_friendly_name("·", r"\\.\DISPLAY1", true, None, Locale::Zh),
            "内置显示器 · DISPLAY1"
        );
    }
}
