//! Native editor for per-display HDR SDR content brightness (white level).
use crate::{
    antialias::{self, FluentIcon},
    app,
    editor_ui::{self, ButtonKind, SectionHeader},
    panel,
    theme::Palette,
    win::*,
};
use sog::{
    config::{valid_display_id, Config, InterfaceStyle},
    i18n::{self, t, tr, Locale},
    native::DisplayInfo,
    sdr_white::{Action, Update},
};
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{
                CDDS_PREPAINT, CDRF_DODEFAULT, CDRF_SKIPDEFAULT, EM_SETLIMITTEXT, NMCUSTOMDRAW,
                NMHDR, NM_CUSTOMDRAW, TBM_GETCHANNELRECT, TBM_GETTHUMBRECT, TBM_SETPOS,
                TBM_SETRANGE, TBM_SETTHUMBLENGTH, TBS_BOTH, TBS_FIXEDLENGTH, TBS_HORZ, TBS_NOTICKS,
                TRACKBAR_CLASSW, WM_MOUSELEAVE,
            },
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                EnableWindow, GetCapture, GetFocus, IsWindowEnabled, SetFocus, TrackMouseEvent,
                TME_LEAVE, TRACKMOUSEEVENT,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

const LBL_TITLE: i32 = 368;
const LBL_SUBTITLE: i32 = 369;
const DISPLAY: i32 = 371;
const READING: i32 = 372;
const TARGET: i32 = 373;
const STATUS: i32 = 374;
const REFRESH: i32 = 375;
const RESTORE: i32 = 376;
const TARGET_LABEL: i32 = 377;
const SLIDER: i32 = 378;
const TARGET_UNIT: i32 = 379;

const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;

// commctrl.h aliases TBM_GETPOS..TBM_GETRANGEMAX to WM_USER+0..2; windows 0.58 omits them.
const TBM_GETPOS: u32 = WM_USER;
const TBM_GETRANGEMIN: u32 = WM_USER + 1;
const TBM_GETRANGEMAX: u32 = WM_USER + 2;
const TB_LINEUP: u32 = 0;
const TB_LINEDOWN: u32 = 1;
const TB_PAGEUP: u32 = 2;
const TB_PAGEDOWN: u32 = 3;
const TB_THUMBPOSITION: u32 = 4;
const TB_THUMBTRACK: u32 = 5;
const TB_TOP: u32 = 6;
const TB_BOTTOM: u32 = 7;
const TB_ENDTRACK: u32 = 8;
const SLIDER_SUBCLASS_ID: usize = 0x534F_4753;

const MIN_NITS: u32 = 80;
const MAX_NITS: u32 = 480;
const STEP_NITS: u32 = 4;
const MAX_SLIDER_STEP: i32 = 100;

const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const STATIC_CENTER: WINDOW_STYLE = WINDOW_STYLE(0x0280); // SS_CENTERIMAGE | SS_NOPREFIX
const STATIC_ELLIPSIS: WINDOW_STYLE = WINDOW_STYLE(0x4080); // SS_ENDELLIPSIS | SS_NOPREFIX
const STATIC_STATUS: WINDOW_STYLE = WINDOW_STYLE(0x4280); // SS_ENDELLIPSIS | SS_CENTERIMAGE | SS_NOPREFIX
const COMBO_STYLE: WINDOW_STYLE =
    WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0);
const STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const EX_STYLE: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

const PREF_CLIENT_W: i32 = 500;
const PREF_CLIENT_H: i32 = 380;
const MIN_CLIENT_W: i32 = 440;
const MIN_CLIENT_H: i32 = 340;

const ALL_CONTROLS: [i32; 13] = [
    LBL_TITLE,
    LBL_SUBTITLE,
    DISPLAY,
    READING,
    SLIDER,
    TARGET_LABEL,
    TARGET,
    TARGET_UNIT,
    IDOK.0,
    STATUS,
    REFRESH,
    RESTORE,
    IDCANCEL.0,
];

static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

struct Editor {
    owner: HWND,
    owner_focus: HWND,
    palette: Palette,
    font: Cell<HFONT>,
    title_font: Cell<HFONT>,
    section_font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    dpi: Cell<u32>,
    background: HBRUSH,
    surface: HBRUSH,
    control_brush: HBRUSH,
    footer_brush: HBRUSH,
    displays: Vec<(String, String)>,
    selected: Cell<usize>,
    request: Cell<Option<(u64, Action)>>,
    update: RefCell<Option<Update>>,
    syncing: Cell<bool>,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.font.get());
            let _ = DeleteObject(self.title_font.get());
            let _ = DeleteObject(self.section_font.get());
            let _ = DeleteObject(self.hint_font.get());
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.control_brush);
            let _ = DeleteObject(self.footer_brush);
        }
    }
}

unsafe fn editor(hwnd: HWND) -> Option<Rc<Editor>> {
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Editor;
    if state.is_null() {
        return None;
    }
    // Native messages can synchronously close the window while a handler runs.
    Rc::increment_strong_count(state);
    Some(Rc::from_raw(state))
}

unsafe fn control(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id).unwrap_or_default()
}

fn scale_px(value: i32, dpi: u32) -> i32 {
    editor_ui::scale(value, dpi)
}

fn slider_step_to_nits(step: i32) -> u32 {
    MIN_NITS + step.clamp(0, MAX_SLIDER_STEP) as u32 * STEP_NITS
}

