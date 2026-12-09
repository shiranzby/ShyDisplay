//! Native editor for display preferences and brightness calibration.
use crate::{app, editor_ui, panel, theme::Palette, win::*};
use sog::{
    brightness::{CalibrationCurve, CalibrationPoint},
    config::{valid_display_id, Config, DisplayPreference, HdrBrightnessMode},
    engine::BrightnessAccess,
    native::DisplayInfo,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    mem::size_of,
    rc::Rc,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::{SetWindowTheme, EM_SETLIMITTEXT},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

const DISPLAY: i32 = 301;
const CURVE: i32 = 302;
const STATUS: i32 = 303;
const NAME: i32 = 304;
const ORDER: i32 = 305;
const SHOW_IN_TRAY: i32 = 306;
const BRIGHTNESS_ACCESS: i32 = 307;
const BRIGHTNESS_ACCESS_HINT: i32 = 308;
const SKIP_AUTO_REAPPLY: i32 = 309;
const SDR_AS_MAIN_SLIDER: i32 = 310;
const LBL_DISPLAY: i32 = 320;
const LBL_NAME: i32 = 321;
const LBL_ORDER: i32 = 322;
const LBL_ACCESS: i32 = 323;
const LBL_CURVE: i32 = 324;
const LBL_CURVE_HINT: i32 = 325;
const LBL_SKIP_HINT: i32 = 326;
const LBL_SDR_HINT: i32 = 327;
const CUSTOM_VCP: i32 = 328;
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const ALL_CONTROLS: [i32; 21] = [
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
    SKIP_AUTO_REAPPLY,
    LBL_SKIP_HINT,
    SDR_AS_MAIN_SLIDER,
    LBL_SDR_HINT,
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
    SKIP_AUTO_REAPPLY,
    SDR_AS_MAIN_SLIDER,
    IDOK.0,
];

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
    sdr_as_main_slider: bool,
    hdr_brightness_mode: HdrBrightnessMode,
    curve: String,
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
    dpi: Cell<u32>,
    font: Cell<HFONT>,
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
            let _ = DeleteObject(self.font.get());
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

unsafe fn add(
    hwnd: HWND,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: WINDOW_STYLE,
    r: RECT,
) -> Result<HWND, String> {
    let p = editor(hwnd).ok_or("显示器设置窗口尚未初始化")?;
    let child = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(caption).as_ptr()),
        WS_CHILD | WS_VISIBLE | style,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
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
    if p.palette.dark {
        let _ = SetWindowTheme(child, w!("DarkMode_Explorer"), PCWSTR::null());
    }
    Ok(child)
}

fn scale_px(value: i32, dpi: u32) -> i32 {
    (i64::from(value) * i64::from(dpi) / 96) as i32
}

