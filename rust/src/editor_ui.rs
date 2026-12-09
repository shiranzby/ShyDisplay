//! Shared Fluent/Classic card chrome and custom-drawn button styling for native editors.
use crate::{antialias, theme::Palette, win::*};
use sog::config::InterfaceStyle;
use std::mem::size_of;
use windows::{
    core::w,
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

#[derive(Clone, Copy)]
struct EditStyle {
    palette: Palette,
    dpi: u32,
    font: HFONT,
    on_card: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Danger,
    Checkbox,
}

pub(crate) fn scale(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi) + 48) / 96) as i32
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
    let inner_bg = if enabled || style.on_card {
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
/// headings, and an optional footer divider line.
pub(crate) unsafe fn paint_surface(
    hwnd: HWND,
    palette: Palette,
    dpi: u32,
    cards: &[RECT],
    headers: &[(RECT, &str)],
    section_font: HFONT,
    divider_y: Option<i32>,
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
    let card_radius = if palette.style == InterfaceStyle::Fluent {
        scale(6, dpi) as f32
    } else {
        scale(4, dpi) as f32
    };
    for &card in cards {
        if card.right > card.left && card.bottom > card.top {
            rounded_rect(dc, card, card_radius, palette.surface, Some(palette.line));
        }
    }
    for &(area, title) in headers {
        if !title.is_empty() && area.right > area.left && area.bottom > area.top {
            label(
                dc,
                area,
                title,
                section_font,
                palette.ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
    }
    if let Some(y) = divider_y {
        let margin = scale(20, dpi);
        let line = rect(margin, y, (width - margin * 2).max(1), 1);
        fill(dc, line, palette.line);
    }

    if let (Some(bmp), Some(prev)) = (bitmap, old) {
        let _ = BitBlt(target, 0, 0, width, height, dc, 0, 0, SRCCOPY);
        SelectObject(dc, prev);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
    }
    let _ = EndPaint(hwnd, &ps);
}

/// Custom-draw modern themed buttons and checkboxes inside `WM_NOTIFY`
/// (`NM_CUSTOMDRAW`) with offscreen double-buffering so hover/press never flashes.
pub(crate) unsafe fn custom_draw_button(
    draw: &NMCUSTOMDRAW,
    palette: Palette,
    dpi: u32,
    body_font: HFONT,
    kind: ButtonKind,
    on_card: bool,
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

    let backdrop = if on_card { palette.surface } else { palette.bg };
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
                ButtonKind::Checkbox => unreachable!(),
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
