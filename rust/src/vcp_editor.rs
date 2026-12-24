//! Native secondary editor for monitor VCP controls.
//!
//! Application contract:
//! after `show`, store its handle and call `refresh`. Dispatch requests to the
//! worker and deliver each result to `complete` using its original ticket.

use crate::{
    antialias::FluentIcon,
    app,
    editor_ui::{self, ButtonKind, SectionHeader},
    panel,
    theme::Palette,
    win::*,
};
use sog::{
    config::{valid_display_id, Config},
    i18n::{self, t, tr, Locale},
    native::DisplayInfo,
    vcp::{is_custom_vcp_code, VcpProperty, VcpReading, VcpReport},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{SetWindowTheme, EM_SETLIMITTEXT, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Request {
    Refresh,
    ReadCustom(u8),
    Apply {
        code: u8,
        value: u32,
        expected_current: Option<u32>,
        expected_maximum: Option<u32>,
    },
    Recover,
}

/// Passed to `app::submit_vcp_editor(hwnd, command) -> Result<(), String>`.
pub(crate) struct Command {
    pub(crate) ticket: u64,
    pub(crate) device_id: String,
    pub(crate) request: Request,
}

/// Writable controls are explicitly enabled by the worker. `pending` carries
/// codes that can be recovered even when the current capability query fails.
#[derive(Clone)]
pub(crate) struct Update {
    pub(crate) report: Result<VcpReport, String>,
    pub(crate) writable: Vec<u8>,
    pub(crate) pending: Vec<u8>,
    pub(crate) message: String,
}

const HEADING: i32 = 340;
const DISPLAY: i32 = 341;
const IDENTITY: i32 = 342;
const DETAILS: i32 = 343;
const STATUS: i32 = 344;
const REFRESH: i32 = 345;
const RECOVER: i32 = 346;
const SUBTITLE: i32 = 347;
const INPUT_LABEL: i32 = 357;
const INPUT_PICKER: i32 = 358;
const INPUT_SWITCH: i32 = 359;
const CUSTOM_PICKER: i32 = 360;
const CUSTOM_VALUE: i32 = 361;
const CUSTOM_APPLY: i32 = 362;
const CUSTOM_LABEL: i32 = 363;

const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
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

const PREF_CLIENT_W: i32 = 580;
const PREF_CLIENT_H: i32 = 520;
const MIN_CLIENT_W: i32 = 480;
const MIN_CLIENT_H: i32 = 450;

static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct Row {
    code: u8,
    label: i32,
    edit: i32,
    apply: i32,
}

const ROWS: [Row; 2] = [
    Row {
        code: 0x12,
        label: 351,
        edit: 352,
        apply: 353,
    },
    Row {
        code: 0x62,
        label: 354,
        edit: 355,
        apply: 356,
    },
];

struct Editor {
    owner: HWND,
    focus: HWND,
    palette: Palette,
    background: HBRUSH,
    surface: HBRUSH,
    control_brush: HBRUSH,
    footer_brush: HBRUSH,
    title: Cell<HFONT>,
    section_font: Cell<HFONT>,
    font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    mono_font: Cell<HFONT>,
    dpi: Cell<u32>,
    displays: Vec<(String, String)>,
    current: Cell<usize>,
    custom_code: Cell<Option<u8>>,
    request: Cell<Option<u64>>,
    update: RefCell<Option<Update>>,
    confirming: Cell<bool>,
    closing: Cell<bool>,
    modal: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.control_brush);
            let _ = DeleteObject(self.footer_brush);
            let _ = DeleteObject(self.title.get());
            let _ = DeleteObject(self.section_font.get());
            let _ = DeleteObject(self.font.get());
            let _ = DeleteObject(self.hint_font.get());
            let _ = DeleteObject(self.mono_font.get());
        }
    }
}

unsafe fn editor(hwnd: HWND) -> Option<Rc<Editor>> {
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Editor;
    if state.is_null() {
        return None;
    }
    // A synchronous Win32 callback can close the window before its caller returns.
    Rc::increment_strong_count(state);
    Some(Rc::from_raw(state))
}

unsafe fn control(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id).unwrap_or_default()
}

fn scale_px(value: i32, dpi: u32) -> i32 {
    editor_ui::scale(value, dpi)
}

unsafe fn mono_font(px: i32) -> HFONT {
    // DEFAULT_CHARSET (1), CLEARTYPE_QUALITY (5), FIXED_PITCH | FF_MODERN (0x31).
    CreateFontW(-px, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0x31, w!("Consolas"))
}

fn property_label(property: VcpProperty, locale: Locale) -> &'static str {
    match property {
        VcpProperty::Contrast => tr(locale, "对比度", "Contrast"),
        VcpProperty::Volume => tr(locale, "音量", "Volume"),
        VcpProperty::PowerState => tr(locale, "电源状态", "Power state"),
        VcpProperty::InputSource => tr(locale, "输入源", "Input source"),
        VcpProperty::SdrWhiteLevel => tr(locale, "HDR/SDR 白级", "HDR/SDR white level"),
        VcpProperty::Custom(_) => tr(locale, "自定义 VCP", "Custom VCP"),
    }
}

/// Format an MCCS VCP 0x60 input source value with a short port name for compact UI pills.
pub(crate) fn mccs_input_short_label(code: u32) -> String {
    match code {
        0x01 => "VGA 1".into(),
        0x02 => "VGA 2".into(),
        0x03 => "DVI 1".into(),
        0x04 => "DVI 2".into(),
        0x0F => "DP 1".into(),
        0x10 => "DP 2".into(),
        0x11 => "HDMI 1".into(),
        0x12 => "HDMI 2".into(),
        0x13 => "HDMI 3".into(),
        0x14 => "HDMI 4".into(),
        0x1B => "USB-C".into(),
        _ => format!("0x{code:02X}"),
    }
}