pub unsafe fn show(
    owner: HWND,
    displays: &[DisplayInfo],
    cfg: &Config,
    palette: Palette,
    test: bool,
) -> Result<HWND, String> {
    let mut rows = Vec::<DisplayRow>::new();
    for display in displays {
        if valid_display_id(&display.id)
            && !rows
                .iter()
                .any(|row| row.id.eq_ignore_ascii_case(&display.id))
        {
            let output = if display.internal {
                "内置屏"
            } else {
                "外接屏"
            };
            let index = display
                .source
                .rsplit("DISPLAY")
                .next()
                .unwrap_or(&display.source);
            rows.push(DisplayRow {
                id: display.id.clone(),
                label: format!("屏幕 {index} · {} · {output}", display.name),
                connection: if display.internal {
                    DisplayConnection::Internal
                } else {
                    DisplayConnection::External
                },
            });
        }
    }
    for id in cfg
        .display_preferences
        .keys()
        .chain(cfg.brightness_calibration.keys())
    {
        if !rows.iter().any(|row| row.id.eq_ignore_ascii_case(id)) {
            let name = cfg
                .display_preference_for(id)
                .map(|preference| preference.name.as_str())
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            rows.push(DisplayRow {
                id: id.clone(),
                label: format!("未连接 · {name}"),
                connection: DisplayConnection::Disconnected,
            });
        }
    }
    if rows.is_empty() {
        return Err("当前没有可识别的显示器，请刷新后再编辑".into());
    }

    let work = match panel::test_workarea(test)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let scale = |value: i32| scale_px(value, dpi);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    // 558 DIP 后保留 24 DIP 状态区、4 DIP 间距和 58 DIP 页脚。
    let (width, height) = fit_window_size(
        (scale(550), scale(670)),
        (scale(400), scale(644)),
        work,
        style,
        ex_style,
        dpi,
    )
    .ok_or("当前显示区域过小，无法打开展示与校准设置")?;
    register("SOGRustDisplayEditor", Some(proc), HBRUSH::default())?;
    let drafts = rows
        .iter()
        .map(|row| {
            let preference = cfg
                .display_preference_for(&row.id)
                .cloned()
                .unwrap_or_default();
            let (access_choice, custom_vcp) =
                AccessChoice::from_access(preference.brightness_access);
            let effective_hdr_mode = preference.effective_hdr_brightness_mode();
            Draft {
                name: preference.name,
                order: preference
                    .order
                    .map_or_else(String::new, |order| order.to_string()),
                show_in_tray: !preference.hide_from_tray,
                access_choice,
                custom_vcp,
                skip_auto_reapply: preference.skip_auto_reapply,
                sdr_as_main_slider: effective_hdr_mode == HdrBrightnessMode::SdrWhiteLevel,
                hdr_brightness_mode: preference.hdr_brightness_mode,
                curve: cfg
                    .calibration_for(&row.id)
                    .map_or_else(String::new, |curve| {
                        curve
                            .configured_points()
                            .iter()
                            .map(|point| format!("{}:{}", point.input, point.output))
                            .collect::<Vec<_>>()
                            .join(", ")
                    }),
            }
        })
        .collect();
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        dpi: Cell::new(dpi),
        font: Cell::new(font(scale(15), 400)),
        displays: rows,
        drafts: RefCell::new(drafts),
        current: Cell::new(0),
        saving: Cell::new(false),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        ex_style,
        w!("SOGRustDisplayEditor"),
        w!("显示器设置"),
        style,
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
        let old = state.font.replace(font(scale_px(15, actual_dpi), 400));
        let _ = DeleteObject(old);
    }
    if let Err(error) = children(hwnd, &state) {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    layout(hwnd, &state);
    let dark = BOOL::from(palette.dark);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        std::ptr::from_ref(&dark).cast(),
        size_of::<BOOL>() as u32,
    );
    if !test && !state.closing.get() {
        state.modal.set(true);
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetFocus(control(hwnd, DISPLAY));
    }
    if state.closing.get() {
        Err("显示器设置窗口已关闭。".into())
    } else {
        Ok(hwnd)
    }
}