fn nits_to_slider_step(nits: u32) -> i32 {
    let clamped = nits.clamp(MIN_NITS, MAX_NITS);
    ((clamped - MIN_NITS + STEP_NITS / 2) / STEP_NITS) as i32
}

fn target_nits(input: &str) -> Option<u32> {
    input
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|nits| (MIN_NITS..=MAX_NITS).contains(nits) && nits.is_multiple_of(STEP_NITS))
}

fn nearest_step_nits(raw: u32) -> u32 {
    (((u64::from(raw) + 25) / 50) * u64::from(STEP_NITS))
        .clamp(u64::from(MIN_NITS), u64::from(MAX_NITS)) as u32
}

fn same_editor_display(row_id: &str, candidate: &str) -> bool {
    let display_id = row_id
        .split_once(':')
        .filter(|(prefix, _)| prefix.eq_ignore_ascii_case("hdr"))
        .map_or(row_id, |(_, rest)| rest);
    sog::native::same_hdr_display(candidate, display_id)
}

pub(crate) unsafe fn show_for_display(
    owner: HWND,
    displays: &[DisplayInfo],
    cfg: &Config,
    palette: Palette,
    test: bool,
    initial_device_id: Option<&str>,
) -> Result<HWND, String> {
    let locale = i18n::current();
    let mut rows = Vec::<(String, String)>::new();
    for display in displays
        .iter()
        .filter(|display| valid_display_id(&display.id))
    {
        let device_id = format!("hdr:{}", display.id);
        if rows
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&device_id))
        {
            return Err(t(
                "显示器身份重复，请刷新显示器后重试",
                "Duplicate display identity. Refresh displays and try again.",
            )
            .into());
        }
        let custom = cfg
            .display_preference_for(&display.id)
            .map(|preference| preference.name.as_str());
        let label = editor_ui::display_friendly_name(
            &display.name,
            &display.source,
            display.internal,
            custom,
            locale,
        );
        rows.push((device_id, label));
    }
    if rows.is_empty() {
        return Err(t(
            "当前没有可识别的显示器",
            "No recognized displays available.",
        )
        .into());
    }

    let work = if let Some(area) = panel::test_workarea(test)? {
        area
    } else {
        window_work_area(owner)?
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let scale = |value: i32| scale_px(value, dpi);
    let (width, height) = fit_window_size(
        (scale(PREF_CLIENT_W), scale(PREF_CLIENT_H)),
        (scale(MIN_CLIENT_W), scale(MIN_CLIENT_H)),
        work,
        STYLE,
        EX_STYLE,
        dpi,
    )
    .ok_or_else(|| {
        t(
            "当前显示区域过小，无法打开 SDR 白级设置",
            "Display work area is too small to open HDR SDR White Level.",
        )
    })?;

    let initial_index = match initial_device_id {
        Some(target) => rows
            .iter()
            .position(|(id, _)| same_editor_display(id, target))
            .ok_or_else(|| {
                t(
                    "找不到指定的 HDR 显示器",
                    "Could not find the specified HDR display.",
                )
                .to_string()
            })?,
        None => 0,
    };
    register("SOGRustSdrEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        owner_focus: GetFocus(),
        palette,
        font: Cell::new(font(scale(14), 400)),
        title_font: Cell::new(font(scale(20), 600)),
        section_font: Cell::new(font(scale(14), 600)),
        hint_font: Cell::new(font(scale(12), 400)),
        dpi: Cell::new(dpi),
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        control_brush: CreateSolidBrush(editor_ui::edit_bg(palette)),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(palette)),
        displays: rows,
        selected: Cell::new(initial_index),
        request: Cell::new(None),
        update: RefCell::new(None),
        syncing: Cell::new(false),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustSdrEditor"),
        PCWSTR(wide(t("HDR SDR 白级", "HDR SDR White Level")).as_ptr()),
        STYLE,
        work.left + (work.right - work.left - width) / 2,
        work.top + (work.bottom - work.top - height) / 2,
        width,
        height,
        owner,
        None,
        instance(),
        Some(std::ptr::from_ref(&state).cast()),
    )
    .map_err(|error| error.to_string())?;
    let actual_dpi = GetDpiForWindow(hwnd).max(96);
    if actual_dpi != dpi {
        state.dpi.set(actual_dpi);
        let old_font = state.font.replace(font(scale_px(14, actual_dpi), 400));
        let old_title = state
            .title_font
            .replace(font(scale_px(20, actual_dpi), 600));
        let old_sec = state
            .section_font
            .replace(font(scale_px(14, actual_dpi), 600));
        let old_hint = state.hint_font.replace(font(scale_px(12, actual_dpi), 400));
        for h in [old_font, old_title, old_sec, old_hint] {
            let _ = DeleteObject(h);
        }
    }
    if let Err(error) = children(hwnd, &state) {
        close(hwnd, &state);
        return Err(error);
    }
    editor_ui::apply_chrome(hwnd, palette);
    if !test && !state.closing.get() {
        if IsWindowEnabled(owner).as_bool() {
            let _ = EnableWindow(owner, false);
            if state.closing.get() {
                if IsWindow(owner).as_bool() {
                    let _ = EnableWindow(owner, true);
                }
            } else {
                state.modal.set(true);
            }
        }
        if !state.closing.get() {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        if !state.closing.get() {
            let _ = SetFocus(control(hwnd, DISPLAY));
        }
    }
    if state.closing.get() {
        return Err(t(
            "SDR 白级设置窗口已关闭",
            "HDR SDR White Level window was closed.",
        )
        .into());
    }
    Ok(hwnd)
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [SectionHeader<'static>; 2], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(18);
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(40));
    let header_h = s(58) + extra / 7;
    let footer_h = s(54) + extra / 20;
    let footer_y = (client.bottom - footer_h).max(header_h + s(218));
    let card_gap = s(10) + extra / 20;
    let bottom_gap = s(10) + extra / 20;
    let card_w = (client.right - pad * 2).max(1);
    let c1_h = s(98) + extra / 6;
    let card1 = rect(pad, header_h, card_w, c1_h);
    let c2_top = card1.bottom + card_gap;
    let c2_h = (footer_y - bottom_gap - c2_top).max(s(110));
    let card2 = rect(pad, c2_top, card_w, c2_h);
    let headers = [
        SectionHeader {
            area: rect(
                card1.left + s(14),
                card1.top + s(10),
                (card_w - s(28)).max(1),
                s(20),
            ),
            title: t("目标屏幕", "Display"),
            icon: Some(FluentIcon::Display),
        },
        SectionHeader {
            area: rect(
                card2.left + s(14),
                card2.top + s(10),
                (card_w - s(28)).max(1),
                s(20),
            ),
            title: t("白级亮度调节", "White Level"),
            icon: Some(FluentIcon::Sun),
        },
    ];
    ([card1, card2], headers, footer_y)
}