fn strip_display_prefix(id: &str) -> &str {
    if let Some((prefix, rest)) = id.split_once(':') {
        if prefix.eq_ignore_ascii_case("ddc") || prefix.eq_ignore_ascii_case("hdr") {
            return rest;
        }
    }
    id
}

fn same_editor_display(row_id: &str, candidate: &str) -> bool {
    let a = strip_display_prefix(row_id);
    let b = strip_display_prefix(candidate);
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

/// Format an MCCS VCP 0x60 input source value with a human-friendly port name.
fn mccs_input_label(code: u32, _locale: Locale) -> String {
    match code {
        0x01 => "VGA 1 (0x01)".into(),
        0x02 => "VGA 2 (0x02)".into(),
        0x03 => "DVI 1 (0x03)".into(),
        0x04 => "DVI 2 (0x04)".into(),
        0x0F => "DisplayPort 1 (0x0F)".into(),
        0x10 => "DisplayPort 2 (0x10)".into(),
        0x11 => "HDMI 1 (0x11)".into(),
        0x12 => "HDMI 2 (0x12)".into(),
        0x13 => "HDMI 3 (0x13)".into(),
        0x14 => "HDMI 4 (0x14)".into(),
        0x1B => "USB-C (0x1B)".into(),
        _ => format!("0x{code:02X}"),
    }
}

unsafe fn add(
    hwnd: HWND,
    state: &Editor,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: WINDOW_STYLE,
) -> Result<HWND, String> {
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
    for display in displays {
        if display.internal || !valid_display_id(&display.id) {
            continue;
        }
        if rows
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&display.id))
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
        rows.push((display.id.clone(), label));
    }
    if rows.is_empty() {
        return Err(t(
            "高级显示属性需要已连接的外接显示器",
            "Advanced Display Properties requires a connected external monitor.",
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
            "当前显示区域过小，无法打开高级显示属性",
            "Display work area is too small to open Advanced Display Properties.",
        )
    })?;

    let initial_index = match initial_device_id {
        Some(target) => rows
            .iter()
            .position(|(id, _)| same_editor_display(id, target))
            .ok_or_else(|| {
                t(
                    "找不到指定的外接显示器",
                    "Could not find the specified external monitor.",
                )
                .to_string()
            })?,
        None => 0,
    };
    register("SOGRustVcpEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        control_brush: CreateSolidBrush(editor_ui::edit_bg(palette)),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(palette)),
        title: Cell::new(font(scale(20), 600)),
        section_font: Cell::new(font(scale(14), 600)),
        font: Cell::new(font(scale(14), 400)),
        hint_font: Cell::new(font(scale(12), 400)),
        mono_font: Cell::new(mono_font(scale(12))),
        dpi: Cell::new(dpi),
        displays: rows,
        current: Cell::new(initial_index),
        custom_code: Cell::new(None),
        request: Cell::new(None),
        update: RefCell::new(None),
        confirming: Cell::new(false),
        closing: Cell::new(false),
        modal: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustVcpEditor"),
        PCWSTR(wide(t("高级显示属性", "Advanced Display Properties")).as_ptr()),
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
        let old_title = state.title.replace(font(scale_px(20, actual_dpi), 600));
        let old_sec = state
            .section_font
            .replace(font(scale_px(14, actual_dpi), 600));
        let old_font = state.font.replace(font(scale_px(14, actual_dpi), 400));
        let old_hint = state.hint_font.replace(font(scale_px(12, actual_dpi), 400));
        let old_mono = state.mono_font.replace(mono_font(scale_px(12, actual_dpi)));
        for h in [old_title, old_sec, old_font, old_hint, old_mono] {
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
            "高级显示属性窗口已关闭",
            "Advanced Display Properties window was closed.",
        )
        .into());
    }
    Ok(hwnd)
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [SectionHeader<'static>; 2], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(18);
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(70));
    let header_h = s(58) + extra / 10;
    let footer_h = s(54) + extra / 35;
    let footer_y = (client.bottom - footer_h).max(header_h + s(320));
    let card_gap = s(10) + extra / 35;
    let bottom_gap = s(10) + extra / 35;
    let card_w = (client.right - pad * 2).max(1);
    let row_h = s(30);
    let row_gap = s(6) + extra / 24;
    let c1_h = s(36) + row_h + s(4) + s(18) + s(8) + row_h * 4 + row_gap * 3 + s(12);
    let card1 = rect(pad, header_h, card_w, c1_h);
    let c2_top = card1.bottom + card_gap;
    let c2_h = (footer_y - bottom_gap - c2_top).max(s(72));
    let card2 = rect(pad, c2_top, card_w, c2_h);
    let headers = [
        SectionHeader {
            area: rect(
                card1.left + s(14),
                card1.top + s(10),
                (card_w - s(28)).max(1),
                s(20),
            ),
            title: t("显示器与硬件控制", "Display & Controls"),
            icon: Some(FluentIcon::Display),
        },
        SectionHeader {
            area: rect(
                card2.left + s(14),
                card2.top + s(10),
                (card_w - s(28)).max(1),
                s(20),
            ),
            title: t("能力与声明代码", "Capabilities"),
            icon: Some(FluentIcon::Settings),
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
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(70));
    let ([card1, card2], _, footer_y) = card_geometry(client, dpi);

    let in_pad = s(14);
    let r_left = card1.left + in_pad;
    let r_right = card1.right - in_pad;
    let in_w = (r_right - r_left).max(1);
    let row_h = s(30);
    let row_gap = s(6) + extra / 24;
    let step = row_h + row_gap;

    let disp_y = card1.top + s(36);
    let ident_y = disp_y + row_h + s(4);
    let y0 = ident_y + s(18) + s(8);

    let btn_w = s(76);
    let edit_w = s(72);
    let gap = s(8);
    let btn_x = r_right - btn_w;
    let edit_x = btn_x - gap - edit_w;
    let input_w = (in_w * 35 / 100).clamp(s(154), s(192));
    let input_x = btn_x - gap - input_w;
    let custom_combo_w = s(96);
    let custom_combo_x = edit_x - gap - custom_combo_w;

    let details_top = card2.top + s(36);
    let details_h = (card2.bottom - s(12) - details_top).max(s(36));

    // Footer strip
    let f_btn_h = s(32);
    let f_btn_y = footer_y + ((client.bottom - footer_y - f_btn_h) / 2).max(s(8));
    let util_w = s(88);
    let close_w = s(82);
    let refresh_x = pad;
    let recover_x = refresh_x + util_w + s(8);
    let close_x = client.right - pad - close_w;
    let status_x = recover_x + util_w + s(10);
    let status_w = (close_x - s(10) - status_x).max(1);

    let title_y = s(10) + extra / 35;
    let sub_y = title_y + s(26);

    let mv = |id: i32, area: RECT| {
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
    };

    mv(
        HEADING,
        rect(pad, title_y, (client.right - pad * 2).max(1), s(26)),
    );
    mv(
        SUBTITLE,
        rect(pad, sub_y, (client.right - pad * 2).max(1), s(18)),
    );
    mv(DISPLAY, rect(r_left, disp_y, in_w, s(216)));
    mv(IDENTITY, rect(r_left, ident_y, in_w, s(18)));

    for (index, row) in ROWS.iter().enumerate() {
        let y = y0 + step * index as i32;
        mv(
            row.label,
            rect(r_left, y, (edit_x - gap - r_left).max(s(80)), row_h),
        );
        mv(row.edit, rect(edit_x, y, edit_w, row_h));
        mv(row.apply, rect(btn_x, y, btn_w, row_h));
    }

    let y_input = y0 + step * 2;
    mv(
        INPUT_LABEL,
        rect(r_left, y_input, (input_x - gap - r_left).max(s(80)), row_h),
    );
    mv(INPUT_PICKER, rect(input_x, y_input, input_w, s(180)));
    mv(INPUT_SWITCH, rect(btn_x, y_input, btn_w, row_h));

    let y_custom = y0 + step * 3;
    mv(
        CUSTOM_LABEL,
        rect(
            r_left,
            y_custom,
            (custom_combo_x - gap - r_left).max(s(80)),
            row_h,
        ),
    );
    mv(
        CUSTOM_PICKER,
        rect(custom_combo_x, y_custom, custom_combo_w, s(180)),
    );
    mv(CUSTOM_VALUE, rect(edit_x, y_custom, edit_w, row_h));
    mv(CUSTOM_APPLY, rect(btn_x, y_custom, btn_w, row_h));

    mv(DETAILS, rect(r_left, details_top, in_w, details_h));

    mv(REFRESH, rect(refresh_x, f_btn_y, util_w, f_btn_h));
    mv(RECOVER, rect(recover_x, f_btn_y, util_w, f_btn_h));
    mv(STATUS, rect(status_x, f_btn_y, status_w, f_btn_h));
    mv(IDCANCEL.0, rect(close_x, f_btn_y, close_w, f_btn_h));

    for combo_id in [DISPLAY, INPUT_PICKER, CUSTOM_PICKER] {
        let combo = control(hwnd, combo_id);
        editor_ui::style_combo(combo, state.palette);
        editor_ui::set_combo_height(combo, row_h);
    }
    for edit_id in ROWS
        .iter()
        .map(|row| row.edit)
        .chain(std::iter::once(CUSTOM_VALUE))
    {
        editor_ui::style_edit(
            control(hwnd, edit_id),
            state.palette,
            dpi,
            state.font.get(),
            true,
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
    let heading = add(
        hwnd,
        state,
        HEADING,
        tr(locale, "高级显示属性", "Advanced Display Properties"),
        w!("STATIC"),
        STATIC_LITERAL,
    )?;
    SendMessageW(
        heading,
        WM_SETFONT,
        WPARAM(state.title.get().0 as usize),
        LPARAM(0),
    );
    let subtitle = add(
        hwnd,
        state,
        SUBTITLE,
        tr(
            locale,
            "通过 DDC/CI 读取并调节外接显示器的对比度、音量、输入源与厂商 VCP 代码。",
            "Read and adjust external monitor contrast, volume, input source, and custom VCP codes.",
        ),
        w!("STATIC"),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        subtitle,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    let picker = add(hwnd, state, DISPLAY, "", w!("COMBOBOX"), COMBO_STYLE)?;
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
                "无法填充外接显示器列表",
                "Failed to populate external monitor list.",
            )
            .into());
        }
    }
    let initial = state.current.get();
    SendMessageW(picker, CB_SETCURSEL, WPARAM(initial), LPARAM(0));

    let identity = add(
        hwnd,
        state,
        IDENTITY,
        &state.displays[initial].0,
        w!("STATIC"),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        identity,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    for row in &ROWS {
        add(
            hwnd,
            state,
            row.label,
            property_label(VcpProperty::from_code(row.code), locale),
            w!("STATIC"),
            STATIC_STATUS,
        )?;
        let edit = add(
            hwnd,
            state,
            row.edit,
            "",
            w!("EDIT"),
            WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32),
        )?;
        SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(10), LPARAM(0));
        add(
            hwnd,
            state,
            row.apply,
            tr(locale, "应用", "Apply"),
            w!("BUTTON"),
            WS_TABSTOP,
        )?;
    }

    add(
        hwnd,
        state,
        INPUT_LABEL,
        tr(locale, "输入源", "Input source"),
        w!("STATIC"),
        STATIC_STATUS,
    )?;
    add(hwnd, state, INPUT_PICKER, "", w!("COMBOBOX"), COMBO_STYLE)?;
    add(
        hwnd,
        state,
        INPUT_SWITCH,
        tr(locale, "切换", "Switch"),
        w!("BUTTON"),
        WS_TABSTOP,
    )?;

    add(
        hwnd,
        state,
        CUSTOM_LABEL,
        tr(locale, "自定义 VCP", "Custom VCP"),
        w!("STATIC"),
        STATIC_STATUS,
    )?;
    add(hwnd, state, CUSTOM_PICKER, "", w!("COMBOBOX"), COMBO_STYLE)?;
    let custom_edit = add(
        hwnd,
        state,
        CUSTOM_VALUE,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32),
    )?;
    SendMessageW(custom_edit, EM_SETLIMITTEXT, WPARAM(5), LPARAM(0));
    add(
        hwnd,
        state,
        CUSTOM_APPLY,
        tr(locale, "应用", "Apply"),
        w!("BUTTON"),
        WS_TABSTOP,
    )?;

    let details_box = add(
        hwnd,
        state,
        DETAILS,
        "",
        w!("EDIT"),
        WS_TABSTOP
            | WS_VSCROLL
            | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
    )?;
    SendMessageW(
        details_box,
        WM_SETFONT,
        WPARAM(state.mono_font.get().0 as usize),
        LPARAM(0),
    );
    let details_theme = if state.palette.dark {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };
    let _ = SetWindowTheme(details_box, details_theme, PCWSTR::null());

    let status = add(hwnd, state, STATUS, "", w!("STATIC"), STATIC_STATUS)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    for (id, label) in [
        (REFRESH, tr(locale, "刷新读数", "Refresh")),
        (RECOVER, tr(locale, "恢复原值", "Restore")),
        (IDCANCEL.0, tr(locale, "关闭", "Close")),
    ] {
        add(hwnd, state, id, label, w!("BUTTON"), WS_TABSTOP)?;
    }

    layout(hwnd, state);
    render(hwnd, state, true);
    Ok(())
}

