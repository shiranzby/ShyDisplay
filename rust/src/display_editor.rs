//! Native editor for display preferences and brightness calibration.
use crate::{
    antialias::FluentIcon,
    app,
    editor_ui::{self, ButtonKind, SectionHeader},
    panel,
    theme::Palette,
    win::*,
};
use sog::{
    brightness::{CalibrationCurve, CalibrationPoint},
    config::{valid_display_id, Config, DisplayPreference, HdrBrightnessMode},
    engine::BrightnessAccess,
    i18n::{self, t, tr, Locale},
    native::DisplayInfo,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{EM_SETLIMITTEXT, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

const LBL_TITLE: i32 = 300;
const DISPLAY: i32 = 301;
const CURVE: i32 = 302;
const STATUS: i32 = 303;
const NAME: i32 = 304;
const ORDER: i32 = 305;
const SHOW_IN_TRAY: i32 = 306;
const BRIGHTNESS_ACCESS: i32 = 307;
const BRIGHTNESS_ACCESS_HINT: i32 = 308;
const SKIP_AUTO_REAPPLY: i32 = 309;
const HDR_MODE: i32 = 310;
const LBL_SUBTITLE: i32 = 311;
const LBL_DISPLAY: i32 = 320;
const LBL_NAME: i32 = 321;
const LBL_ORDER: i32 = 322;
const LBL_ACCESS: i32 = 323;
const LBL_CURVE: i32 = 324;
const LBL_CURVE_HINT: i32 = 325;
const LBL_SKIP_HINT: i32 = 326;
const LBL_HDR_MODE: i32 = 327;
const CUSTOM_VCP: i32 = 328;
const LBL_HDR_HINT: i32 = 329;

const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;

const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const STATIC_CENTER: WINDOW_STYLE = WINDOW_STYLE(0x0280); // SS_CENTERIMAGE | SS_NOPREFIX
const STATIC_ELLIPSIS: WINDOW_STYLE = WINDOW_STYLE(0x4080); // SS_ENDELLIPSIS | SS_NOPREFIX
const STATIC_STATUS: WINDOW_STYLE = WINDOW_STYLE(0x4280); // SS_ENDELLIPSIS | SS_CENTERIMAGE | SS_NOPREFIX
const COMBO_STYLE: WINDOW_STYLE =
    WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0);
const WINDOW_STYLE_FLAGS: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const WINDOW_EX_FLAGS: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

const PREF_CLIENT_W: i32 = 540;
const PREF_CLIENT_H: i32 = 590;
const MIN_CLIENT_W: i32 = 440;
const MIN_CLIENT_H: i32 = 520;

const ALL_CONTROLS: [i32; 24] = [
    LBL_TITLE,
    LBL_SUBTITLE,
    LBL_DISPLAY,
    DISPLAY,
    LBL_NAME,
    NAME,
    LBL_ORDER,
    ORDER,
    SHOW_IN_TRAY,
    LBL_ACCESS,
    BRIGHTNESS_ACCESS,
    CUSTOM_VCP,
    BRIGHTNESS_ACCESS_HINT,
    LBL_CURVE,
    CURVE,
    LBL_CURVE_HINT,
    LBL_HDR_MODE,
    HDR_MODE,
    LBL_HDR_HINT,
    SKIP_AUTO_REAPPLY,
    LBL_SKIP_HINT,
    STATUS,
    IDOK.0,
    IDCANCEL.0,
];

const EDITABLE: [i32; 10] = [
    DISPLAY,
    NAME,
    ORDER,
    SHOW_IN_TRAY,
    BRIGHTNESS_ACCESS,
    CUSTOM_VCP,
    CURVE,
    HDR_MODE,
    SKIP_AUTO_REAPPLY,
    IDOK.0,
];

const HDR_MODES: [HdrBrightnessMode; 3] = [
    HdrBrightnessMode::Auto,
    HdrBrightnessMode::SdrWhiteLevel,
    HdrBrightnessMode::Hardware,
];

fn hdr_mode_index(mode: HdrBrightnessMode) -> usize {
    match mode {
        HdrBrightnessMode::Auto => 0,
        HdrBrightnessMode::SdrWhiteLevel => 1,
        HdrBrightnessMode::Hardware => 2,
    }
}

fn hdr_mode_from_index(index: isize) -> Option<HdrBrightnessMode> {
    usize::try_from(index)
        .ok()
        .and_then(|idx| HDR_MODES.get(idx).copied())
}

fn hdr_mode_label(mode: HdrBrightnessMode, locale: Locale) -> &'static str {
    match mode {
        HdrBrightnessMode::Auto => tr(
            locale,
            "自动（HDR 时改用 SDR 白级）",
            "Auto (SDR white level in HDR)",
        ),
        HdrBrightnessMode::SdrWhiteLevel => {
            tr(locale, "始终使用 SDR 白级", "Always SDR white level")
        }
        HdrBrightnessMode::Hardware => tr(
            locale,
            "始终使用硬件背光（DDC/CI）",
            "Always hardware backlight (DDC/CI)",
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccessChoice {
    Dxva2,
    Vcp10,
    Vcp13,
    Vcp6b,
    Vcp12,
    Custom,
}

impl AccessChoice {
    fn from_access(access: BrightnessAccess) -> (Self, String) {
        match access {
            BrightnessAccess::Dxva2 => (Self::Dxva2, String::new()),
            BrightnessAccess::Vcp10 => (Self::Vcp10, "0x10".into()),
            BrightnessAccess::CustomVcp(0x13) => (Self::Vcp13, "0x13".into()),
            BrightnessAccess::CustomVcp(0x6B) => (Self::Vcp6b, "0x6B".into()),
            BrightnessAccess::CustomVcp(0x12) => (Self::Vcp12, "0x12".into()),
            BrightnessAccess::CustomVcp(code) => (Self::Custom, format!("0x{code:02X}")),
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Dxva2 => 0,
            Self::Vcp10 => 1,
            Self::Vcp13 => 2,
            Self::Vcp6b => 3,
            Self::Vcp12 => 4,
            Self::Custom => 5,
        }
    }

    fn from_index(index: isize) -> Option<Self> {
        match index {
            0 => Some(Self::Dxva2),
            1 => Some(Self::Vcp10),
            2 => Some(Self::Vcp13),
            3 => Some(Self::Vcp6b),
            4 => Some(Self::Vcp12),
            5 => Some(Self::Custom),
            _ => None,
        }
    }

    fn options(locale: Locale) -> [&'static str; 6] {
        [
            tr(locale, "标准亮度（DXVA2）", "Standard brightness (DXVA2)"),
            tr(locale, "VCP 亮度（0x10）", "VCP Luminance (0x10)"),
            tr(locale, "VCP 背光控制（0x13）", "VCP Backlight (0x13)"),
            tr(locale, "VCP 白光背光（0x6B）", "VCP White Backlight (0x6B)"),
            tr(locale, "VCP 对比度（0x12）", "VCP Contrast (0x12)"),
            tr(locale, "自定义 VCP 码…", "Custom VCP code…"),
        ]
    }
}

pub(crate) struct DisplayEdit {
    pub preference: DisplayPreference,
    pub calibration: Option<CalibrationCurve>,
}

#[derive(Clone)]
struct Draft {
    name: String,
    order: String,
    show_in_tray: bool,
    access_choice: AccessChoice,
    custom_vcp: String,
    skip_auto_reapply: bool,
    hdr_brightness_mode: HdrBrightnessMode,
    curve: String,
}

impl Draft {
    fn from_preference(
        preference: &DisplayPreference,
        calibration: Option<&CalibrationCurve>,
    ) -> Self {
        let (access_choice, custom_vcp) = AccessChoice::from_access(preference.brightness_access);
        Self {
            name: preference.name.clone(),
            order: preference
                .order
                .map_or_else(String::new, |order| order.to_string()),
            show_in_tray: !preference.hide_from_tray,
            access_choice,
            custom_vcp,
            skip_auto_reapply: preference.skip_auto_reapply,
            hdr_brightness_mode: preference.effective_hdr_brightness_mode(),
            curve: calibration.map_or_else(String::new, |curve| {
                curve
                    .configured_points()
                    .iter()
                    .map(|point| format!("{}:{}", point.input, point.output))
                    .collect::<Vec<_>>()
                    .join(", ")
            }),
        }
    }
}

enum DisplayConnection {
    Internal,
    External,
    Disconnected,
}

struct DisplayRow {
    id: String,
    label: String,
    connection: DisplayConnection,
}

struct Editor {
    owner: HWND,
    focus: HWND,
    palette: Palette,
    background: HBRUSH,
    surface: HBRUSH,
    control_brush: HBRUSH,
    footer_brush: HBRUSH,
    dpi: Cell<u32>,
    font: Cell<HFONT>,
    title_font: Cell<HFONT>,
    section_font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    displays: Vec<DisplayRow>,
    drafts: RefCell<Vec<Draft>>,
    current: Cell<usize>,
    saving: Cell<bool>,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.control_brush);
            let _ = DeleteObject(self.footer_brush);
            let _ = DeleteObject(self.font.get());
            let _ = DeleteObject(self.title_font.get());
            let _ = DeleteObject(self.section_font.get());
            let _ = DeleteObject(self.hint_font.get());
        }
    }
}