unsafe fn layout(hwnd: HWND, state: &Editor) {
    let dpi = state.dpi.get().max(96);
    let s = |value: i32| scale_px(value, dpi);
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
        return;
    }
    let pad = s(18);
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(40));
    let ([card1, card2], _, footer_y) = card_geometry(client, dpi);

    let in_pad = s(14);
    let r_left = card1.left + in_pad;
    let r_right = card1.right - in_pad;
    let in_w = (r_right - r_left).max(1);
    let row_h = s(30);

    // Card 1: Display combo + live reading
    let disp_y = card1.top + s(36);
    let read_y = disp_y + row_h + s(6);

    // Card 2: Fluent slider + target input row
    let slider_h = s(30);
    let slider_y = card2.top + s(36);
    let input_y = slider_y + slider_h + s(8) + extra / 10;
    let lbl_w = s(64);
    let edit_w = s(72);
    let apply_w = s(86);
    let edit_x = r_left + lbl_w + s(6);
    let unit_x = edit_x + edit_w + s(8);
    let apply_x = r_right - apply_w;
    let unit_w = (apply_x - s(8) - unit_x).max(s(40));

    // Footer strip
    let btn_h = s(32);
    let btn_y = footer_y + ((client.bottom - footer_y - btn_h) / 2).max(s(8));
    let util_w = s(84);
    let close_w = s(78);
    let refresh_x = pad;
    let restore_x = refresh_x + util_w + s(8);
    let close_x = client.right - pad - close_w;
    let status_x = restore_x + util_w + s(10);
    let status_w = (close_x - s(10) - status_x).max(1);

    let title_y = s(10) + extra / 20;
    let sub_y = title_y + s(26);

    for (id, area) in [
        (
            LBL_TITLE,
            rect(pad, title_y, (client.right - pad * 2).max(1), s(26)),
        ),
        (
            LBL_SUBTITLE,
            rect(pad, sub_y, (client.right - pad * 2).max(1), s(18)),
        ),
        (DISPLAY, rect(r_left, disp_y, in_w, s(200))),
        (READING, rect(r_left, read_y, in_w, s(20))),
        (SLIDER, rect(r_left, slider_y, in_w, slider_h)),
        (TARGET_LABEL, rect(r_left, input_y, lbl_w, row_h)),
        (TARGET, rect(edit_x, input_y, edit_w, row_h)),
        (TARGET_UNIT, rect(unit_x, input_y, unit_w, row_h)),
        (IDOK.0, rect(apply_x, input_y, apply_w, row_h)),
        (REFRESH, rect(refresh_x, btn_y, util_w, btn_h)),
        (RESTORE, rect(restore_x, btn_y, util_w, btn_h)),
        (STATUS, rect(status_x, btn_y, status_w, btn_h)),
        (IDCANCEL.0, rect(close_x, btn_y, close_w, btn_h)),
    ] {
        let h = control(hwnd, id);
        if !h.0.is_null() {
            let _ = MoveWindow(
                h,
                area.left,
                area.top,
                (area.right - area.left).max(1),
                (area.bottom - area.top).max(1),
                false,
            );
        }
    }

    let combo = control(hwnd, DISPLAY);
    editor_ui::style_combo(combo, state.palette);
    editor_ui::set_combo_height(combo, row_h);
    editor_ui::style_edit(
        control(hwnd, TARGET),
        state.palette,
        dpi,
        state.font.get(),
        true,
    );
    let slider = control(hwnd, SLIDER);
    if !slider.0.is_null() {
        SendMessageW(
            slider,
            TBM_SETTHUMBLENGTH,
            WPARAM(s(20).max(16) as usize),
            LPARAM(0),
        );
    }
    let _ = RedrawWindow(
        hwnd,
        None,
        None,
        RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(hwnd: HWND, state: &Editor) -> Result<(), String> {
    let locale = i18n::current();
    let add = |id: i32, class: PCWSTR, caption: &str, style: WINDOW_STYLE| {
        if state.closing.get() {
            return Err(t(
                "SDR 白级设置窗口已关闭",
                "HDR SDR White Level window was closed.",
            )
            .to_owned());
        }
        let child = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(wide(caption).as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            10,
            10,
            hwnd,
            HMENU(id as usize as *mut _),
            instance(),
            None,
        )
        .map_err(|error| error.to_string())?;
        SendMessageW(
            child,
            WM_SETFONT,
            WPARAM(state.font.get().0 as usize),
            LPARAM(0),
        );
        Ok(child)
    };

    let title = add(
        LBL_TITLE,
        w!("STATIC"),
        tr(locale, "HDR SDR 白级", "HDR SDR White Level"),
        STATIC_LITERAL,
    )?;
    SendMessageW(
        title,
        WM_SETFONT,
        WPARAM(state.title_font.get().0 as usize),
        LPARAM(0),
    );
    let subtitle = add(
        LBL_SUBTITLE,
        w!("STATIC"),
        tr(
            locale,
            "调节 HDR 开启时的 SDR 内容参考亮度，写入后实时核对读数。",
            "Adjust SDR content white level in HDR mode and verify readback.",
        ),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        subtitle,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    let picker = add(DISPLAY, w!("COMBOBOX"), "", COMBO_STYLE)?;
    for (_, label) in &state.displays {
        if SendMessageW(
            picker,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(label).as_ptr() as isize),
        )
        .0 < 0
        {
            return Err(t(
                "无法填充 SDR 白级的显示器列表",
                "Failed to populate display list.",
            )
            .into());
        }
    }
    SendMessageW(
        picker,
        CB_SETCURSEL,
        WPARAM(state.selected.get()),
        LPARAM(0),
    );

    let reading = add(READING, w!("STATIC"), "", STATIC_ELLIPSIS)?;
    SendMessageW(
        reading,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    let slider = add(
        SLIDER,
        TRACKBAR_CLASSW,
        "",
        WINDOW_STYLE(TBS_HORZ | TBS_BOTH | TBS_NOTICKS | TBS_FIXEDLENGTH | WS_TABSTOP.0),
    )?;
    SendMessageW(
        slider,
        TBM_SETRANGE,
        WPARAM(1),
        LPARAM((MAX_SLIDER_STEP as isize) << 16),
    );
    let _ = SetWindowSubclass(slider, Some(slider_subclass_proc), SLIDER_SUBCLASS_ID, 0);

    add(
        TARGET_LABEL,
        w!("STATIC"),
        tr(locale, "目标白级", "Target"),
        STATIC_CENTER,
    )?;
    let edit = add(
        TARGET,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32),
    )?;
    SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    let unit = add(
        TARGET_UNIT,
        w!("STATIC"),
        tr(locale, "nit（80–480，步长 4）", "nit (80–480, step 4)"),
        STATIC_STATUS,
    )?;
    SendMessageW(
        unit,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    add(
        IDOK.0,
        w!("BUTTON"),
        tr(locale, "应用", "Apply"),
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
    )?;

    let status = add(STATUS, w!("STATIC"), "", STATIC_STATUS)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    for (id, name) in [
        (REFRESH, tr(locale, "刷新读数", "Refresh")),
        (RESTORE, tr(locale, "恢复原值", "Restore")),
        (IDCANCEL.0, tr(locale, "关闭", "Close")),
    ] {
        add(id, w!("BUTTON"), name, WS_TABSTOP)?;
    }

    layout(hwnd, state);
    render(hwnd, state, true);
    Ok(())
}

unsafe fn custom_draw_slider(draw: &NMCUSTOMDRAW, palette: Palette, dpi: u32) -> LRESULT {
    if draw.dwDrawStage != CDDS_PREPAINT {
        return LRESULT(CDRF_DODEFAULT as isize);
    }
    let h = draw.hdr.hwndFrom;
    let target = draw.hdc;
    let mut client = RECT::default();
    if GetClientRect(h, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
        return LRESULT(CDRF_DODEFAULT as isize);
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

    let s = |v: i32| scale_px(v, dpi);
    let bg_brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    SetDCBrushColor(dc, palette.surface);
    FillRect(dc, &client, bg_brush);

    let (mut channel, mut thumb) = (RECT::default(), RECT::default());
    SendMessageW(
        h,
        TBM_GETCHANNELRECT,
        WPARAM(0),
        LPARAM((&mut channel as *mut RECT) as isize),
    );
    SendMessageW(
        h,
        TBM_GETTHUMBRECT,
        WPARAM(0),
        LPARAM((&mut thumb as *mut RECT) as isize),
    );
    if channel.right <= channel.left {
        let inset = s(10);
        channel = rect(inset, height / 2 - s(2), (width - inset * 2).max(1), s(4));
    }

    let enabled = IsWindowEnabled(h).as_bool();
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let _ = ScreenToClient(h, &mut cursor);
    let dragging = enabled && GetCapture() == h;
    let hot = enabled
        && !dragging
        && cursor.x >= 0
        && cursor.y >= 0
        && cursor.x < width
        && cursor.y < height;
    let accent = if !enabled {
        palette.disabled
    } else if dragging {
        palette.primary_pressed
    } else if hot {
        palette.primary_hover
    } else {
        palette.accent
    };

    let cy = (channel.top + channel.bottom) / 2;
    let cx = if thumb.right > thumb.left {
        (thumb.left + thumb.right) / 2
    } else {
        channel.left
    };
    let rail_h = ((s(4).max(2) + 1) / 2) * 2;
    let rail_top = cy - rail_h / 2;
    let track_rect = rect(
        channel.left,
        rail_top,
        (channel.right - channel.left).max(1),
        rail_h,
    );
    if !antialias::shape(
        dc,
        track_rect,
        rail_h as f32 * 0.5,
        Some(palette.track),
        None,
        false,
    ) {
        SetDCBrushColor(dc, palette.track);
        FillRect(dc, &track_rect, bg_brush);
    }
    if cx > channel.left {
        let active_rect = rect(channel.left, rail_top, (cx - channel.left).max(1), rail_h);
        if !antialias::shape(
            dc,
            active_rect,
            rail_h as f32 * 0.5,
            Some(accent),
            None,
            false,
        ) {
            SetDCBrushColor(dc, accent);
            FillRect(dc, &active_rect, bg_brush);
        }
    }

    let center_x = cx as f32;
    let center_y = cy as f32;
    if palette.style == InterfaceStyle::Fluent {
        let outer_r = s(10).max(6) as f32;
        let inner_r = if dragging {
            (outer_r * 0.44).max(3.0)
        } else if hot {
            (outer_r * 0.66).max(4.0)
        } else {
            (outer_r * 0.54).max(3.5)
        };
        let outer_fill = if palette.dark {
            palette.control
        } else {
            palette.surface
        };
        let outer_border = if !enabled {
            palette.line
        } else if GetFocus() == h {
            palette.accent
        } else {
            palette.border_elevation
        };
        if !antialias::circle(
            dc,
            center_x,
            center_y,
            outer_r,
            Some(outer_fill),
            Some(outer_border),
        ) {
            let r = outer_r.round() as i32;
            let _ = antialias::shape(
                dc,
                rect(cx - r, cy - r, r * 2, r * 2),
                r as f32,
                Some(outer_fill),
                Some(outer_border),
                true,
            );
        }
        let _ = antialias::circle(dc, center_x, center_y, inner_r, Some(accent), None);
    } else {
        let thumb_rect = rect(cx - s(8), cy - s(10), s(16), s(20));
        let border = if enabled { palette.border } else { palette.off };
        if !antialias::shape(
            dc,
            thumb_rect,
            s(4) as f32,
            Some(palette.surface),
            Some(border),
            false,
        ) {
            SetDCBrushColor(dc, palette.surface);
            FillRect(dc, &thumb_rect, bg_brush);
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

unsafe extern "system" fn slider_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    _ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(slider_subclass_proc), subclass_id);
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_MOUSEMOVE {
        let mut tracking = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            ..Default::default()
        };
        let _ = TrackMouseEvent(&mut tracking);
    }
    if msg == WM_LBUTTONDOWN && IsWindowEnabled(hwnd).as_bool() {
        let x = signed_lparam_x(lparam);
        let (mut channel, mut thumb) = (RECT::default(), RECT::default());
        SendMessageW(
            hwnd,
            TBM_GETCHANNELRECT,
            WPARAM(0),
            LPARAM((&mut channel as *mut RECT) as isize),
        );
        SendMessageW(
            hwnd,
            TBM_GETTHUMBRECT,
            WPARAM(0),
            LPARAM((&mut thumb as *mut RECT) as isize),
        );
        let min = SendMessageW(hwnd, TBM_GETRANGEMIN, WPARAM(0), LPARAM(0)).0 as i32;
        let max = SendMessageW(hwnd, TBM_GETRANGEMAX, WPARAM(0), LPARAM(0)).0 as i32;
        if let Some(value) = trackbar_click_value(x, channel, thumb, min, max) {
            SendMessageW(hwnd, TBM_SETPOS, WPARAM(1), LPARAM(value as isize));
            let _ = SetFocus(hwnd);
            if let Ok(parent) = GetParent(hwnd) {
                if !parent.0.is_null() {
                    let _ = PostMessageW(
                        parent,
                        WM_HSCROLL,
                        WPARAM(TB_ENDTRACK as usize),
                        LPARAM(hwnd.0 as isize),
                    );
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
    }
    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
    if matches!(
        msg,
        TBM_SETPOS
            | WM_SETFOCUS
            | WM_KILLFOCUS
            | WM_MOUSEMOVE
            | WM_MOUSELEAVE
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_KEYDOWN
            | WM_KEYUP
            | WM_ENABLE
    ) {
        let _ = InvalidateRect(hwnd, None, false);
    }
    result
}

unsafe fn render(hwnd: HWND, state: &Editor, reset_input: bool) {
    let _batch = WindowRedrawBatch::new(hwnd);
    let locale = i18n::current();
    let pending = state.request.get().map(|(_, action)| action);
    let (raw, writable, restore, message) = {
        let update = state.update.borrow();
        (
            update.as_ref().and_then(|update| update.raw),
            update
                .as_ref()
                .is_some_and(|update| update.writable && !update.pending),
            update.as_ref().is_some_and(|update| update.pending),
            match pending {
                Some(Action::Refresh) => {
                    tr(locale, "正在读取 SDR 白级…", "Reading SDR white level…").into()
                }
                Some(Action::Set { .. })
                | Some(Action::SetNits(_))
                | Some(Action::OffsetNits(_)) => tr(
                    locale,
                    "正在应用并核对 SDR 白级…",
                    "Applying and verifying white level…",
                )
                .into(),
                Some(Action::Restore) => tr(
                    locale,
                    "正在恢复并核对 SDR 白级…",
                    "Restoring and verifying white level…",
                )
                .into(),
                None => update
                    .as_ref()
                    .map_or_else(String::new, |update| update.message.clone()),
            },
        )
    };
    let reading = raw.map_or_else(
        || tr(locale, "当前白级：未读取", "Current white level: Not read").into(),
        |raw| {
            let nits = f64::from(raw) * 80.0 / 1000.0;
            match locale {
                Locale::Zh => format!("当前白级：{nits:.2} nit"),
                Locale::En => format!("Current white level: {nits:.2} nit"),
            }
        },
    );
    set_text(control(hwnd, READING), &reading);
    set_text(control(hwnd, STATUS), &message);
    if reset_input {
        state.syncing.set(true);
        let value = raw.map(nearest_step_nits);
        set_text(
            control(hwnd, TARGET),
            &value.map_or_else(String::new, |nits| nits.to_string()),
        );
        let step = value.map_or(0, nits_to_slider_step);
        SendMessageW(
            control(hwnd, SLIDER),
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(step as isize),
        );
        state.syncing.set(false);
    }
    let idle = pending.is_none();
    let can_edit = idle && writable && raw.is_some();
    for (id, enabled) in [
        (DISPLAY, idle),
        (REFRESH, idle),
        (SLIDER, can_edit),
        (TARGET, can_edit),
        (IDOK.0, can_edit),
        (RESTORE, idle && restore),
    ] {
        if state.closing.get() {
            break;
        }
        let _ = EnableWindow(control(hwnd, id), enabled);
    }
    let _ = InvalidateRect(control(hwnd, SLIDER), None, false);
}

unsafe fn submit(hwnd: HWND, state: &Editor, action: Action) {
    if state.closing.get() || state.request.get().is_some() {
        return;
    }
    let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
    let device_id = state.displays[state.selected.get()].0.clone();
    state.request.set(Some((ticket, action)));
    render(hwnd, state, false);
    if state.closing.get() {
        return;
    }
    if let Err(error) = app::submit_sdr_editor(hwnd, ticket, device_id, action) {
        state.request.set(None);
        render(hwnd, state, false);
        if !state.closing.get() {
            set_text(control(hwnd, STATUS), &error);
        }
    }
}

pub(crate) unsafe fn still_connected(hwnd: HWND, displays: &[DisplayInfo]) -> bool {
    editor(hwnd).is_some_and(|state| {
        let Some((selected_id, _)) = state.displays.get(state.selected.get()) else {
            return false;
        };
        displays
            .iter()
            .any(|display| selected_id.eq_ignore_ascii_case(&format!("hdr:{}", display.id)))
    })
}

pub(crate) unsafe fn select_display(hwnd: HWND, device_id: &str) -> bool {
    let Some(state) = editor(hwnd) else {
        return false;
    };
    if state.closing.get() || state.request.get().is_some() {
        return false;
    }
    let Some(index) = state
        .displays
        .iter()
        .position(|(id, _)| same_editor_display(id, device_id))
    else {
        return false;
    };
    if state.selected.get() == index {
        return true;
    }
    state.selected.set(index);
    SendMessageW(
        control(hwnd, DISPLAY),
        CB_SETCURSEL,
        WPARAM(index),
        LPARAM(0),
    );
    state.update.replace(None);
    state.syncing.set(true);
    set_text(control(hwnd, TARGET), "");
    SendMessageW(control(hwnd, SLIDER), TBM_SETPOS, WPARAM(1), LPARAM(0));
    state.syncing.set(false);
    submit(hwnd, &state, Action::Refresh);
    true
}

pub(crate) unsafe fn refresh(hwnd: HWND) {
    if let Some(state) = editor(hwnd) {
        submit(hwnd, &state, Action::Refresh);
    }
}

pub(crate) unsafe fn invalidate(hwnd: HWND) {
    if let Some(state) = editor(hwnd) {
        close(hwnd, &state);
    }
}

pub(crate) unsafe fn complete(hwnd: HWND, ticket: u64, update: Update) {
    let Some(state) = editor(hwnd).filter(|state| {
        !state.closing.get()
            && state
                .request
                .get()
                .is_some_and(|(active, _)| active == ticket)
    }) else {
        return;
    };
    state.request.set(None);
    state.update.replace(Some(update));
    render(hwnd, &state, true);
    if !state.closing.get() && state.modal.get() && GetFocus().0.is_null() {
        let _ = SetFocus(control(hwnd, DISPLAY));
    }
}

unsafe fn enable_owner(state: &Editor) -> bool {
    if state.modal.replace(false) && IsWindow(state.owner).as_bool() {
        let _ = EnableWindow(state.owner, true);
        return true;
    }
    false
}

unsafe fn close(hwnd: HWND, state: &Editor) {
    if state.closing.replace(true) {
        return;
    }
    state.request.set(None);
    let activate = GetForegroundWindow() == hwnd;
    let restore = enable_owner(state);
    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == std::ptr::from_ref(state) as isize {
        let _ = DestroyWindow(hwnd);
    }
    if restore {
        editor_ui::restore_owner(state.owner, state.owner_focus, activate);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        let state = &*create.lpCreateParams.cast::<Rc<Editor>>();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(state)) as isize);
        return LRESULT(1);
    }
    if msg == WM_NCDESTROY {
        let state = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Editor;
        if !state.is_null() {
            let state = Rc::from_raw(state);
            state.closing.set(true);
            state.request.set(None);
            app::sdr_editor_closed(hwnd);
            if state.modal.replace(false) {
                editor_ui::restore_owner(state.owner, state.owner_focus, false);
            }
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(state) = editor(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_GETMINMAXINFO => {
            if lparam.0 != 0 {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let dpi = state.dpi.get();
                let (min_w, min_h) = window_outer_size(
                    scale_px(MIN_CLIENT_W, dpi),
                    scale_px(MIN_CLIENT_H, dpi),
                    STYLE,
                    EX_STYLE,
                    dpi,
                );
                info.ptMinTrackSize = POINT { x: min_w, y: min_h };
            }
            return LRESULT(0);
        }
        WM_SIZE if wparam.0 != SIZE_MINIMIZED as usize => {
            layout(hwnd, &state);
            return LRESULT(0);
        }
        DM_GETDEFID => return LRESULT(((DC_HASDEFID << 16) | IDOK.0 as usize) as isize),
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
            state.dpi.set(new_dpi);
            let old_font = state.font.replace(font(scale_px(14, new_dpi), 400));
            let old_title = state.title_font.replace(font(scale_px(20, new_dpi), 600));
            let old_sec = state.section_font.replace(font(scale_px(14, new_dpi), 600));
            let old_hint = state.hint_font.replace(font(scale_px(12, new_dpi), 400));
            for id in ALL_CONTROLS {
                let h = control(hwnd, id);
                if !h.0.is_null() {
                    let handle = match id {
                        LBL_TITLE => state.title_font.get(),
                        LBL_SUBTITLE | READING | TARGET_UNIT | STATUS => state.hint_font.get(),
                        _ => state.font.get(),
                    };
                    SendMessageW(h, WM_SETFONT, WPARAM(handle.0 as usize), LPARAM(0));
                }
            }
            for h in [old_font, old_title, old_sec, old_hint] {
                let _ = DeleteObject(h);
            }
            if lparam.0 != 0 {
                let bounds = &*(lparam.0 as *const RECT);
                let mut left = bounds.left;
                let mut top = bounds.top;
                let mut width = bounds.right - bounds.left;
                let mut height = bounds.bottom - bounds.top;
                if let Ok(work) = window_work_area(hwnd) {
                    let max_w = (work.right - work.left).max(1);
                    let max_h = (work.bottom - work.top).max(1);
                    width = width.min(max_w);
                    height = height.min(max_h);
                    left = left.clamp(work.left, work.right - width);
                    top = top.clamp(work.top, work.bottom - height);
                }
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    left,
                    top,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            layout(hwnd, &state);
            return LRESULT(0);
        }
        WM_HSCROLL => {
            let source = HWND(lparam.0 as *mut _);
            let slider = control(hwnd, SLIDER);
            if source == slider && !state.syncing.get() && !state.closing.get() {
                let code = (wparam.0 & 0xffff) as u32;
                if matches!(
                    code,
                    TB_THUMBTRACK
                        | TB_THUMBPOSITION
                        | TB_LINEUP
                        | TB_LINEDOWN
                        | TB_PAGEUP
                        | TB_PAGEDOWN
                        | TB_TOP
                        | TB_BOTTOM
                        | TB_ENDTRACK
                ) {
                    let pos = if matches!(code, TB_THUMBTRACK | TB_THUMBPOSITION) {
                        ((wparam.0 >> 16) as u16) as i32
                    } else {
                        SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32
                    };
                    let nits = slider_step_to_nits(pos);
                    state.syncing.set(true);
                    set_text(control(hwnd, TARGET), &nits.to_string());
                    state.syncing.set(false);
                    let _ = InvalidateRect(slider, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let notification = (wparam.0 >> 16) as u32;
            if id == IDCANCEL.0 && (notification == 0 || notification == BN_CLICKED) {
                close(hwnd, &state);
                return LRESULT(0);
            }
            if state.closing.get() || state.request.get().is_some() {
                return LRESULT(0);
            }
            match (id, notification) {
                (DISPLAY, CBN_SELCHANGE) => {
                    let index =
                        SendMessageW(control(hwnd, DISPLAY), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    if (0..state.displays.len() as isize).contains(&index)
                        && state.selected.get() != index as usize
                    {
                        state.selected.set(index as usize);
                        state.update.replace(None);
                        state.syncing.set(true);
                        set_text(control(hwnd, TARGET), "");
                        SendMessageW(control(hwnd, SLIDER), TBM_SETPOS, WPARAM(1), LPARAM(0));
                        state.syncing.set(false);
                        submit(hwnd, &state, Action::Refresh);
                    }
                }
                (TARGET, EN_CHANGE) if !state.syncing.get() => {
                    if let Ok(nits) = text(control(hwnd, TARGET)).trim().parse::<u32>() {
                        if (MIN_NITS..=MAX_NITS).contains(&nits) {
                            let slider = control(hwnd, SLIDER);
                            let step = nits_to_slider_step(nits);
                            state.syncing.set(true);
                            SendMessageW(slider, TBM_SETPOS, WPARAM(1), LPARAM(step as isize));
                            state.syncing.set(false);
                            let _ = InvalidateRect(slider, None, false);
                        }
                    }
                }
                (REFRESH, BN_CLICKED) => submit(hwnd, &state, Action::Refresh),
                (RESTORE, BN_CLICKED) if IsWindowEnabled(control(hwnd, RESTORE)).as_bool() => {
                    submit(hwnd, &state, Action::Restore);
                }
                (id, notification)
                    if id == IDOK.0
                        && (notification == 0 || notification == BN_CLICKED)
                        && IsWindowEnabled(control(hwnd, id)).as_bool() =>
                {
                    let expected_raw = state
                        .update
                        .borrow()
                        .as_ref()
                        .filter(|update| update.writable && !update.pending)
                        .and_then(|update| update.raw);
                    if let Some(expected_raw) = expected_raw {
                        let edit = control(hwnd, TARGET);
                        if let Some(nits) = target_nits(&text(edit)) {
                            submit(hwnd, &state, Action::Set { nits, expected_raw });
                        } else {
                            set_text(
                                control(hwnd, STATUS),
                                t(
                                    "请输入 80–480 nit 的整数，步长为 4 nit。",
                                    "Enter an integer from 80–480 nit in 4-nit steps.",
                                ),
                            );
                            let _ = SetFocus(edit);
                        }
                    }
                }
                _ => {}
            }
        }
        WM_CLOSE => close(hwnd, &state),
        WM_DESTROY => state.closing.set(true),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                if id == SLIDER {
                    return custom_draw_slider(draw, state.palette, state.dpi.get());
                }
                let footer_backdrop = editor_ui::footer_bg(state.palette);
                let style = match id {
                    x if x == IDOK.0 => Some((ButtonKind::Primary, true, state.palette.surface)),
                    REFRESH | RESTORE => Some((ButtonKind::Secondary, false, footer_backdrop)),
                    x if x == IDCANCEL.0 => Some((ButtonKind::Secondary, false, footer_backdrop)),
                    _ => None,
                };
                if let Some((kind, on_card, backdrop)) = style {
                    return editor_ui::custom_draw_button_with_backdrop(
                        draw,
                        state.palette,
                        state.dpi.get(),
                        state.font.get(),
                        kind,
                        on_card,
                        backdrop,
                    );
                }
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let (cards, headers, footer_y) = card_geometry(client, state.dpi.get());
            editor_ui::paint_surface_ex(
                hwnd,
                state.palette,
                state.dpi.get(),
                &cards,
                &headers,
                state.section_font.get(),
                Some(footer_y),
            );
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, state.palette.ink);
            SetBkColor(dc, editor_ui::edit_bg(state.palette));
            return LRESULT(state.control_brush.0 as isize);
        }
        WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, state.palette.ink);
            SetBkColor(dc, state.palette.surface);
            return LRESULT(state.surface.0 as isize);
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let is_disabled_edit = id == TARGET && !IsWindowEnabled(child).as_bool();
            let muted = matches!(id, LBL_SUBTITLE | READING | TARGET_UNIT | STATUS);
            SetTextColor(
                dc,
                if is_disabled_edit {
                    state.palette.disabled
                } else if muted {
                    state.palette.secondary
                } else {
                    state.palette.ink
                },
            );
            let (color, brush) = if id == STATUS {
                (editor_ui::footer_bg(state.palette), state.footer_brush)
            } else if matches!(id, LBL_TITLE | LBL_SUBTITLE) {
                (state.palette.bg, state.background)
            } else {
                (state.palette.surface, state.surface)
            };
            SetBkColor(dc, color);
            return LRESULT(brush.0 as isize);
        }
        WM_ERASEBKGND => return LRESULT(1),
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::{nearest_step_nits, nits_to_slider_step, slider_step_to_nits, target_nits};

    #[test]
    fn white_level_input_preserves_nits_and_rejects_out_of_step_values() {
        for nits in [80, 84, 252, 476, 480] {
            assert_eq!(target_nits(&nits.to_string()), Some(nits));
        }
        for input in ["", "79", "81", "100.5", "479", "481", "-4"] {
            assert_eq!(target_nits(input), None);
        }
    }

    #[test]
    fn non_step_raw_white_level_rounds_to_nearest_four_nit_step_within_bounds() {
        assert_eq!(nearest_step_nits(1000), 80);
        assert_eq!(nearest_step_nits(1763), 140);
        assert_eq!(nearest_step_nits(1775), 144);
        assert_eq!(nearest_step_nits(3000), 240);
        assert_eq!(nearest_step_nits(6000), 480);
        assert_eq!(nearest_step_nits(0), 80);
        assert_eq!(nearest_step_nits(9000), 480);
    }

    #[test]
    fn slider_step_and_nits_convert_and_clamp_accurately() {
        assert_eq!(slider_step_to_nits(0), 80);
        assert_eq!(slider_step_to_nits(12), 128);
        assert_eq!(slider_step_to_nits(50), 280);
        assert_eq!(slider_step_to_nits(100), 480);
        assert_eq!(slider_step_to_nits(-10), 80);
        assert_eq!(slider_step_to_nits(250), 480);

        assert_eq!(nits_to_slider_step(80), 0);
        assert_eq!(nits_to_slider_step(128), 12);
        assert_eq!(nits_to_slider_step(280), 50);
        assert_eq!(nits_to_slider_step(480), 100);
        assert_eq!(nits_to_slider_step(0), 0);
        assert_eq!(nits_to_slider_step(999), 100);
        assert_eq!(nits_to_slider_step(130), 13);
    }
}