fn row_reading(update: Option<&Update>, row: Row, locale: Locale) -> (String, Option<u32>) {
    let name = property_label(VcpProperty::from_code(row.code), locale);
    let Some(report) = update.and_then(|update| update.report.as_ref().ok()) else {
        return (name.into(), None);
    };
    if !report.advertised.iter().any(|entry| entry.code == row.code) {
        return (
            format!("{name} · {}", tr(locale, "未声明", "Not advertised")),
            None,
        );
    }
    match report.readbacks.iter().find(|entry| entry.code == row.code) {
        Some(result) => match &result.value {
            Ok(reading) => match reading.maximum {
                Some(maximum) if maximum > 0 && reading.current <= maximum => (
                    format!("{name} · {} / {maximum}", reading.current),
                    Some(reading.current),
                ),
                _ => (
                    match locale {
                        Locale::Zh => format!("{name} · {}（范围未知）", reading.current),
                        Locale::En => format!("{name} · {} (unknown range)", reading.current),
                    },
                    None,
                ),
            },
            Err(_) => (
                format!("{name} · {}", tr(locale, "读取失败", "Read failed")),
                None,
            ),
        },
        None => (
            format!("{name} · {}", tr(locale, "未读取", "Not read")),
            None,
        ),
    }
}

fn input_reading(update: Option<&Update>) -> (Option<u32>, &[u8]) {
    let Some(report) = update.and_then(|update| update.report.as_ref().ok()) else {
        return (None, &[]);
    };
    let current = report
        .readbacks
        .iter()
        .find(|entry| entry.code == 0x60)
        .and_then(|entry| entry.value.as_ref().ok())
        .map(|reading| reading.current);
    let values = report
        .advertised
        .iter()
        .find(|entry| entry.code == 0x60)
        .and_then(|entry| entry.values.as_deref())
        .unwrap_or_default();
    (current, values)
}