unsafe fn editor(hwnd: HWND) -> Option<Rc<Editor>> {
    if !IsWindow(hwnd).as_bool() {
        return None;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Editor;
    if ptr.is_null() {
        return None;
    }
    Rc::increment_strong_count(ptr);
    Some(Rc::from_raw(ptr))
}

unsafe fn control(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id).unwrap_or_default()
}

fn scale_px(value: i32, dpi: u32) -> i32 {
    editor_ui::scale(value, dpi)
}

unsafe fn add(
    hwnd: HWND,
    p: &Editor,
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
        1,
        1,
        hwnd,
        HMENU(id as usize as *mut _),
        instance(),
        None,
    )
    .map_err(|error| error.to_string())?;
    SendMessageW(
        child,
        WM_SETFONT,
        WPARAM(p.font.get().0 as usize),
        LPARAM(0),
    );
    Ok(child)
}

pub unsafe fn show(
    owner: HWND,
    displays: &[DisplayInfo],
    cfg: &Config,
    palette: Palette,
    test: bool,
) -> Result<HWND, String> {
    let locale = i18n::current();
    let mut rows = Vec::<DisplayRow>::new();
    for display in displays {
        if valid_display_id(&display.id)
            && !rows
                .iter()
                .any(|row| row.id.eq_ignore_ascii_case(&display.id))
        {
            let custom = cfg
                .display_preference_for(&display.id)
                .map(|pref| pref.name.as_str());
            let label = editor_ui::display_friendly_name(
                &display.name,
                &display.source,
                display.internal,
                custom,
                locale,
            );
            rows.push(DisplayRow {
                id: display.id.clone(),
                label,
                connection: if display.internal {
                    DisplayConnection::Internal
                } else {
                    DisplayConnection::External
                },
            });
        }
    }
    let offline_prefix = tr(locale, "未连接", "Offline");
    for id in cfg
        .display_preferences
        .keys()
        .chain(cfg.brightness_calibration.keys())
    {
        if !rows.iter().any(|row| row.id.eq_ignore_ascii_case(id)) {
            let name = cfg
                .display_preference_for(id)
                .map(|preference| preference.name.as_str())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| id.rsplit('\\').next().unwrap_or(id));
            rows.push(DisplayRow {
                id: id.clone(),
                label: format!("{offline_prefix} · {name}"),
                connection: DisplayConnection::Disconnected,
            });
        }
    }
    if rows.is_empty() {
        return Err(t(
            "当前没有可识别的显示器，请刷新后再编辑",
            "No recognized displays available. Refresh displays and try again.",
        )
        .into());
    }

    let work = match panel::test_workarea(test)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let scale = |value: i32| scale_px(value, dpi);
    let (width, height) = fit_window_size(
        (scale(PREF_CLIENT_W), scale(PREF_CLIENT_H)),
        (scale(MIN_CLIENT_W), scale(MIN_CLIENT_H)),
        work,
        WINDOW_STYLE_FLAGS,
        WINDOW_EX_FLAGS,
        dpi,
    )
    .ok_or_else(|| {
        t(
            "当前显示区域过小，无法打开显示器设置。",
            "Display work area is too small to open Display Settings.",
        )
    })?;
    register("SOGRustDisplayEditor", Some(proc), HBRUSH::default())?;
    let drafts = rows
        .iter()
        .map(|row| {
            let preference = cfg
                .display_preference_for(&row.id)
                .cloned()
                .unwrap_or_default();
            Draft::from_preference(&preference, cfg.calibration_for(&row.id))
        })
        .collect();
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        control_brush: CreateSolidBrush(editor_ui::edit_bg(palette)),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(palette)),
        dpi: Cell::new(dpi),
        font: Cell::new(font(scale(14), 400)),
        title_font: Cell::new(font(scale(20), 600)),
        section_font: Cell::new(font(scale(14), 600)),
        hint_font: Cell::new(font(scale(12), 400)),
        displays: rows,
        drafts: RefCell::new(drafts),
        current: Cell::new(0),
        saving: Cell::new(false),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        WINDOW_EX_FLAGS,
        w!("SOGRustDisplayEditor"),
        PCWSTR(wide(t("显示器设置", "Display Settings")).as_ptr()),
        WINDOW_STYLE_FLAGS,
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
        let old = state.font.replace(font(scale_px(14, actual_dpi), 400));
        let old_title = state
            .title_font
            .replace(font(scale_px(20, actual_dpi), 600));
        let old_sec = state
            .section_font
            .replace(font(scale_px(14, actual_dpi), 600));
        let old_hint = state.hint_font.replace(font(scale_px(12, actual_dpi), 400));
        for h in [old, old_title, old_sec, old_hint] {
            let _ = DeleteObject(h);
        }
    }
    if let Err(error) = children(hwnd, &state) {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    layout(hwnd, &state);
    editor_ui::apply_chrome(hwnd, palette);
    if !test && !state.closing.get() {
        if IsWindowEnabled(owner).as_bool() {
            state.modal.set(true);
            let _ = EnableWindow(owner, false);
        }
        if !state.closing.get() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(control(hwnd, DISPLAY));
        }
    }
    if state.closing.get() {
        Err(t(
            "显示器设置窗口已关闭。",
            "Display Settings window was closed.",
        )
        .into())
    } else {
        Ok(hwnd)
    }
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [SectionHeader<'static>; 2], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(18);
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(70));
    let header_h = s(58) + extra / 10;
    let footer_h = s(54) + extra / 35;
    let footer_y = (client.bottom - footer_h).max(header_h + s(380));
    let card_gap = s(10) + extra / 35;
    let bottom_gap = s(10) + extra / 35;
    let card_w = (client.right - pad * 2).max(1);
    let row_h = s(30);
    let c1_row_gap = s(6) + extra / 18;
    let c1_h = s(36) + row_h * 3 + c1_row_gap * 2 + s(12);
    let card1 = rect(pad, header_h, card_w, c1_h);
    let c2_top = card1.bottom + card_gap;
    let c2_h = (footer_y - bottom_gap - c2_top).max(s(226));
    let card2 = rect(pad, c2_top, card_w, c2_h);
    let headers = [
        SectionHeader {
            area: rect(
                card1.left + s(14),
                card1.top + s(10),
                (card_w - s(28)).max(1),
                s(20),
            ),
            title: t("基本信息", "General"),
            icon: Some(FluentIcon::Display),
        },
        SectionHeader {
            area: rect(
                card2.left + s(14),
                card2.top + s(10),
                (card_w - s(28)).max(1),
                s(20),
            ),
            title: t("亮度与 HDR", "Brightness & HDR"),
            icon: Some(FluentIcon::Sun),
        },
    ];
    ([card1, card2], headers, footer_y)
}