unsafe fn layout(hwnd: HWND, p: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let dpi = p.dpi.get();
    let s = |value: i32| scale_px(value, dpi);
    let x = s(24);
    let width = (client.right - 2 * x).max(1);
    let bottom = client.bottom - s(58);
    for (id, r) in [
        (LBL_DISPLAY, rect(x, s(16), width, s(24))),
        (DISPLAY, rect(x, s(42), width, s(215))),
        (LBL_NAME, rect(x, s(78), width, s(24))),
        (NAME, rect(x, s(104), width, s(44))),
        (LBL_ORDER, rect(x, s(158), width, s(24))),
        (ORDER, rect(x, s(184), s(96), s(44))),
        (
            SHOW_IN_TRAY,
            rect(x + s(118), s(184), (width - s(118)).max(1), s(44)),
        ),
        (LBL_ACCESS, rect(x, s(240), s(96), s(24))),
        (
            BRIGHTNESS_ACCESS,
            rect(x + s(108), s(236), (width - s(212)).max(1), s(196)),
        ),
        (CUSTOM_VCP, rect(x + width - s(96), s(234), s(96), s(28))),
        (BRIGHTNESS_ACCESS_HINT, rect(x, s(265), width, s(24))),
        (LBL_CURVE, rect(x, s(294), width, s(24))),
        (CURVE, rect(x, s(320), width, s(44))),
        (LBL_CURVE_HINT, rect(x, s(370), width, s(24))),
        (SKIP_AUTO_REAPPLY, rect(x, s(398), width, s(44))),
        (LBL_SKIP_HINT, rect(x, s(443), width, s(34))),
        (SDR_AS_MAIN_SLIDER, rect(x, s(478), width, s(44))),
        (LBL_SDR_HINT, rect(x, s(523), width, s(34))),
        (STATUS, rect(x, s(558), width, (bottom - s(562)).max(1))),
        (IDOK.0, rect(client.right - s(132), bottom, s(108), s(44))),
        (
            IDCANCEL.0,
            rect(client.right - s(250), bottom, s(108), s(44)),
        ),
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
    for edit_id in [NAME, ORDER, CUSTOM_VCP, CURVE] {
        editor_ui::style_edit(control(hwnd, edit_id), p.palette, dpi, p.font.get(), false);
    }
    let _ = RedrawWindow(hwnd, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
}

unsafe fn children(hwnd: HWND, p: &Editor) -> Result<(), String> {
    let zero = rect(0, 0, 1, 1);
    add(
        hwnd,
        LBL_DISPLAY,
        "显示器",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    let picker = add(
        hwnd,
        DISPLAY,
        "",
        w!("COMBOBOX"),
        WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        zero,
    )?;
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
        LBL_NAME,
        "自定义名称（留空使用设备名称）",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    let name = add(
        hwnd,
        NAME,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        zero,
    )?;
    SendMessageW(name, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));
    add(
        hwnd,
        LBL_ORDER,
        "顺序（1–256，越小越靠前）",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    let order = add(
        hwnd,
        ORDER,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
        zero,
    )?;
    SendMessageW(order, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    add(
        hwnd,
        SHOW_IN_TRAY,
        "在托盘显示",
        w!("BUTTON"),
        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        zero,
    )?;
    add(
        hwnd,
        LBL_ACCESS,
        "亮度接口",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    let access = add(
        hwnd,
        BRIGHTNESS_ACCESS,
        "",
        w!("COMBOBOX"),
        WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        zero,
    )?;
    for option in [
        "标准亮度（DXVA2）",
        "VCP 亮度（0x10）",
        "VCP 背光控制（0x13）",
        "VCP 白光背光（0x6B）",
        "VCP 对比度（0x12）",
        "自定义 VCP 码…",
    ] {
        if SendMessageW(
            access,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(option).as_ptr() as isize),
        )
        .0 < 0
        {
            return Err("无法加载亮度接口选项".into());
        }
    }
    let custom_vcp = add(
        hwnd,
        CUSTOM_VCP,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE((ES_CENTER | ES_AUTOHSCROLL) as u32),
        zero,
    )?;
    SendMessageW(custom_vcp, EM_SETLIMITTEXT, WPARAM(6), LPARAM(0));
    add(
        hwnd,
        BRIGHTNESS_ACCESS_HINT,
        "",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    add(
        hwnd,
        LBL_CURVE,
        "校准点  输入百分比 → 输出百分比",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    let edit = add(
        hwnd,
        CURVE,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        zero,
    )?;
    SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(1500), LPARAM(0));
    add(
        hwnd,
        LBL_CURVE_HINT,
        "例如 0:10, 50:60, 100:85。留空使用完整亮度范围。",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    add(
        hwnd,
        SKIP_AUTO_REAPPLY,
        "跳过自动重应用",
        w!("BUTTON"),
        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        zero,
    )?;
    add(
        hwnd,
        LBL_SKIP_HINT,
        "跳过唤醒、重连时的亮度重应用，以及空闲压暗。",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    add(
        hwnd,
        SDR_AS_MAIN_SLIDER,
        "HDR 时使用 SDR 白级作为主亮度",
        w!("BUTTON"),
        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        zero,
    )?;
    add(
        hwnd,
        LBL_SDR_HINT,
        "仅 HDR active 时生效，亮度、预设和定时改写 SDR 白级。",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    add(hwnd, STATUS, "", w!("STATIC"), STATIC_LITERAL, zero)?;
    add(
        hwnd,
        IDOK.0,
        "保存",
        w!("BUTTON"),
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
        zero,
    )?;
    add(hwnd, IDCANCEL.0, "关闭", w!("BUTTON"), WS_TABSTOP, zero)?;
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
            let (input, output) = point
                .split_once([':', '：'])
                .ok_or("每个校准点请使用“输入:输出”")?;
            let percent = |value: &str| {
                value
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "校准点须为 0–100 的整数")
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
        sdr_as_main_slider: SendMessageW(
            control(hwnd, SDR_AS_MAIN_SLIDER),
            BM_GETCHECK,
            WPARAM(0),
            LPARAM(0),
        )
        .0 == 1,
        hdr_brightness_mode: previous.hdr_brightness_mode,
        curve: text(control(hwnd, CURVE)),
    };
    p.drafts.borrow_mut()[index] = draft;
}

unsafe fn show_fields(hwnd: HWND, p: &Editor, draft: &Draft) {
    let _redraw = WindowRedrawBatch::new(hwnd);
    set_text(control(hwnd, NAME), &draft.name);
    set_text(control(hwnd, ORDER), &draft.order);
    SendMessageW(
        control(hwnd, SKIP_AUTO_REAPPLY),
        BM_SETCHECK,
        WPARAM(usize::from(draft.skip_auto_reapply)),
        LPARAM(0),
    );
    SendMessageW(
        control(hwnd, SDR_AS_MAIN_SLIDER),
        BM_SETCHECK,
        WPARAM(usize::from(draft.sdr_as_main_slider)),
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
        DisplayConnection::Internal => "内置屏使用 WMI 调光。",
        DisplayConnection::External => {
            "支持 DXVA2、0x10/0x13/0x6B/0x12 或自定义安全十六进制 VCP 码。"
        }
        DisplayConnection::Disconnected => "连接显示器后可更改亮度接口。",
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
    let hdr_brightness_mode = if draft.sdr_as_main_slider {
        HdrBrightnessMode::SdrWhiteLevel
    } else if draft.hdr_brightness_mode == HdrBrightnessMode::SdrWhiteLevel {
        HdrBrightnessMode::Auto
    } else {
        draft.hdr_brightness_mode
    };
    let preference = DisplayPreference {
        name: draft.name.trim().into(),
        order: if order.is_empty() {
            None
        } else {
            Some(order.parse().map_err(|_| "显示顺序须为 1–256 的整数")?)
        },
        hide_from_tray: !draft.show_in_tray,
        brightness_access,
        skip_auto_reapply: draft.skip_auto_reapply,
        sdr_as_main_slider: draft.sdr_as_main_slider,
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
                set_text(control(hwnd, STATUS), &format!("{}：{error}", row.label));
                return;
            }
        }
    }
    match app::submit_display_settings(hwnd, updates) {
        Ok(true) => {
            p.saving.set(true);
            set_editable(hwnd, p);
            set_text(control(hwnd, STATUS), "正在保存…");
        }
        Ok(false) => set_text(control(hwnd, STATUS), "设置已保存"),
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
        |error| format!("保存失败，编辑内容已保留。{error}"),
        |()| "已保存。".into(),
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
            (id, BN_CLICKED) if id == IDOK.0 => save(hwnd, &p),
            (id, BN_CLICKED) if id == IDCANCEL.0 => close(hwnd, &p),
            _ => {}
        },
        WM_DPICHANGED => {
            let dpi = (wparam.0 as u16 as u32).max(96);
            p.dpi.set(dpi);
            let old = p.font.replace(font(scale_px(15, dpi), 400));
            for id in ALL_CONTROLS {
                SendMessageW(
                    control(hwnd, id),
                    WM_SETFONT,
                    WPARAM(p.font.get().0 as usize),
                    LPARAM(0),
                );
            }
            let _ = DeleteObject(old);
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
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.palette.ink);
            let (color, brush) = if msg == WM_CTLCOLORSTATIC {
                (p.palette.bg, p.background)
            } else {
                (p.palette.surface, p.surface)
            };
            SetBkColor(dc, color);
            return LRESULT(brush.0 as isize);
        }
        WM_ERASEBKGND => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            FillRect(HDC(wparam.0 as *mut _), &client, p.background);
            return LRESULT(1);
        }
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}