fn custom_reading(update: Option<&Update>, code: u8) -> Option<&VcpReading> {
    update?
        .report
        .as_ref()
        .ok()?
        .readbacks
        .iter()
        .find(|entry| entry.code == code)?
        .value
        .as_ref()
        .ok()
}

fn details(update: Option<&Update>, locale: Locale) -> String {
    let Some(update) = update else {
        return String::new();
    };
    let Ok(report) = &update.report else {
        return String::new();
    };
    let mut lines = Vec::new();
    if let Some(entry) = report
        .readbacks
        .iter()
        .find(|entry| is_custom_vcp_code(entry.code))
    {
        let label = match locale {
            Locale::Zh => format!("自定义 VCP 0x{:02X}", entry.code),
            Locale::En => format!("Custom VCP 0x{:02X}", entry.code),
        };
        lines.push(match &entry.value {
            Ok(reading) => match reading.maximum {
                Some(maximum) => match locale {
                    Locale::Zh => {
                        format!("{label} · 当前 {} · 范围 0–{maximum}", reading.current)
                    }
                    Locale::En => {
                        format!("{label} · current {} · range 0–{maximum}", reading.current)
                    }
                },
                None => format!(
                    "{label} · {}",
                    tr(locale, "无有效连续量程", "No valid continuous range")
                ),
            },
            Err(error) => format!("{label} · {error}"),
        });
    }
    for readback in &report.readbacks {
        let property = VcpProperty::from_code(readback.code);
        let name = property_label(property, locale);
        match &readback.value {
            _ if is_custom_vcp_code(readback.code) => {}
            Err(error) => lines.push(format!("{name} · {error}")),
            Ok(reading) if readback.code == 0xD6 => {
                let values = report
                    .advertised
                    .iter()
                    .find(|entry| entry.code == readback.code)
                    .and_then(|entry| entry.values.as_deref());
                let current = match locale {
                    Locale::Zh => format!("{name} · 0x{:02X}（只读）", reading.current),
                    Locale::En => format!("{name} · 0x{:02X} (read-only)", reading.current),
                };
                let sep = tr(locale, "、", ", ");
                lines.push(match values {
                    Some(values) if !values.is_empty() => format!(
                        "{current} · {} {}",
                        tr(locale, "档位", "modes"),
                        values
                            .iter()
                            .map(|value| format!("{value:02X}"))
                            .collect::<Vec<_>>()
                            .join(sep)
                    ),
                    _ => current,
                });
            }
            Ok(_) => {}
        }
    }
    let other = report
        .advertised
        .iter()
        .filter(|entry| !matches!(entry.code, 0x12 | 0x60 | 0x62 | 0xD6))
        .map(|entry| format!("{:02X}", entry.code))
        .collect::<Vec<_>>();
    if !other.is_empty() {
        let sep = tr(locale, "、", ", ");
        lines.push(format!(
            "{} · {}",
            tr(locale, "其他已声明代码", "Other advertised codes"),
            other.join(sep)
        ));
    }
    lines.join("\r\n")
}