unsafe fn layout(hwnd: HWND, p: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
        return;
    }
    let dpi = p.dpi.get();
    let s = |value: i32| scale_px(value, dpi);
    let pad = s(18);
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(70));
    let ([card1, card2], _, footer_y) = card_geometry(client, dpi);

    let in_pad = s(14);
    let r_left = card1.left + in_pad;
    let r_right = card1.right - in_pad;
    let in_w = (r_right - r_left).max(1);
    let label_w = s(98).min((in_w * 28 / 100).max(s(84)));
    let field_x = r_left + label_w + s(10);
    let field_w = (r_right - field_x).max(s(140));
    let row_h = s(30);
    let hint_h = s(17);

    // Card 1 rows
    let c1_gap = s(6) + extra / 18;
    let c1_r1 = card1.top + s(36);
    let c1_r2 = c1_r1 + row_h + c1_gap;
    let c1_r3 = c1_r2 + row_h + c1_gap;
    let order_w = s(76);
    let tray_x = field_x + order_w + s(14);
    let tray_w = (r_right - tray_x).max(s(80));

    // Card 2 groups: Access + hint, Curve + hint, HDR mode + hint, Skip checkbox + hint
    let c2_start = card2.top + s(36);
    let c2_avail = (card2.bottom - s(10) - c2_start).max(s(182));
    let group_gap = ((c2_avail - s(182)) / 3).clamp(s(3), s(12));
    let hint_gap = if group_gap >= s(8) { s(3) } else { s(1) };
    let skip_h = s(24);
    let vcp_w = s(78);
    let access_w = (field_w - vcp_w - s(8)).max(s(100));

    let g1_y = c2_start;
    let g1_hint_y = g1_y + row_h + hint_gap;
    let g2_y = g1_hint_y + hint_h + group_gap;
    let g2_hint_y = g2_y + row_h + hint_gap;
    let g3_y = g2_hint_y + hint_h + group_gap;
    let g3_hint_y = g3_y + row_h + hint_gap;
    let g4_y = g3_hint_y + hint_h + group_gap;
    let g4_hint_y = g4_y + skip_h + hint_gap;
    let skip_indent = s(28);

    // Tinted footer strip
    let btn_h = s(32);
    let btn_w = s(94);
    let footer_btn_y = footer_y + ((client.bottom - footer_y - btn_h) / 2).max(s(8));
    let close_x = client.right - pad - btn_w;
    let save_x = close_x - s(10) - btn_w;
    let status_w = (save_x - s(12) - pad).max(1);

    let title_y = s(10) + extra / 35;
    let sub_y = title_y + s(26);

    for (id, r) in [
        (
            LBL_TITLE,
            rect(pad, title_y, (client.right - pad * 2).max(1), s(26)),
        ),
        (
            LBL_SUBTITLE,
            rect(pad, sub_y, (client.right - pad * 2).max(1), s(18)),
        ),
        (LBL_DISPLAY, rect(r_left, c1_r1, label_w, row_h)),
        (DISPLAY, rect(field_x, c1_r1, field_w, s(220))),
        (LBL_NAME, rect(r_left, c1_r2, label_w, row_h)),
        (NAME, rect(field_x, c1_r2, field_w, row_h)),
        (LBL_ORDER, rect(r_left, c1_r3, label_w, row_h)),
        (ORDER, rect(field_x, c1_r3, order_w, row_h)),
        (SHOW_IN_TRAY, rect(tray_x, c1_r3, tray_w, row_h)),
        (LBL_ACCESS, rect(r_left, g1_y, label_w, row_h)),
        (BRIGHTNESS_ACCESS, rect(field_x, g1_y, access_w, s(210))),
        (CUSTOM_VCP, rect(r_right - vcp_w, g1_y, vcp_w, row_h)),
        (
            BRIGHTNESS_ACCESS_HINT,
            rect(r_left, g1_hint_y, in_w, hint_h),
        ),
        (LBL_CURVE, rect(r_left, g2_y, label_w, row_h)),
        (CURVE, rect(field_x, g2_y, field_w, row_h)),
        (LBL_CURVE_HINT, rect(r_left, g2_hint_y, in_w, hint_h)),
        (LBL_HDR_MODE, rect(r_left, g3_y, label_w, row_h)),
        (HDR_MODE, rect(field_x, g3_y, field_w, s(160))),
        (LBL_HDR_HINT, rect(r_left, g3_hint_y, in_w, hint_h)),
        (SKIP_AUTO_REAPPLY, rect(r_left, g4_y, in_w, skip_h)),
        (
            LBL_SKIP_HINT,
            rect(
                r_left + skip_indent,
                g4_hint_y,
                (in_w - skip_indent).max(1),
                hint_h,
            ),
        ),
        (STATUS, rect(pad, footer_btn_y, status_w, btn_h)),
        (IDOK.0, rect(save_x, footer_btn_y, btn_w, btn_h)),
        (IDCANCEL.0, rect(close_x, footer_btn_y, btn_w, btn_h)),
    ] {
        let _ = MoveWindow(
            control(hwnd, id),
            r.left,
            r.top,
            (r.right - r.left).max(1),
            (r.bottom - r.top).max(1),
            false,
        );
    }

    for combo_id in [DISPLAY, BRIGHTNESS_ACCESS, HDR_MODE] {
        let combo = control(hwnd, combo_id);
        editor_ui::style_combo(combo, p.palette);
        editor_ui::set_combo_height(combo, row_h);
    }
    for edit_id in [NAME, ORDER, CUSTOM_VCP, CURVE] {
        editor_ui::style_edit(control(hwnd, edit_id), p.palette, dpi, p.font.get(), true);
    }
    let _ = RedrawWindow(
        hwnd,
        None,
        None,
        RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(hwnd: HWND, p: &Editor) -> Result<(), String> {
    let locale = i18n::current();
    let title = add(
        hwnd,
        p,
        LBL_TITLE,
        tr(locale, "显示器设置", "Display Settings"),
        w!("STATIC"),
        STATIC_LITERAL,
    )?;
    SendMessageW(
        title,
        WM_SETFONT,
        WPARAM(p.title_font.get().0 as usize),
        LPARAM(0),
    );
    let subtitle = add(
        hwnd,
        p,
        LBL_SUBTITLE,
        tr(
            locale,
            "自定义显示器名称、排序、调光接口、校准曲线与 HDR 亮度模式。",
            "Customize display name, order, dimming channel, calibration curve, and HDR mode.",
        ),
        w!("STATIC"),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        subtitle,
        WM_SETFONT,
        WPARAM(p.hint_font.get().0 as usize),
        LPARAM(0),
    );

    add(
        hwnd,
        p,
        LBL_DISPLAY,
        tr(locale, "目标屏幕", "Display"),
        w!("STATIC"),
        STATIC_CENTER,
    )?;
    let picker = add(hwnd, p, DISPLAY, "", w!("COMBOBOX"), COMBO_STYLE)?;
    for row in &p.displays {
        SendMessageW(
            picker,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&row.label).as_ptr() as isize),
        );
    }
    SendMessageW(picker, CB_SETCURSEL, WPARAM(0), LPARAM(0));

    add(
        hwnd,
        p,
        LBL_NAME,
        tr(locale, "自定义名称", "Custom name"),
        w!("STATIC"),
        STATIC_CENTER,
    )?;
    let name = add(
        hwnd,
        p,
        NAME,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
    )?;
    SendMessageW(name, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));

    add(
        hwnd,
        p,
        LBL_ORDER,
        tr(locale, "顺序 (1–256)", "Order (1–256)"),
        w!("STATIC"),
        STATIC_CENTER,
    )?;
    let order = add(
        hwnd,
        p,
        ORDER,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32),
    )?;
    SendMessageW(order, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    add(
        hwnd,
        p,
        SHOW_IN_TRAY,
        tr(locale, "在托盘显示", "Show in tray"),
        w!("BUTTON"),
        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
    )?;

    add(
        hwnd,
        p,
        LBL_ACCESS,
        tr(locale, "亮度接口", "Channel"),
        w!("STATIC"),
        STATIC_CENTER,
    )?;
    let access = add(hwnd, p, BRIGHTNESS_ACCESS, "", w!("COMBOBOX"), COMBO_STYLE)?;
    for option in AccessChoice::options(locale) {
        if SendMessageW(
            access,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(option).as_ptr() as isize),
        )
        .0 < 0
        {
            return Err(tr(
                locale,
                "无法加载亮度接口选项",
                "Failed to load brightness channel options.",
            )
            .into());
        }
    }
    let custom_vcp = add(
        hwnd,
        p,
        CUSTOM_VCP,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE((ES_CENTER | ES_AUTOHSCROLL) as u32),
    )?;
    SendMessageW(custom_vcp, EM_SETLIMITTEXT, WPARAM(6), LPARAM(0));
    let access_hint = add(
        hwnd,
        p,
        BRIGHTNESS_ACCESS_HINT,
        "",
        w!("STATIC"),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        access_hint,
        WM_SETFONT,
        WPARAM(p.hint_font.get().0 as usize),
        LPARAM(0),
    );

    add(
        hwnd,
        p,
        LBL_CURVE,
        tr(locale, "校准曲线", "Calibration"),
        w!("STATIC"),
        STATIC_CENTER,
    )?;
    let curve = add(
        hwnd,
        p,
        CURVE,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
    )?;
    SendMessageW(curve, EM_SETLIMITTEXT, WPARAM(1500), LPARAM(0));
    let curve_hint = add(
        hwnd,
        p,
        LBL_CURVE_HINT,
        tr(
            locale,
            "格式 0:10, 50:60, 100:85，留空使用完整亮度范围。",
            "Format 0:10, 50:60, 100:85. Leave blank for full range.",
        ),
        w!("STATIC"),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        curve_hint,
        WM_SETFONT,
        WPARAM(p.hint_font.get().0 as usize),
        LPARAM(0),
    );

    add(
        hwnd,
        p,
        LBL_HDR_MODE,
        tr(locale, "HDR 亮度模式", "HDR brightness"),
        w!("STATIC"),
        STATIC_CENTER,
    )?;
    let hdr_combo = add(hwnd, p, HDR_MODE, "", w!("COMBOBOX"), COMBO_STYLE)?;
    for mode in HDR_MODES {
        if SendMessageW(
            hdr_combo,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(hdr_mode_label(mode, locale)).as_ptr() as isize),
        )
        .0 < 0
        {
            return Err(tr(
                locale,
                "无法加载 HDR 亮度模式选项",
                "Failed to load HDR brightness mode options.",
            )
            .into());
        }
    }
    let hdr_hint = add(
        hwnd,
        p,
        LBL_HDR_HINT,
        tr(
            locale,
            "选择开启 HDR 时主亮度滑块、预设与定时规则的控制通道。",
            "Choose which channel main slider, presets, and schedules control in HDR.",
        ),
        w!("STATIC"),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        hdr_hint,
        WM_SETFONT,
        WPARAM(p.hint_font.get().0 as usize),
        LPARAM(0),
    );

    add(
        hwnd,
        p,
        SKIP_AUTO_REAPPLY,
        tr(locale, "跳过自动重应用", "Skip automatic reapply"),
        w!("BUTTON"),
        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
    )?;
    let skip_hint = add(
        hwnd,
        p,
        LBL_SKIP_HINT,
        tr(
            locale,
            "跳过唤醒、重连时的亮度重应用，以及空闲压暗。",
            "Skip wake/reconnect brightness reapply and idle dimming.",
        ),
        w!("STATIC"),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        skip_hint,
        WM_SETFONT,
        WPARAM(p.hint_font.get().0 as usize),
        LPARAM(0),
    );

    let status = add(hwnd, p, STATUS, "", w!("STATIC"), STATIC_STATUS)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(p.hint_font.get().0 as usize),
        LPARAM(0),
    );
    add(
        hwnd,
        p,
        IDOK.0,
        tr(locale, "保存", "Save"),
        w!("BUTTON"),
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
    )?;
    add(
        hwnd,
        p,
        IDCANCEL.0,
        tr(locale, "关闭", "Close"),
        w!("BUTTON"),
        WS_TABSTOP,
    )?;

    let draft = p.drafts.borrow()[0].clone();
    show_fields(hwnd, p, &draft);
    Ok(())
}