unsafe fn render(hwnd: HWND, state: &Editor, reset_fields: bool) {
    let _batch = WindowRedrawBatch::new(hwnd);
    let locale = i18n::current();
    // Extract all values and release the state borrow before sending Win32 messages.
    let selected = state.custom_code.get();
    let (rows, input, custom, details_text, pending, message) = {
        let update = state.update.borrow();
        let update = update.as_ref();
        let rows = ROWS.map(|row| {
            let (label, value) = row_reading(update, row, locale);
            let writable = update.is_some_and(|update| {
                update.writable.contains(&row.code) && !update.pending.contains(&row.code)
            });
            (row, label, value, writable)
        });
        let pending = update.is_some_and(|update| !update.pending.is_empty());
        let (input_current, input_values) = input_reading(update);
        let input_enabled =
            update.is_some_and(|update| update.writable.contains(&0x60)) && input_values.len() > 1;
        let custom_codes = update
            .and_then(|update| update.report.as_ref().ok())
            .map(|report| {
                report
                    .advertised
                    .iter()
                    .filter(|feature| feature.is_custom_candidate())
                    .map(|feature| feature.code)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let custom_value = selected
            .and_then(|code| custom_reading(update, code))
            .filter(|reading| reading.maximum.is_some())
            .map(|reading| reading.current);
        let custom_enabled = custom_value.is_some()
            && selected
                .is_some_and(|code| update.is_some_and(|update| update.writable.contains(&code)));
        let message = update.map_or_else(String::new, |update| {
            let error = update.report.as_ref().err().map(String::as_str);
            match (update.message.as_str(), error) {
                ("", Some(error)) => match locale {
                    Locale::Zh => format!("读取失败。{error}"),
                    Locale::En => format!("Read failed. {error}"),
                },
                (message, Some(error)) if !message.contains(error) => match locale {
                    Locale::Zh => format!("{message} 读数不可用。{error}"),
                    Locale::En => format!("{message} Reading unavailable. {error}"),
                },
                (message, _) => message.to_string(),
            }
        });
        (
            rows,
            (input_current, input_values.to_vec(), input_enabled),
            (custom_codes, custom_value, custom_enabled),
            details(update, locale),
            pending,
            message,
        )
    };
    let (codes, value, mut enabled) = custom;
    if reset_fields && selected.is_some_and(|code| !codes.contains(&code)) {
        state.custom_code.set(None);
        enabled = false;
    }
    let busy = state.request.get().is_some();
    let _ = EnableWindow(control(hwnd, DISPLAY), !busy);
    let _ = EnableWindow(control(hwnd, REFRESH), !busy);
    let _ = EnableWindow(control(hwnd, RECOVER), pending && !busy);
    for (row, label, value, writable) in rows {
        let editable = value.is_some() && writable && !busy;
        set_text(control(hwnd, row.label), &label);
        if reset_fields {
            let value = value.map_or_else(String::new, |value| value.to_string());
            set_text(control(hwnd, row.edit), &value);
        }
        let _ = EnableWindow(control(hwnd, row.edit), editable);
        let _ = EnableWindow(control(hwnd, row.apply), editable);
    }
    let (input_current, input_values, input_enabled) = input;
    let input_label = input_current.map_or_else(
        || tr(locale, "输入源 · 暂无读数", "Input · No reading").into(),
        |value| {
            let friendly = mccs_input_label(value, locale);
            match locale {
                Locale::Zh => format!("输入源 · 当前 {friendly}"),
                Locale::En => format!("Input · {friendly}"),
            }
        },
    );
    set_text(control(hwnd, INPUT_LABEL), &input_label);
    let picker = control(hwnd, INPUT_PICKER);
    if reset_fields {
        SendMessageW(picker, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for value in &input_values {
            let friendly = mccs_input_label(u32::from(*value), locale);
            SendMessageW(
                picker,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(&friendly).as_ptr() as isize),
            );
        }
        if let Some(index) = input_values
            .iter()
            .position(|value| Some(u32::from(*value)) == input_current)
        {
            SendMessageW(picker, CB_SETCURSEL, WPARAM(index), LPARAM(0));
        }
    }
    let _ = EnableWindow(picker, input_enabled && !busy);
    let _ = EnableWindow(control(hwnd, INPUT_SWITCH), input_enabled && !busy);
    let picker = control(hwnd, CUSTOM_PICKER);
    if reset_fields {
        let selected = state.custom_code.get();
        SendMessageW(picker, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        let placeholder = if codes.is_empty() {
            tr(locale, "无可用代码", "No codes")
        } else {
            tr(locale, "选择代码", "Select code")
        };
        SendMessageW(
            picker,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(placeholder).as_ptr() as isize),
        );
        let mut selected_row = 0;
        for code in &codes {
            let index = SendMessageW(
                picker,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(&format!("0x{code:02X}")).as_ptr() as isize),
            )
            .0;
            if index >= 0 {
                SendMessageW(
                    picker,
                    CB_SETITEMDATA,
                    WPARAM(index as usize),
                    LPARAM(*code as isize),
                );
                if selected == Some(*code) {
                    selected_row = index as usize;
                }
            }
        }
        SendMessageW(picker, CB_SETCURSEL, WPARAM(selected_row), LPARAM(0));
        let value = value.map_or_else(String::new, |value| value.to_string());
        set_text(control(hwnd, CUSTOM_VALUE), &value);
    }
    let _ = EnableWindow(picker, !codes.is_empty() && !busy);
    let _ = EnableWindow(control(hwnd, CUSTOM_VALUE), enabled && !busy);
    let _ = EnableWindow(control(hwnd, CUSTOM_APPLY), enabled && !busy);
    set_text(control(hwnd, DETAILS), &details_text);
    let message = if busy {
        tr(locale, "正在等待显示器响应…", "Waiting for monitor…").into()
    } else if pending {
        match locale {
            Locale::Zh => format!("有待恢复的原值。{message}"),
            Locale::En => format!("Pending restore available. {message}"),
        }
    } else {
        message
    };
    set_text(control(hwnd, STATUS), &message);
}

unsafe fn confirm_input(hwnd: HWND, state: &Editor) {
    let locale = i18n::current();
    let index = SendMessageW(
        control(hwnd, INPUT_PICKER),
        CB_GETCURSEL,
        WPARAM(0),
        LPARAM(0),
    )
    .0;
    let selection = {
        let update = state.update.borrow();
        let (current, values) = input_reading(update.as_ref());
        current.zip(values.get(index as usize).copied())
    };
    let Some((current, target)) = selection else {
        return;
    };
    if current == u32::from(target) {
        set_text(
            control(hwnd, STATUS),
            tr(
                locale,
                "所选输入源已在使用。",
                "Selected input is already active.",
            ),
        );
        return;
    }
    let (confirmed_device_id, display) = {
        let entry = &state.displays[state.current.get()];
        (entry.0.clone(), entry.1.clone())
    };
    let cur_label = mccs_input_label(current, locale);
    let dst_label = mccs_input_label(u32::from(target), locale);
    let prompt = match locale {
        Locale::Zh => format!(
            "{display}\n当前输入源 {cur_label}，切换到 {dst_label}？\n\n切换后显示器可能暂时离线。可用显示器按键切回，再恢复原值。"
        ),
        Locale::En => format!(
            "{display}\nSwitch input from {cur_label} to {dst_label}?\n\nThe display may temporarily disconnect. Use monitor buttons to switch back if needed."
        ),
    };
    let message = wide(&prompt);
    let caption = wide(tr(locale, "确认切换输入源", "Confirm Input Switch"));
    state.confirming.set(true);
    let answer = MessageBoxW(
        hwnd,
        PCWSTR(message.as_ptr()),
        PCWSTR(caption.as_ptr()),
        MB_YESNO | MB_DEFBUTTON2,
    );
    state.confirming.set(false);
    if answer == IDYES {
        submit_for_device(
            hwnd,
            state,
            confirmed_device_id,
            Request::Apply {
                code: 0x60,
                value: u32::from(target),
                expected_current: Some(current),
                expected_maximum: None,
            },
        );
    }
}

unsafe fn select_custom(hwnd: HWND, state: &Editor) {
    let picker = control(hwnd, CUSTOM_PICKER);
    let index = SendMessageW(picker, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    let code = if index > 0 {
        let data = SendMessageW(picker, CB_GETITEMDATA, WPARAM(index as usize), LPARAM(0)).0;
        u8::try_from(data)
            .ok()
            .filter(|code| is_custom_vcp_code(*code))
    } else {
        None
    };
    state.custom_code.set(code);
    if let Some(code) = code {
        submit(hwnd, state, Request::ReadCustom(code));
    } else {
        render(hwnd, state, true);
    }
}

unsafe fn confirm_custom(hwnd: HWND, state: &Editor) {
    let locale = i18n::current();
    let Some(code) = state.custom_code.get() else {
        return;
    };
    let reading = {
        let update = state.update.borrow();
        custom_reading(update.as_ref(), code)
            .and_then(|reading| reading.maximum.map(|maximum| (reading.current, maximum)))
    };
    let Some((current, maximum)) = reading else {
        return;
    };
    let Ok(value) = text(control(hwnd, CUSTOM_VALUE)).trim().parse::<u32>() else {
        set_text(
            control(hwnd, STATUS),
            tr(locale, "请输入非负整数。", "Enter a non-negative integer."),
        );
        return;
    };
    if value > maximum {
        let msg = match locale {
            Locale::Zh => format!("请输入 0–{maximum} 范围内的值。"),
            Locale::En => format!("Enter a value between 0 and {maximum}."),
        };
        set_text(control(hwnd, STATUS), &msg);
        return;
    }
    if value == current {
        set_text(
            control(hwnd, STATUS),
            tr(
                locale,
                "该属性已经使用这个值。",
                "Property already has this value.",
            ),
        );
        return;
    }
    let (confirmed_device_id, display) = {
        let entry = &state.displays[state.current.get()];
        (entry.0.clone(), entry.1.clone())
    };
    let prompt = match locale {
        Locale::Zh => format!(
            "{display}\n将 VCP 0x{code:02X} 从 {current} 改为 {value}（范围 0–{maximum}）？\n\n请先核对显示器文档中的代码用途。"
        ),
        Locale::En => format!(
            "{display}\nChange VCP 0x{code:02X} from {current} to {value} (range 0–{maximum})?\n\nVerify this vendor code in your monitor documentation first."
        ),
    };
    let message = wide(&prompt);
    let caption = wide(tr(locale, "确认写入厂商属性", "Confirm Custom VCP Write"));
    state.confirming.set(true);
    let answer = MessageBoxW(
        hwnd,
        PCWSTR(message.as_ptr()),
        PCWSTR(caption.as_ptr()),
        MB_YESNO | MB_DEFBUTTON2,
    );
    state.confirming.set(false);
    if answer == IDYES {
        submit_for_device(
            hwnd,
            state,
            confirmed_device_id,
            Request::Apply {
                code,
                value,
                expected_current: Some(current),
                expected_maximum: Some(maximum),
            },
        );
    }
}

unsafe fn submit(hwnd: HWND, state: &Editor, request: Request) {
    let device_id = state.displays[state.current.get()].0.clone();
    submit_for_device(hwnd, state, device_id, request);
}

unsafe fn submit_for_device(hwnd: HWND, state: &Editor, device_id: String, request: Request) {
    if state.closing.get() || state.request.get().is_some() {
        return;
    }
    let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
    state.request.set(Some(ticket));
    render(hwnd, state, false);
    if state.closing.get() {
        return;
    }
    if let Err(error) = app::submit_vcp_editor(
        hwnd,
        Command {
            ticket,
            device_id,
            request,
        },
    ) {
        state.request.set(None);
        render(hwnd, state, false);
        if !state.closing.get() {
            set_text(control(hwnd, STATUS), &error);
        }
    }
}

pub(crate) unsafe fn select_display(hwnd: HWND, device_id: &str) -> bool {
    let Some(state) = editor(hwnd) else {
        return false;
    };
    if state.closing.get() || state.request.get().is_some() || state.confirming.get() {
        return false;
    }
    let Some(index) = state
        .displays
        .iter()
        .position(|(id, _)| same_editor_display(id, device_id))
    else {
        return false;
    };
    if state.current.get() == index {
        return true;
    }
    state.current.set(index);
    state.custom_code.set(None);
    SendMessageW(
        control(hwnd, DISPLAY),
        CB_SETCURSEL,
        WPARAM(index),
        LPARAM(0),
    );
    let selected_id = state.displays[index].0.clone();
    set_text(control(hwnd, IDENTITY), &selected_id);
    if let Some(mut cached) = app::cached_vcp_update(&selected_id) {
        let locale = i18n::current();
        cached.message = tr(
            locale,
            "已从缓存加载（0 ms），点击「刷新」可重新读取显示器。",
            "Loaded from cache (0 ms). Click Refresh to re-read monitor.",
        )
        .into();
        state.update.replace(Some(cached));
        render(hwnd, &state, true);
    } else {
        state.update.replace(None);
        render(hwnd, &state, true);
        submit(hwnd, &state, Request::Refresh);
    }
    true
}

#[allow(dead_code)]
pub(crate) unsafe fn refresh(hwnd: HWND) {
    if let Some(state) = editor(hwnd) {
        submit(hwnd, &state, Request::Refresh);
    }
}

pub(crate) unsafe fn load_or_refresh(hwnd: HWND) {
    let Some(state) = editor(hwnd) else {
        return;
    };
    let Some((device_id, _)) = state.displays.get(state.current.get()) else {
        return;
    };
    if let Some(mut cached) = app::cached_vcp_update(device_id) {
        let locale = i18n::current();
        cached.message = tr(
            locale,
            "已从缓存加载（0 ms），点击「刷新」可重新读取显示器。",
            "Loaded from cache (0 ms). Click Refresh to re-read monitor.",
        )
        .into();
        state.request.set(None);
        state.update.replace(Some(cached));
        render(hwnd, &state, true);
        if !state.closing.get() && state.modal.get() && GetFocus().0.is_null() {
            let _ = SetFocus(control(hwnd, DISPLAY));
        }
    } else {
        submit(hwnd, &state, Request::Refresh);
    }
}

pub(crate) unsafe fn invalidate(hwnd: HWND) {
    if let Some(state) = editor(hwnd) {
        close(hwnd, &state);
    }
}

pub(crate) unsafe fn complete(hwnd: HWND, ticket: u64, update: Update) {
    let Some(state) =
        editor(hwnd).filter(|state| !state.closing.get() && state.request.get() == Some(ticket))
    else {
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
    state.update.replace(None);

    let activate = GetForegroundWindow() == hwnd;
    // Enable the owner first so Windows can transfer activation to it.
    let restore = enable_owner(state);
    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == std::ptr::from_ref(state) as isize {
        let _ = DestroyWindow(hwnd);
    }
    if restore {
        editor_ui::restore_owner(state.owner, state.focus, activate);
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
            state.update.replace(None);
            app::vcp_editor_closed(hwnd);
            if state.modal.replace(false) {
                editor_ui::restore_owner(state.owner, state.focus, false);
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
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
            state.dpi.set(new_dpi);
            let old_title = state.title.replace(font(scale_px(20, new_dpi), 600));
            let old_sec = state.section_font.replace(font(scale_px(14, new_dpi), 600));
            let old_font = state.font.replace(font(scale_px(14, new_dpi), 400));
            let old_hint = state.hint_font.replace(font(scale_px(12, new_dpi), 400));
            let old_mono = state.mono_font.replace(mono_font(scale_px(12, new_dpi)));
            for id in [
                HEADING,
                SUBTITLE,
                DISPLAY,
                IDENTITY,
                INPUT_LABEL,
                INPUT_PICKER,
                INPUT_SWITCH,
                CUSTOM_LABEL,
                CUSTOM_PICKER,
                CUSTOM_VALUE,
                CUSTOM_APPLY,
                DETAILS,
                STATUS,
                REFRESH,
                RECOVER,
                IDCANCEL.0,
            ]
            .into_iter()
            .chain(ROWS.iter().flat_map(|row| [row.label, row.edit, row.apply]))
            {
                let h = control(hwnd, id);
                if !h.0.is_null() {
                    let handle = match id {
                        HEADING => state.title.get(),
                        SUBTITLE | IDENTITY | STATUS => state.hint_font.get(),
                        DETAILS => state.mono_font.get(),
                        _ => state.font.get(),
                    };
                    SendMessageW(h, WM_SETFONT, WPARAM(handle.0 as usize), LPARAM(0));
                }
            }
            for h in [old_title, old_sec, old_font, old_hint, old_mono] {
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
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let notification = (wparam.0 >> 16) as u32;
            if state.closing.get() {
                return LRESULT(0);
            }
            if id == IDCANCEL.0 && (notification == 0 || notification == BN_CLICKED) {
                close(hwnd, &state);
                return LRESULT(0);
            }
            if state.request.get().is_some() {
                return LRESULT(0);
            }
            if (id, notification) == (DISPLAY, CBN_SELCHANGE) {
                let index =
                    SendMessageW(control(hwnd, DISPLAY), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                if (0..state.displays.len() as isize).contains(&index) {
                    state.current.set(index as usize);
                    state.custom_code.set(None);
                    let device_id = state.displays[index as usize].0.clone();
                    set_text(control(hwnd, IDENTITY), &device_id);
                    if let Some(mut cached) = app::cached_vcp_update(&device_id) {
                        let locale = i18n::current();
                        cached.message = tr(
                            locale,
                            "已从缓存加载（0 ms），点击「刷新」可重新读取显示器。",
                            "Loaded from cache (0 ms). Click Refresh to re-read monitor.",
                        )
                        .into();
                        state.update.replace(Some(cached));
                        render(hwnd, &state, true);
                    } else {
                        state.update.replace(None);
                        render(hwnd, &state, true);
                        submit(hwnd, &state, Request::Refresh);
                    }
                }
            } else if (id, notification) == (CUSTOM_PICKER, CBN_SELCHANGE) {
                select_custom(hwnd, &state);
            } else if notification == BN_CLICKED {
                if id == REFRESH {
                    let request = state
                        .custom_code
                        .get()
                        .map_or(Request::Refresh, Request::ReadCustom);
                    submit(hwnd, &state, request);
                } else if id == RECOVER && IsWindowEnabled(control(hwnd, RECOVER)).as_bool() {
                    submit(hwnd, &state, Request::Recover);
                } else if id == INPUT_SWITCH
                    && IsWindowEnabled(control(hwnd, INPUT_SWITCH)).as_bool()
                {
                    confirm_input(hwnd, &state);
                } else if id == CUSTOM_APPLY
                    && IsWindowEnabled(control(hwnd, CUSTOM_APPLY)).as_bool()
                {
                    confirm_custom(hwnd, &state);
                } else if let Some(row) = ROWS.iter().find(|row| row.apply == id) {
                    if IsWindowEnabled(control(hwnd, row.apply)).as_bool() {
                        match text(control(hwnd, row.edit)).trim().parse::<u32>() {
                            Ok(value) => submit(
                                hwnd,
                                &state,
                                Request::Apply {
                                    code: row.code,
                                    value,
                                    expected_current: None,
                                    expected_maximum: None,
                                },
                            ),
                            Err(_) => set_text(
                                control(hwnd, STATUS),
                                t("请输入非负整数。", "Enter a non-negative integer."),
                            ),
                        }
                    }
                }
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
                let footer_backdrop = editor_ui::footer_bg(state.palette);
                let style = if id == IDCANCEL.0 || id == REFRESH || id == RECOVER {
                    Some((ButtonKind::Secondary, false, footer_backdrop))
                } else if id == INPUT_SWITCH
                    || id == CUSTOM_APPLY
                    || ROWS.iter().any(|row| row.apply == id)
                {
                    Some((ButtonKind::Secondary, true, state.palette.surface))
                } else {
                    None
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
            if id == DETAILS {
                let enabled = IsWindowEnabled(child).as_bool();
                SetTextColor(
                    dc,
                    if enabled {
                        state.palette.ink
                    } else {
                        state.palette.disabled
                    },
                );
                SetBkColor(dc, state.palette.surface);
                return LRESULT(state.surface.0 as isize);
            }
            let is_disabled_edit = (id == CUSTOM_VALUE || ROWS.iter().any(|r| r.edit == id))
                && !IsWindowEnabled(child).as_bool();
            let muted = matches!(id, SUBTITLE | IDENTITY | STATUS);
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
            } else if matches!(id, HEADING | SUBTITLE) {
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
    use super::mccs_input_label;
    use sog::i18n::Locale;

    #[test]
    fn mccs_input_label_maps_standard_ports_and_falls_back_to_hex() {
        for locale in [Locale::Zh, Locale::En] {
            assert_eq!(mccs_input_label(0x01, locale), "VGA 1 (0x01)");
            assert_eq!(mccs_input_label(0x02, locale), "VGA 2 (0x02)");
            assert_eq!(mccs_input_label(0x03, locale), "DVI 1 (0x03)");
            assert_eq!(mccs_input_label(0x04, locale), "DVI 2 (0x04)");
            assert_eq!(mccs_input_label(0x0F, locale), "DisplayPort 1 (0x0F)");
            assert_eq!(mccs_input_label(0x10, locale), "DisplayPort 2 (0x10)");
            assert_eq!(mccs_input_label(0x11, locale), "HDMI 1 (0x11)");
            assert_eq!(mccs_input_label(0x12, locale), "HDMI 2 (0x12)");
            assert_eq!(mccs_input_label(0x13, locale), "HDMI 3 (0x13)");
            assert_eq!(mccs_input_label(0x14, locale), "HDMI 4 (0x14)");
            assert_eq!(mccs_input_label(0x1B, locale), "USB-C (0x1B)");
            assert_eq!(mccs_input_label(0x00, locale), "0x00");
            assert_eq!(mccs_input_label(0x99, locale), "0x99");
        }
    }
}