fn parse_curve(input: &str) -> Result<Option<CalibrationCurve>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = trimmed
        .strip_suffix(',')
        .or_else(|| trimmed.strip_suffix('，'))
        .unwrap_or(trimmed);
    let points = normalized
        .split([',', '，'])
        .map(|point| {
            let (input, output) = point.split_once([':', '：']).ok_or_else(|| {
                t(
                    "每个校准点请使用“输入:输出”",
                    "Each calibration point must use input:output format.",
                )
            })?;
            let percent = |value: &str| {
                value.trim().parse::<u32>().map_err(|_| {
                    t(
                        "校准点须为 0–100 的整数",
                        "Calibration values must be integers between 0 and 100.",
                    )
                })
            };
            Ok(CalibrationPoint {
                input: percent(input)?,
                output: percent(output)?,
            })
        })
        .collect::<Result<Vec<_>, &str>>()?;
    CalibrationCurve::new(points).map(Some)
}

unsafe fn stash(hwnd: HWND, p: &Editor) {
    let index = p.current.get();
    let previous = p.drafts.borrow()[index].clone();
    let access_choice = match p.displays[index].connection {
        DisplayConnection::External => AccessChoice::from_index(
            SendMessageW(
                control(hwnd, BRIGHTNESS_ACCESS),
                CB_GETCURSEL,
                WPARAM(0),
                LPARAM(0),
            )
            .0,
        )
        .unwrap_or(previous.access_choice),
        DisplayConnection::Internal | DisplayConnection::Disconnected => previous.access_choice,
    };
    let custom_vcp = match access_choice {
        AccessChoice::Custom => text(control(hwnd, CUSTOM_VCP)),
        AccessChoice::Vcp10 => "0x10".into(),
        AccessChoice::Vcp13 => "0x13".into(),
        AccessChoice::Vcp6b => "0x6B".into(),
        AccessChoice::Vcp12 => "0x12".into(),
        AccessChoice::Dxva2 => String::new(),
    };
    let hdr_brightness_mode = hdr_mode_from_index(
        SendMessageW(control(hwnd, HDR_MODE), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0,
    )
    .unwrap_or(previous.hdr_brightness_mode);
    let draft = Draft {
        name: text(control(hwnd, NAME)),
        order: text(control(hwnd, ORDER)),
        show_in_tray: SendMessageW(
            control(hwnd, SHOW_IN_TRAY),
            BM_GETCHECK,
            WPARAM(0),
            LPARAM(0),
        )
        .0 == 1,
        access_choice,
        custom_vcp,
        skip_auto_reapply: SendMessageW(
            control(hwnd, SKIP_AUTO_REAPPLY),
            BM_GETCHECK,
            WPARAM(0),
            LPARAM(0),
        )
        .0 == 1,
        hdr_brightness_mode,
        curve: text(control(hwnd, CURVE)),
    };
    p.drafts.borrow_mut()[index] = draft;
}

unsafe fn show_fields(hwnd: HWND, p: &Editor, draft: &Draft) {
    let _redraw = WindowRedrawBatch::new(hwnd);
    let locale = i18n::current();
    set_text(control(hwnd, NAME), &draft.name);
    set_text(control(hwnd, ORDER), &draft.order);
    SendMessageW(
        control(hwnd, SKIP_AUTO_REAPPLY),
        BM_SETCHECK,
        WPARAM(usize::from(draft.skip_auto_reapply)),
        LPARAM(0),
    );
    SendMessageW(
        control(hwnd, HDR_MODE),
        CB_SETCURSEL,
        WPARAM(hdr_mode_index(draft.hdr_brightness_mode)),
        LPARAM(0),
    );
    SendMessageW(
        control(hwnd, SHOW_IN_TRAY),
        BM_SETCHECK,
        WPARAM(usize::from(draft.show_in_tray)),
        LPARAM(0),
    );
    SendMessageW(
        control(hwnd, BRIGHTNESS_ACCESS),
        CB_SETCURSEL,
        WPARAM(draft.access_choice.index()),
        LPARAM(0),
    );
    set_text(control(hwnd, CUSTOM_VCP), &draft.custom_vcp);
    let hint = match p.displays[p.current.get()].connection {
        DisplayConnection::Internal => tr(
            locale,
            "内置屏使用 WMI 调光接口。",
            "Built-in panels use WMI brightness control.",
        ),
        DisplayConnection::External => tr(
            locale,
            "支持 DXVA2、0x10/0x13/0x6B/0x12 或自定义安全十六进制 VCP 码。",
            "Supports DXVA2, 0x10/0x13/0x6B/0x12, or a custom hex VCP code.",
        ),
        DisplayConnection::Disconnected => tr(
            locale,
            "连接显示器后可更改亮度接口。",
            "Reconnect this display to change its brightness channel.",
        ),
    };
    set_text(control(hwnd, BRIGHTNESS_ACCESS_HINT), hint);
    set_text(control(hwnd, CURVE), &draft.curve);
    set_editable(hwnd, p);
}

unsafe fn set_editable(hwnd: HWND, p: &Editor) {
    let external = matches!(
        p.displays[p.current.get()].connection,
        DisplayConnection::External
    );
    let custom_selected = SendMessageW(
        control(hwnd, BRIGHTNESS_ACCESS),
        CB_GETCURSEL,
        WPARAM(0),
        LPARAM(0),
    )
    .0 == AccessChoice::Custom.index() as isize;
    for id in EDITABLE {
        let enabled = !p.saving.get()
            && match id {
                BRIGHTNESS_ACCESS => external,
                CUSTOM_VCP => external && custom_selected,
                _ => true,
            };
        let _ = EnableWindow(control(hwnd, id), enabled);
    }
}

fn edit_from(draft: &Draft) -> Result<DisplayEdit, String> {
    let order = draft.order.trim();
    let brightness_access = match draft.access_choice {
        AccessChoice::Dxva2 => BrightnessAccess::Dxva2,
        AccessChoice::Vcp10 => BrightnessAccess::Vcp10,
        AccessChoice::Vcp13 => BrightnessAccess::CustomVcp(0x13),
        AccessChoice::Vcp6b => BrightnessAccess::CustomVcp(0x6B),
        AccessChoice::Vcp12 => BrightnessAccess::CustomVcp(0x12),
        AccessChoice::Custom => {
            let code = BrightnessAccess::parse_hex_code(&draft.custom_vcp)?;
            BrightnessAccess::from_vcp_code(code)?
        }
    };
    let (hdr_brightness_mode, sdr_as_main_slider) = match draft.hdr_brightness_mode {
        HdrBrightnessMode::Auto => (HdrBrightnessMode::Auto, false),
        HdrBrightnessMode::SdrWhiteLevel => (HdrBrightnessMode::SdrWhiteLevel, true),
        HdrBrightnessMode::Hardware => (HdrBrightnessMode::Hardware, false),
    };
    let preference = DisplayPreference {
        name: draft.name.trim().into(),
        order: if order.is_empty() {
            None
        } else {
            Some(order.parse().map_err(|_| {
                t(
                    "显示顺序须为 1–256 的整数",
                    "Display order must be an integer between 1 and 256.",
                )
            })?)
        },
        hide_from_tray: !draft.show_in_tray,
        brightness_access,
        skip_auto_reapply: draft.skip_auto_reapply,
        sdr_as_main_slider,
        hdr_brightness_mode,
    };
    preference.validate()?;
    Ok(DisplayEdit {
        preference,
        calibration: parse_curve(&draft.curve)?,
    })
}

unsafe fn save(hwnd: HWND, p: &Editor) {
    if p.saving.get() {
        return;
    }
    stash(hwnd, p);
    let mut updates = BTreeMap::new();
    let drafts = p.drafts.borrow().clone();
    for (index, (row, draft)) in p.displays.iter().zip(drafts.iter()).enumerate() {
        match edit_from(draft) {
            Ok(edit) => {
                updates.insert(row.id.clone(), edit);
            }
            Err(error) => {
                SendMessageW(
                    control(hwnd, DISPLAY),
                    CB_SETCURSEL,
                    WPARAM(index),
                    LPARAM(0),
                );
                p.current.set(index);
                show_fields(hwnd, p, draft);
                let msg = match i18n::current() {
                    Locale::Zh => format!("{}：{error}", row.label),
                    Locale::En => format!("{}: {error}", row.label),
                };
                set_text(control(hwnd, STATUS), &msg);
                return;
            }
        }
    }
    match app::submit_display_settings(hwnd, updates) {
        Ok(true) => {
            p.saving.set(true);
            set_editable(hwnd, p);
            set_text(control(hwnd, STATUS), t("正在保存…", "Saving…"));
        }
        Ok(false) => set_text(control(hwnd, STATUS), t("设置已保存。", "Settings saved.")),
        Err(error) => set_text(control(hwnd, STATUS), &error),
    }
}

pub unsafe fn awaiting_save(hwnd: HWND) -> bool {
    editor(hwnd).is_some_and(|p| p.saving.get())
}

pub unsafe fn saved(hwnd: HWND, result: Result<(), &str>) {
    let Some(p) = editor(hwnd).filter(|p| p.saving.replace(false)) else {
        return;
    };
    set_editable(hwnd, &p);
    let message = result.map_or_else(
        |error| match i18n::current() {
            Locale::Zh => format!("保存失败，编辑内容已保留。{error}"),
            Locale::En => format!("Save failed; edits kept. {error}"),
        },
        |()| t("设置已保存。", "Settings saved.").into(),
    );
    set_text(control(hwnd, STATUS), &message);
    if p.modal.get() && GetForegroundWindow() == hwnd {
        let _ = SetFocus(control(hwnd, CURVE));
    }
}

unsafe fn close(hwnd: HWND, p: &Editor) {
    if p.saving.get() || p.closing.replace(true) {
        return;
    }
    let restore = p.modal.replace(false);
    if restore && IsWindow(p.owner).as_bool() {
        let _ = EnableWindow(p.owner, true);
    }
    let _ = DestroyWindow(hwnd);
    if restore {
        editor_ui::restore_owner(p.owner, p.focus, true);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let init = &*(lparam.0 as *const CREATESTRUCTW);
        let p = &*init.lpCreateParams.cast::<Rc<Editor>>();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(p.clone()) as isize);
        return LRESULT(1);
    }
    if msg == WM_NCDESTROY {
        let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Editor;
        if !ptr.is_null() {
            let p = Rc::from_raw(ptr);
            p.closing.set(true);
            app::display_editor_closed(hwnd);
            if p.modal.replace(false) {
                editor_ui::restore_owner(p.owner, p.focus, true);
            }
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(p) = editor(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_GETMINMAXINFO => {
            if lparam.0 != 0 {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let dpi = p.dpi.get();
                let (min_w, min_h) = window_outer_size(
                    scale_px(MIN_CLIENT_W, dpi),
                    scale_px(MIN_CLIENT_H, dpi),
                    WINDOW_STYLE_FLAGS,
                    WINDOW_EX_FLAGS,
                    dpi,
                );
                info.ptMinTrackSize = POINT { x: min_w, y: min_h };
            }
            return LRESULT(0);
        }
        WM_SIZE if wparam.0 != SIZE_MINIMIZED as usize => {
            layout(hwnd, &p);
            return LRESULT(0);
        }
        DM_GETDEFID => return LRESULT(((DC_HASDEFID << 16) | IDOK.0 as usize) as isize),
        WM_COMMAND => match ((wparam.0 & 0xffff) as i32, (wparam.0 >> 16) as u32) {
            (DISPLAY, CBN_SELCHANGE) => {
                let index =
                    SendMessageW(control(hwnd, DISPLAY), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                if (0..p.displays.len() as isize).contains(&index) {
                    stash(hwnd, &p);
                    p.current.set(index as usize);
                    let draft = p.drafts.borrow()[index as usize].clone();
                    show_fields(hwnd, &p, &draft);
                    set_text(control(hwnd, STATUS), "");
                }
            }
            (BRIGHTNESS_ACCESS, CBN_SELCHANGE) => {
                let choice = AccessChoice::from_index(
                    SendMessageW(
                        control(hwnd, BRIGHTNESS_ACCESS),
                        CB_GETCURSEL,
                        WPARAM(0),
                        LPARAM(0),
                    )
                    .0,
                );
                let preset_code = match choice {
                    Some(AccessChoice::Vcp10) => Some("0x10"),
                    Some(AccessChoice::Vcp13) => Some("0x13"),
                    Some(AccessChoice::Vcp6b) => Some("0x6B"),
                    Some(AccessChoice::Vcp12) => Some("0x12"),
                    Some(AccessChoice::Dxva2) => Some(""),
                    _ => None,
                };
                if let Some(code) = preset_code {
                    set_text(control(hwnd, CUSTOM_VCP), code);
                } else if text(control(hwnd, CUSTOM_VCP)).trim().is_empty() {
                    set_text(control(hwnd, CUSTOM_VCP), "0x13");
                }
                set_editable(hwnd, &p);
            }
            (id, notification)
                if id == IDOK.0 && (notification == 0 || notification == BN_CLICKED) =>
            {
                save(hwnd, &p)
            }
            (id, notification)
                if id == IDCANCEL.0 && (notification == 0 || notification == BN_CLICKED) =>
            {
                close(hwnd, &p)
            }
            _ => {}
        },
        WM_DPICHANGED => {
            let dpi = (wparam.0 as u16 as u32).max(96);
            p.dpi.set(dpi);
            let old = p.font.replace(font(scale_px(14, dpi), 400));
            let old_title = p.title_font.replace(font(scale_px(20, dpi), 600));
            let old_sec = p.section_font.replace(font(scale_px(14, dpi), 600));
            let old_hint = p.hint_font.replace(font(scale_px(12, dpi), 400));
            for id in ALL_CONTROLS {
                let handle = match id {
                    LBL_TITLE => p.title_font.get(),
                    LBL_SUBTITLE
                    | BRIGHTNESS_ACCESS_HINT
                    | LBL_CURVE_HINT
                    | LBL_HDR_HINT
                    | LBL_SKIP_HINT
                    | STATUS => p.hint_font.get(),
                    _ => p.font.get(),
                };
                SendMessageW(
                    control(hwnd, id),
                    WM_SETFONT,
                    WPARAM(handle.0 as usize),
                    LPARAM(0),
                );
            }
            for h in [old, old_title, old_sec, old_hint] {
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
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            layout(hwnd, &p);
        }
        WM_CLOSE => close(hwnd, &p),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let footer_backdrop = editor_ui::footer_bg(p.palette);
                let style = match id {
                    x if x == IDOK.0 => Some((ButtonKind::Primary, false, footer_backdrop)),
                    x if x == IDCANCEL.0 => Some((ButtonKind::Secondary, false, footer_backdrop)),
                    SHOW_IN_TRAY | SKIP_AUTO_REAPPLY => {
                        Some((ButtonKind::Checkbox, true, p.palette.surface))
                    }
                    _ => None,
                };
                if let Some((kind, on_card, backdrop)) = style {
                    return editor_ui::custom_draw_button_with_backdrop(
                        draw,
                        p.palette,
                        p.dpi.get(),
                        p.font.get(),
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
            let (cards, headers, footer_y) = card_geometry(client, p.dpi.get());
            editor_ui::paint_surface_ex(
                hwnd,
                p.palette,
                p.dpi.get(),
                &cards,
                &headers,
                p.section_font.get(),
                Some(footer_y),
            );
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.palette.ink);
            SetBkColor(dc, editor_ui::edit_bg(p.palette));
            return LRESULT(p.control_brush.0 as isize);
        }
        WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.palette.ink);
            SetBkColor(dc, p.palette.surface);
            return LRESULT(p.surface.0 as isize);
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let is_disabled_edit = matches!(id, NAME | ORDER | CUSTOM_VCP | CURVE)
                && !IsWindowEnabled(child).as_bool();
            let muted = matches!(
                id,
                LBL_SUBTITLE
                    | BRIGHTNESS_ACCESS_HINT
                    | LBL_CURVE_HINT
                    | LBL_HDR_HINT
                    | LBL_SKIP_HINT
                    | STATUS
            );
            SetTextColor(
                dc,
                if is_disabled_edit {
                    p.palette.disabled
                } else if muted {
                    p.palette.secondary
                } else {
                    p.palette.ink
                },
            );
            let (color, brush) = if id == STATUS {
                (editor_ui::footer_bg(p.palette), p.footer_brush)
            } else if matches!(id, LBL_TITLE | LBL_SUBTITLE) {
                (p.palette.bg, p.background)
            } else {
                (p.palette.surface, p.surface)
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
    use super::*;

    #[test]
    fn hdr_brightness_mode_dropdown_roundtrips_display_preference_including_legacy_flag() {
        // Default / Auto clears cleanly to DisplayPreference::default()
        let auto_pref = DisplayPreference::default();
        let auto_draft = Draft::from_preference(&auto_pref, None);
        assert_eq!(auto_draft.hdr_brightness_mode, HdrBrightnessMode::Auto);
        assert_eq!(hdr_mode_index(auto_draft.hdr_brightness_mode), 0);
        assert_eq!(hdr_mode_from_index(0), Some(HdrBrightnessMode::Auto));
        let auto_saved = edit_from(&auto_draft).unwrap().preference;
        assert_eq!(auto_saved, DisplayPreference::default());
        assert_eq!(
            auto_saved.effective_hdr_brightness_mode(),
            HdrBrightnessMode::Auto
        );

        // SdrWhiteLevel persists both hdr_brightness_mode and sdr_as_main_slider
        let mut sdr_draft = auto_draft.clone();
        sdr_draft.hdr_brightness_mode = hdr_mode_from_index(1).unwrap();
        let sdr_saved = edit_from(&sdr_draft).unwrap().preference;
        assert_eq!(
            sdr_saved.hdr_brightness_mode,
            HdrBrightnessMode::SdrWhiteLevel
        );
        assert!(sdr_saved.sdr_as_main_slider);
        assert_ne!(sdr_saved, DisplayPreference::default());
        assert_eq!(
            Draft::from_preference(&sdr_saved, None).hdr_brightness_mode,
            HdrBrightnessMode::SdrWhiteLevel
        );

        // Hardware persists explicitly without setting legacy sdr_as_main_slider
        let mut hw_draft = auto_draft.clone();
        hw_draft.hdr_brightness_mode = hdr_mode_from_index(2).unwrap();
        let hw_saved = edit_from(&hw_draft).unwrap().preference;
        assert_eq!(hw_saved.hdr_brightness_mode, HdrBrightnessMode::Hardware);
        assert!(!hw_saved.sdr_as_main_slider);
        assert_ne!(hw_saved, DisplayPreference::default());
        assert_eq!(
            Draft::from_preference(&hw_saved, None).hdr_brightness_mode,
            HdrBrightnessMode::Hardware
        );

        // Legacy preference (sdr_as_main_slider: true, hdr_brightness_mode: Auto) loads as SdrWhiteLevel
        let legacy_pref = DisplayPreference {
            sdr_as_main_slider: true,
            hdr_brightness_mode: HdrBrightnessMode::Auto,
            ..DisplayPreference::default()
        };
        let mut legacy_draft = Draft::from_preference(&legacy_pref, None);
        assert_eq!(
            legacy_draft.hdr_brightness_mode,
            HdrBrightnessMode::SdrWhiteLevel
        );
        // Switching legacy preference back to Auto clears both fields cleanly
        legacy_draft.hdr_brightness_mode = HdrBrightnessMode::Auto;
        assert_eq!(
            edit_from(&legacy_draft).unwrap().preference,
            DisplayPreference::default()
        );
        assert_eq!(hdr_mode_from_index(-1), None);
        assert_eq!(hdr_mode_from_index(3), None);
    }
}
