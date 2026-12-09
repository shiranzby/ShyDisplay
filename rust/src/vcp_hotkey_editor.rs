//! Native editor for display property (VCP / HDR white level) and preset hotkeys.
use crate::{
    antialias::FluentIcon,
    app,
    editor_ui::{self, ButtonKind, SectionHeader},
    panel,
    theme::Palette,
    win::*,
};
use sog::{
    config::{valid_display_id, Config, Hotkey, VcpHotkey},
    i18n::{self, t, tr, Locale},
    native::DisplayInfo,
    preset::{BrightnessPreset, PresetHotkey},
    vcp::{VcpAdjustment, VcpProperty},
};
use std::{
    cell::{Cell, RefCell},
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
            Input::KeyboardAndMouse::{
                EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetFocus, VK_CONTROL,
                VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_TAB,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

const LBL_TITLE: i32 = 379;
const LBL_SUBTITLE: i32 = 380;
const BINDINGS: i32 = 381;
const DISPLAY: i32 = 382;
const IDENTITY: i32 = 383;
const PROPERTY: i32 = 384;
const ACTION: i32 = 385;
const VALUE: i32 = 386;
const CAPTURE: i32 = 387;
const REMOVE: i32 = 388;
const STATUS: i32 = 389;
const NEW: i32 = 390;
const PRESET_TARGET: i32 = 391;
const VALUE_LABEL: i32 = 392;
const VALUE_HINT: i32 = 393;
const ACTION_LABEL: i32 = 395;
const TARGET_LABEL: i32 = 396;
const KEY_LABEL: i32 = 397;
const CAP_HINT: i32 = 398;

const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;

const PROPERTIES: [VcpProperty; 3] = [
    VcpProperty::Contrast,
    VcpProperty::Volume,
    VcpProperty::SdrWhiteLevel,
];
const PRESET_ACTION: usize = PROPERTIES.len();

const COMBO: WINDOW_STYLE = WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0);
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const STATIC_CENTER: WINDOW_STYLE = WINDOW_STYLE(0x0280); // SS_CENTERIMAGE | SS_NOPREFIX
const STATIC_ELLIPSIS: WINDOW_STYLE = WINDOW_STYLE(0x4080); // SS_ENDELLIPSIS | SS_NOPREFIX
const STATIC_STATUS: WINDOW_STYLE = WINDOW_STYLE(0x4280); // SS_ENDELLIPSIS | SS_CENTERIMAGE | SS_NOPREFIX
const STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const EX_STYLE: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

const PREF_CLIENT_W: i32 = 600;
const PREF_CLIENT_H: i32 = 490;
const MIN_CLIENT_W: i32 = 520;
const MIN_CLIENT_H: i32 = 440;

const ALL_CONTROLS: [i32; 21] = [
    LBL_TITLE,
    LBL_SUBTITLE,
    BINDINGS,
    NEW,
    REMOVE,
    ACTION_LABEL,
    PROPERTY,
    ACTION,
    TARGET_LABEL,
    DISPLAY,
    PRESET_TARGET,
    IDENTITY,
    VALUE_LABEL,
    VALUE,
    VALUE_HINT,
    KEY_LABEL,
    CAPTURE,
    CAP_HINT,
    STATUS,
    IDOK.0,
    IDCANCEL.0,
];

fn strip_hdr_prefix(id: &str) -> &str {
    if id.len() >= 4 && id[..4].eq_ignore_ascii_case("hdr:") {
        &id[4..]
    } else {
        id
    }
}

fn property_label(property: VcpProperty, locale: Locale) -> &'static str {
    match property {
        VcpProperty::Contrast => tr(locale, "对比度", "Contrast"),
        VcpProperty::Volume => tr(locale, "音量", "Volume"),
        VcpProperty::SdrWhiteLevel => tr(locale, "HDR/SDR 白级", "HDR/SDR white level"),
        VcpProperty::InputSource => tr(locale, "输入源", "Input source"),
        VcpProperty::PowerState => tr(locale, "电源状态", "Power state"),
        VcpProperty::Custom(_) => tr(locale, "自定义 VCP", "Custom VCP"),
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Binding {
    Vcp(VcpHotkey),
    Preset(PresetHotkey),
}

impl Binding {
    fn key(&self) -> Hotkey {
        match self {
            Self::Vcp(binding) => binding.key,
            Self::Preset(binding) => binding.key,
        }
    }
}

struct PresetChoice {
    id: String,
    label: String,
    unavailable: Option<&'static str>,
}

struct Pending {
    bindings: Vec<Binding>,
    selected: usize,
    message: &'static str,
}

struct Editor {
    owner: HWND,
    focus: HWND,
    palette: Palette,
    background: HBRUSH,
    surface: HBRUSH,
    control_brush: HBRUSH,
    footer_brush: HBRUSH,
    font: Cell<HFONT>,
    title_font: Cell<HFONT>,
    section_font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    dpi: Cell<u32>,
    devices: Vec<(String, String, bool)>,
    presets: Vec<PresetChoice>,
    bindings: RefCell<Vec<Binding>>,
    pending: RefCell<Option<Pending>>,
    key: Cell<Option<Hotkey>>,
    capturing: Cell<bool>,
    key_up: Cell<Option<u32>>,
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
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Editor;
    if ptr.is_null() {
        return None;
    }
    // Win32 can close the dialog during a synchronous message.
    Rc::increment_strong_count(ptr);
    Some(Rc::from_raw(ptr))
}

unsafe fn control(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id).unwrap_or_default()
}

fn scale_px(value: i32, dpi: u32) -> i32 {
    editor_ui::scale(value, dpi)
}

unsafe fn selected(hwnd: HWND, id: i32) -> Option<usize> {
    let value = SendMessageW(control(hwnd, id), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    usize::try_from(value).ok()
}

unsafe fn select(hwnd: HWND, id: i32, index: usize) {
    SendMessageW(control(hwnd, id), CB_SETCURSEL, WPARAM(index), LPARAM(0));
}

unsafe fn combo_item(combo: HWND, caption: &str) -> Result<(), String> {
    if SendMessageW(
        combo,
        CB_ADDSTRING,
        WPARAM(0),
        LPARAM(wide(caption).as_ptr() as isize),
    )
    .0 < 0
    {
        return Err(t(
            "无法填充显示器属性快捷键列表",
            "Failed to populate display property hotkey list.",
        )
        .into());
    }
    Ok(())
}

unsafe fn widget(
    hwnd: HWND,
    state: &Editor,
    id: i32,
    class: PCWSTR,
    caption: &str,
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

fn devices(displays: &[DisplayInfo], cfg: &Config) -> Result<Vec<(String, String, bool)>, String> {
    let locale = i18n::current();
    let preferred_name = |id: &str| {
        cfg.display_preference_for(id)
            .map(|preference| preference.name.as_str())
            .filter(|name| !name.is_empty())
    };
    let mut devices = Vec::<(String, String, bool)>::new();
    for display in displays
        .iter()
        .filter(|display| valid_display_id(&display.id))
    {
        if devices
            .iter()
            .any(|(id, _, _)| id.eq_ignore_ascii_case(&display.id))
        {
            return Err(t(
                "显示器身份重复，请刷新后重试",
                "Duplicate display identity. Refresh displays and try again.",
            )
            .into());
        }
        let label = editor_ui::display_friendly_name(
            &display.name,
            &display.source,
            display.internal,
            preferred_name(&display.id),
            locale,
        );
        devices.push((display.id.clone(), label, display.internal));
    }
    for binding in &cfg.vcp_hotkeys {
        let bare = strip_hdr_prefix(&binding.device_id);
        if !devices.iter().any(|(id, _, _)| {
            id.eq_ignore_ascii_case(&binding.device_id) || id.eq_ignore_ascii_case(bare)
        }) {
            let fallback = if binding.property == VcpProperty::SdrWhiteLevel {
                tr(locale, "显示器", "Display")
            } else {
                tr(locale, "外接显示器", "External display")
            };
            let name = preferred_name(bare).unwrap_or(fallback);
            let label = match locale {
                Locale::Zh => format!("{name}（未连接）"),
                Locale::En => format!("{name} (Offline)"),
            };
            devices.push((binding.device_id.clone(), label, false));
        }
    }
    Ok(devices)
}

fn preset_choices(presets: &[BrightnessPreset], bindings: &[PresetHotkey]) -> Vec<PresetChoice> {
    let locale = i18n::current();
    let mut choices = presets
        .iter()
        .map(|preset| {
            let unavailable = if !preset.enabled {
                Some(tr(locale, "已停用", "Disabled"))
            } else if !preset.is_available() {
                Some(tr(
                    locale,
                    "没有亮度或主题目标",
                    "No brightness or theme target",
                ))
            } else {
                None
            };
            let same_name = presets.iter().any(|other| {
                other.id != preset.id && other.name.eq_ignore_ascii_case(&preset.name)
            });
            let mut label = if same_name {
                format!("{} · {}", preset.name, preset.id)
            } else {
                preset.name.clone()
            };
            if let Some(reason) = unavailable {
                match locale {
                    Locale::Zh => label.push_str(&format!("（{reason}）")),
                    Locale::En => label.push_str(&format!(" ({reason})")),
                }
            }
            PresetChoice {
                id: preset.id.clone(),
                label,
                unavailable,
            }
        })
        .collect::<Vec<_>>();
    for binding in bindings {
        if preset_selection(&choices, Some(&binding.preset_id)).is_none() {
            let label = match locale {
                Locale::Zh => format!("已删除预设 · {}", binding.preset_id),
                Locale::En => format!("Deleted preset · {}", binding.preset_id),
            };
            choices.push(PresetChoice {
                id: binding.preset_id.clone(),
                label,
                unavailable: Some(tr(locale, "已删除", "Deleted")),
            });
        }
    }
    choices
}

fn preset_selection(choices: &[PresetChoice], id: Option<&str>) -> Option<usize> {
    match id {
        Some(id) => choices
            .iter()
            .position(|choice| choice.id.eq_ignore_ascii_case(id)),
        None => choices
            .iter()
            .position(|choice| choice.unavailable.is_none()),
    }
}

pub(crate) unsafe fn show(
    owner: HWND,
    displays: &[DisplayInfo],
    cfg: &Config,
    presets: &[BrightnessPreset],
    palette: Palette,
    test: bool,
) -> Result<HWND, String> {
    let devices = devices(displays, cfg)?;
    let presets = preset_choices(presets, &cfg.preset_hotkeys);
    let bindings = cfg
        .vcp_hotkeys
        .iter()
        .cloned()
        .map(Binding::Vcp)
        .chain(cfg.preset_hotkeys.iter().cloned().map(Binding::Preset))
        .collect();
    let work = if let Some(area) = panel::test_workarea(test)? {
        area
    } else {
        window_work_area(owner)?
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let s = |value: i32| scale_px(value, dpi);
    let (width, height) = fit_window_size(
        (s(PREF_CLIENT_W), s(PREF_CLIENT_H)),
        (s(MIN_CLIENT_W), s(MIN_CLIENT_H)),
        work,
        STYLE,
        EX_STYLE,
        dpi,
    )
    .ok_or_else(|| {
        t(
            "当前显示区域过小，无法打开显示器属性快捷键",
            "Display work area is too small to open Display Property Hotkeys.",
        )
    })?;
    register("SOGRustVcpHotkeyEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        control_brush: CreateSolidBrush(editor_ui::edit_bg(palette)),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(palette)),
        font: Cell::new(font(s(14), 400)),
        title_font: Cell::new(font(s(20), 600)),
        section_font: Cell::new(font(s(14), 600)),
        hint_font: Cell::new(font(s(12), 400)),
        dpi: Cell::new(dpi),
        devices,
        presets,
        bindings: RefCell::new(bindings),
        pending: RefCell::new(None),
        key: Cell::new(None),
        capturing: Cell::new(false),
        key_up: Cell::new(None),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustVcpHotkeyEditor"),
        PCWSTR(wide(t("显示器属性快捷键", "Display Property Hotkeys")).as_ptr()),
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
            let _ = SetFocus(control(hwnd, BINDINGS));
        }
    }
    if state.closing.get() {
        return Err(t(
            "显示器属性快捷键窗口已关闭",
            "Display Property Hotkeys window was closed.",
        )
        .into());
    }
    Ok(hwnd)
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [SectionHeader<'static>; 2], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(18);
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(50));
    let header_h = s(58) + extra / 8;
    let footer_h = s(54) + extra / 25;
    let footer_y = (client.bottom - footer_h).max(header_h + s(310));
    let card_gap = s(10) + extra / 25;
    let bottom_gap = s(10) + extra / 25;
    let card_w = (client.right - pad * 2).max(1);
    let c1_h = s(78);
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
            title: t("热键列表", "Hotkeys"),
            icon: Some(FluentIcon::Keyboard),
        },
        SectionHeader {
            area: rect(
                card2.left + s(14),
                card2.top + s(10),
                (card_w - s(28)).max(1),
                s(20),
            ),
            title: t("动作与按键设置", "Action & Shortcut"),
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
    let extra = (client.bottom - s(MIN_CLIENT_H)).clamp(0, s(50));
    let ([card1, card2], _, footer_y) = card_geometry(client, dpi);

    let in_pad = s(14);
    let r_left = card1.left + in_pad;
    let r_right = card1.right - in_pad;
    let row_h = s(30);

    // Card 1 toolbar row: BINDINGS combo + NEW + REMOVE
    let tool_y = card1.top + s(36);
    let del_w = s(70);
    let new_w = s(88);
    let tool_gap = s(8);
    let del_x = r_right - del_w;
    let new_x = del_x - tool_gap - new_w;
    let bindings_w = (new_x - tool_gap - r_left).max(s(120));

    // Card 2 rows: Action, Target (+ identity), Value, Capture, Capability hint
    let label_w = s(88);
    let field_x = r_left + label_w + s(10);
    let field_w = (r_right - field_x).max(s(180));
    let half_w = (field_w - s(8)) / 2;

    let c2_start = card2.top + s(36);
    let c2_avail = (card2.bottom - s(10) - c2_start).max(s(180));
    let row_gap = ((c2_avail - s(166)) / 4).clamp(s(5), s(12));
    let y_action = c2_start;
    let y_target = y_action + row_h + row_gap;
    let y_ident = y_target + row_h + s(3);
    let y_value = y_ident + s(18) + row_gap;
    let y_key = y_value + row_h + row_gap;
    let capture_h = s(32);
    let y_cap_hint = y_key + capture_h + s(5);

    let val_w = s(84);
    let val_hint_x = field_x + val_w + s(10);
    let val_hint_w = (r_right - val_hint_x).max(s(80));

    // Tinted footer strip: status on left, Save + Close on right
    let btn_h = s(32);
    let btn_w = s(94);
    let btn_y = footer_y + ((client.bottom - footer_y - btn_h) / 2).max(s(8));
    let close_x = client.right - pad - btn_w;
    let save_x = close_x - s(10) - btn_w;
    let status_w = (save_x - s(12) - pad).max(1);

    let title_y = s(10) + extra / 25;
    let sub_y = title_y + s(26);

    let target_area = rect(field_x, y_target, field_w, s(200));
    for (id, area) in [
        (
            LBL_TITLE,
            rect(pad, title_y, (client.right - pad * 2).max(1), s(26)),
        ),
        (
            LBL_SUBTITLE,
            rect(pad, sub_y, (client.right - pad * 2).max(1), s(18)),
        ),
        (BINDINGS, rect(r_left, tool_y, bindings_w, s(210))),
        (NEW, rect(new_x, tool_y, new_w, row_h)),
        (REMOVE, rect(del_x, tool_y, del_w, row_h)),
        (ACTION_LABEL, rect(r_left, y_action, label_w, row_h)),
        (PROPERTY, rect(field_x, y_action, half_w, s(160))),
        (
            ACTION,
            rect(
                field_x + half_w + s(8),
                y_action,
                field_w - half_w - s(8),
                s(160),
            ),
        ),
        (TARGET_LABEL, rect(r_left, y_target, label_w, row_h)),
        (DISPLAY, target_area),
        (PRESET_TARGET, target_area),
        (IDENTITY, rect(field_x, y_ident, field_w, s(18))),
        (VALUE_LABEL, rect(r_left, y_value, label_w, row_h)),
        (VALUE, rect(field_x, y_value, val_w, row_h)),
        (VALUE_HINT, rect(val_hint_x, y_value, val_hint_w, row_h)),
        (KEY_LABEL, rect(r_left, y_key, label_w, capture_h)),
        (CAPTURE, rect(field_x, y_key, field_w, capture_h)),
        (CAP_HINT, rect(field_x, y_cap_hint, field_w, s(18))),
        (STATUS, rect(pad, btn_y, status_w, btn_h)),
        (IDOK.0, rect(save_x, btn_y, btn_w, btn_h)),
        (IDCANCEL.0, rect(close_x, btn_y, btn_w, btn_h)),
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

    for combo_id in [BINDINGS, PROPERTY, ACTION, DISPLAY, PRESET_TARGET] {
        let combo = control(hwnd, combo_id);
        editor_ui::style_combo(combo, state.palette);
        editor_ui::set_combo_height(combo, row_h);
    }
    editor_ui::style_edit(
        control(hwnd, VALUE),
        state.palette,
        dpi,
        state.font.get(),
        true,
    );
    let _ = RedrawWindow(
        hwnd,
        None,
        None,
        RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(hwnd: HWND, state: &Editor) -> Result<(), String> {
    let locale = i18n::current();
    let add = |id, class, caption, style| widget(hwnd, state, id, class, caption, style);

    let title = add(
        LBL_TITLE,
        w!("STATIC"),
        tr(locale, "显示器属性快捷键", "Display Property Hotkeys"),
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
            "为外接显示器对比度、音量、HDR 白级或亮度预设绑定全局键盘快捷键。",
            "Bind global keyboard shortcuts to monitor contrast, volume, HDR white level, or presets.",
        ),
        STATIC_ELLIPSIS,
    )?;
    SendMessageW(
        subtitle,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    add(BINDINGS, w!("COMBOBOX"), "", COMBO)?;
    add(NEW, w!("BUTTON"), tr(locale, "新建热键", "New"), WS_TABSTOP)?;
    add(
        REMOVE,
        w!("BUTTON"),
        tr(locale, "删除", "Delete"),
        WS_TABSTOP,
    )?;

    for (id, name) in [
        (ACTION_LABEL, tr(locale, "动作", "Action")),
        (TARGET_LABEL, tr(locale, "目标屏幕", "Display")),
        (VALUE_LABEL, tr(locale, "参数值", "Value")),
        (KEY_LABEL, tr(locale, "快捷键", "Shortcut")),
    ] {
        add(id, w!("STATIC"), name, STATIC_CENTER)?;
    }

    let properties = add(PROPERTY, w!("COMBOBOX"), "", COMBO)?;
    for property in PROPERTIES {
        combo_item(properties, property_label(property, locale))?;
    }
    combo_item(
        properties,
        tr(locale, "应用亮度预设", "Apply brightness preset"),
    )?;

    let actions = add(ACTION, w!("COMBOBOX"), "", COMBO)?;
    for action in [
        tr(locale, "设为固定值", "Set fixed value"),
        tr(locale, "增加", "Increase"),
        tr(locale, "减少", "Decrease"),
    ] {
        combo_item(actions, action)?;
    }

    let display = add(DISPLAY, w!("COMBOBOX"), "", COMBO)?;
    for (_, label, _) in &state.devices {
        combo_item(display, label)?;
    }
    let preset = add(PRESET_TARGET, w!("COMBOBOX"), "", COMBO)?;
    for choice in &state.presets {
        combo_item(preset, &choice.label)?;
    }

    let identity = add(IDENTITY, w!("STATIC"), "", STATIC_ELLIPSIS)?;
    SendMessageW(
        identity,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    let value = add(
        VALUE,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER | ES_AUTOHSCROLL) as u32),
    )?;
    SendMessageW(value, EM_SETLIMITTEXT, WPARAM(5), LPARAM(0));

    let value_hint = add(
        VALUE_HINT,
        w!("STATIC"),
        tr(
            locale,
            "以显示器报告的范围为准",
            "Bounded by monitor's reported range",
        ),
        STATIC_STATUS,
    )?;
    SendMessageW(
        value_hint,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    let capture = add(CAPTURE, w!("BUTTON"), "", WS_TABSTOP)?;
    if !SetWindowSubclass(capture, Some(capture_focus), 1, hwnd.0 as usize).as_bool() {
        return Err(t(
            "无法初始化快捷键录入",
            "Failed to initialize shortcut recorder.",
        )
        .into());
    }

    let cap_hint = add(CAP_HINT, w!("STATIC"), "", STATIC_ELLIPSIS)?;
    SendMessageW(
        cap_hint,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );

    let status_lbl = add(STATUS, w!("STATIC"), "", STATIC_STATUS)?;
    SendMessageW(
        status_lbl,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    add(
        IDOK.0,
        w!("BUTTON"),
        tr(locale, "保存", "Save"),
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
    )?;
    add(
        IDCANCEL.0,
        w!("BUTTON"),
        tr(locale, "关闭", "Close"),
        WS_TABSTOP,
    )?;

    layout(hwnd, state);
    let first = usize::from(!state.bindings.borrow().is_empty());
    load_bindings(hwnd, state, first)
}

fn binding_value(adjustment: VcpAdjustment) -> (usize, u32) {
    match adjustment {
        VcpAdjustment::SetRaw(value) => (0, value),
        VcpAdjustment::OffsetRaw(value) if value < 0 => (2, value.unsigned_abs()),
        VcpAdjustment::OffsetRaw(value) => (1, value.unsigned_abs()),
    }
}

unsafe fn load_bindings(hwnd: HWND, state: &Editor, index: usize) -> Result<(), String> {
    let locale = i18n::current();
    let entries = {
        let bindings = state.bindings.borrow();
        bindings
            .iter()
            .map(|binding| match binding {
                Binding::Vcp(binding) => {
                    let (mode, value) = binding_value(binding.adjustment);
                    let action = match locale {
                        Locale::Zh => ["设为", "增加", "减少"][mode],
                        Locale::En => ["Set", "+", "-"][mode],
                    };
                    let bare = strip_hdr_prefix(&binding.device_id);
                    let display = state
                        .devices
                        .iter()
                        .find(|(id, _, _)| {
                            id.eq_ignore_ascii_case(&binding.device_id)
                                || id.eq_ignore_ascii_case(bare)
                        })
                        .map_or(tr(locale, "显示器", "Display"), |(_, label, _)| label);
                    let unit = if binding.property == VcpProperty::SdrWhiteLevel {
                        " nit"
                    } else {
                        ""
                    };
                    format!(
                        "{} · {} {action} {value}{unit} · {display}",
                        binding.key.label(),
                        property_label(binding.property, locale)
                    )
                }
                Binding::Preset(binding) => {
                    let label = preset_selection(&state.presets, Some(&binding.preset_id))
                        .map_or(binding.preset_id.as_str(), |index| {
                            state.presets[index].label.as_str()
                        });
                    format!(
                        "{} · {} · {label}",
                        binding.key.label(),
                        tr(locale, "预设", "Preset")
                    )
                }
            })
            .collect::<Vec<_>>()
    };
    let combo = control(hwnd, BINDINGS);
    SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
    combo_item(combo, tr(locale, "新热键", "New hotkey"))?;
    for entry in entries {
        combo_item(combo, &entry)?;
    }
    select(hwnd, BINDINGS, index);
    load_selection(hwnd, state, index);
    Ok(())
}

unsafe fn load_selection(hwnd: HWND, state: &Editor, index: usize) {
    let _batch = WindowRedrawBatch::new(hwnd);
    let binding = index
        .checked_sub(1)
        .and_then(|index| state.bindings.borrow().get(index).cloned());
    let mut property = if state.devices.is_empty() && !state.presets.is_empty() {
        PRESET_ACTION
    } else {
        0
    };
    let mut action = 0;
    let mut value = String::new();
    let mut device = (!state.devices.is_empty()).then_some(0);
    let mut preset_id = None;
    state.key.set(binding.as_ref().map(Binding::key));
    match binding.as_ref() {
        Some(Binding::Vcp(binding)) => {
            let bare = strip_hdr_prefix(&binding.device_id);
            device = state.devices.iter().position(|(id, _, _)| {
                id.eq_ignore_ascii_case(&binding.device_id) || id.eq_ignore_ascii_case(bare)
            });
            property = match binding.property {
                VcpProperty::Contrast => 0,
                VcpProperty::Volume => 1,
                VcpProperty::SdrWhiteLevel => 2,
                _ => 0,
            };
            let (mode, amount) = binding_value(binding.adjustment);
            action = mode;
            value = amount.to_string();
        }
        Some(Binding::Preset(binding)) => {
            property = PRESET_ACTION;
            preset_id = Some(binding.preset_id.as_str());
        }
        None => {}
    }
    select(hwnd, DISPLAY, device.unwrap_or(usize::MAX));
    select(
        hwnd,
        PRESET_TARGET,
        preset_selection(&state.presets, preset_id).unwrap_or(usize::MAX),
    );
    select(hwnd, PROPERTY, property);
    select(hwnd, ACTION, action);
    set_text(control(hwnd, VALUE), &value);
    set_capture(hwnd, state, false);
    update_mode(hwnd, state);
}

unsafe fn status(hwnd: HWND, message: &str) {
    set_text(control(hwnd, STATUS), message);
}

unsafe fn is_preset_mode(hwnd: HWND) -> bool {
    selected(hwnd, PROPERTY) == Some(PRESET_ACTION)
}

unsafe fn selected_preset(hwnd: HWND, state: &Editor) -> Option<&PresetChoice> {
    state.presets.get(selected(hwnd, PRESET_TARGET)?)
}

unsafe fn update_value_labels(hwnd: HWND) {
    let locale = i18n::current();
    let preset_mode = is_preset_mode(hwnd);
    set_text(
        control(hwnd, TARGET_LABEL),
        if preset_mode {
            tr(locale, "目标预设", "Preset")
        } else {
            tr(locale, "目标屏幕", "Display")
        },
    );
    let property = selected(hwnd, PROPERTY).and_then(|index| PROPERTIES.get(index).copied());
    if property == Some(VcpProperty::SdrWhiteLevel) {
        set_text(
            control(hwnd, VALUE_LABEL),
            tr(locale, "白级 (nit)", "White level"),
        );
        let hint = if selected(hwnd, ACTION) == Some(0) {
            tr(locale, "80–480 nit，步长 4", "80–480 nit, step 4")
        } else {
            tr(locale, "4–400 nit，步长 4", "4–400 nit, step 4")
        };
        set_text(control(hwnd, VALUE_HINT), hint);
    } else {
        set_text(control(hwnd, VALUE_LABEL), tr(locale, "参数值", "Value"));
        set_text(
            control(hwnd, VALUE_HINT),
            tr(
                locale,
                "以显示器报告的范围为准",
                "Bounded by monitor's reported range",
            ),
        );
    }
    let cap_hint = if preset_mode {
        tr(
            locale,
            "按下快捷键时立即应用所选亮度预设；支持键盘组合键或 F1–F24。",
            "Applies the chosen brightness preset immediately; use a key combo or F1–F24.",
        )
    } else if property == Some(VcpProperty::SdrWhiteLevel) {
        tr(
            locale,
            "适用于开启 HDR 的内置或外接屏幕；支持键盘组合键或 F1–F24。",
            "Applies to built-in or external displays in HDR; use a key combo or F1–F24.",
        )
    } else {
        tr(
            locale,
            "仅支持已连接的外接显示器（DDC/CI）；支持键盘组合键或 F1–F24。",
            "External DDC/CI monitors only; use a key combo or F1–F24.",
        )
    };
    set_text(control(hwnd, CAP_HINT), cap_hint);
}

unsafe fn update_mode(hwnd: HWND, state: &Editor) {
    let preset_mode = is_preset_mode(hwnd);
    let _ = ShowWindow(
        control(hwnd, PRESET_TARGET),
        if preset_mode { SW_SHOWNA } else { SW_HIDE },
    );
    for id in [DISPLAY, IDENTITY, ACTION, VALUE_LABEL, VALUE, VALUE_HINT] {
        let _ = ShowWindow(
            control(hwnd, id),
            if preset_mode { SW_HIDE } else { SW_SHOWNA },
        );
    }
    update_value_labels(hwnd);
    update_target(hwnd, state);
}

unsafe fn update_target(hwnd: HWND, state: &Editor) {
    let locale = i18n::current();
    if is_preset_mode(hwnd) {
        match selected_preset(hwnd, state) {
            Some(choice) if choice.unavailable.is_some() => status(
                hwnd,
                tr(
                    locale,
                    "此预设不可用。请选择已启用的预设，或删除此热键。",
                    "This preset is unavailable. Pick an enabled preset or delete this hotkey.",
                ),
            ),
            Some(_) => status(hwnd, ""),
            None => status(
                hwnd,
                tr(
                    locale,
                    "请先在亮度预设中创建并启用预设。",
                    "Create and enable a brightness preset first.",
                ),
            ),
        }
    } else {
        let property = selected(hwnd, PROPERTY).and_then(|index| PROPERTIES.get(index).copied());
        let selected_device = selected(hwnd, DISPLAY).and_then(|index| state.devices.get(index));
        let id = selected_device.map_or("", |(id, _, _)| id.as_str());
        set_text(control(hwnd, IDENTITY), id);
        status(
            hwnd,
            if state.devices.is_empty() {
                tr(
                    locale,
                    "连接显示器后可使用显示器属性热键。",
                    "Connect a display to configure property hotkeys.",
                )
            } else if property != Some(VcpProperty::SdrWhiteLevel)
                && selected_device.is_some_and(|(_, _, internal)| *internal)
            {
                tr(
                    locale,
                    "对比度和音量热键仅支持外接显示器，请改选外接屏或切换为 SDR 白级。",
                    "Contrast and volume hotkeys require an external monitor, or switch to SDR white level.",
                )
            } else {
                ""
            },
        );
    }
    update_enabled(hwnd, state);
}

unsafe fn update_enabled(hwnd: HWND, state: &Editor) {
    let ready = state.pending.borrow().is_none();
    let preset_mode = is_preset_mode(hwnd);
    let can_choose_display = ready && !preset_mode && !state.devices.is_empty();
    let can_choose_preset = ready && preset_mode && !state.presets.is_empty();
    let can_edit = if preset_mode {
        ready && selected_preset(hwnd, state).is_some_and(|choice| choice.unavailable.is_none())
    } else {
        can_choose_display
    };
    let can_remove = ready && selected(hwnd, BINDINGS).is_some_and(|index| index > 0);
    for id in [DISPLAY, ACTION, VALUE] {
        let _ = EnableWindow(control(hwnd, id), can_choose_display);
    }
    let _ = EnableWindow(control(hwnd, PRESET_TARGET), can_choose_preset);
    for id in [CAPTURE, IDOK.0] {
        let _ = EnableWindow(control(hwnd, id), can_edit);
    }
    for id in [BINDINGS, PROPERTY, NEW, IDCANCEL.0] {
        let _ = EnableWindow(control(hwnd, id), ready);
    }
    let _ = EnableWindow(control(hwnd, REMOVE), can_remove);
}

unsafe fn set_capture(hwnd: HWND, state: &Editor, active: bool) {
    let locale = i18n::current();
    state.capturing.set(active);
    let caption = if active {
        tr(
            locale,
            "按下组合键…（Esc 取消）",
            "Press key combination… (Esc to cancel)",
        )
        .into()
    } else {
        state.key.get().map_or_else(
            || {
                tr(
                    locale,
                    "点击录入组合键或 F1–F24",
                    "Click to record shortcut or F1–F24",
                )
                .into()
            },
            |key| match locale {
                Locale::Zh => format!("{} · 点击更改", key.label()),
                Locale::En => format!("{} · Click to change", key.label()),
            },
        )
    };
    let button = control(hwnd, CAPTURE);
    set_text(button, &caption);
    let _ = InvalidateRect(button, None, false);
}

unsafe fn record(hwnd: HWND, state: &Editor, key: Hotkey) {
    if key.is_mouse() || key.validate().is_err() {
        status(
            hwnd,
            t(
                "请输入键盘组合键或 F1–F24。",
                "Press a keyboard combination or F1–F24.",
            ),
        );
        return;
    }
    state.key.set(Some(key));
    set_capture(hwnd, state, false);
    status(
        hwnd,
        t(
            "已录入快捷键，点击“保存”后生效。",
            "Shortcut recorded. Click Save to apply.",
        ),
    );
}

/// Give a focused recorder priority over hotkeys already registered by the app.
pub(crate) unsafe fn capture_registered(hwnd: HWND, key: Hotkey) -> bool {
    let Some(state) = editor(hwnd).filter(|state| state.capturing.get()) else {
        return false;
    };
    if GetForegroundWindow() != hwnd || GetFocus() != control(hwnd, CAPTURE) {
        return false;
    }
    record(hwnd, &state, key);
    true
}

unsafe extern "system" fn capture_focus(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    parent: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(capture_focus), subclass_id);
        return DefSubclassProc(hwnd, message, wparam, lparam);
    }
    if message == WM_KILLFOCUS {
        let dialog = HWND(parent as *mut _);
        if let Some(state) = editor(dialog) {
            state.key_up.set(None);
            if state.capturing.get() {
                set_capture(dialog, &state, false);
                status(
                    dialog,
                    t("已取消本次录入。", "Shortcut recording cancelled."),
                );
            }
        }
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

/// Consume capture keystrokes before IsDialogMessageW handles dialog shortcuts.
pub(crate) unsafe fn handle_key_message(hwnd: HWND, msg: &MSG) -> bool {
    if !matches!(
        msg.message,
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR
    ) || msg.hwnd != control(hwnd, CAPTURE)
    {
        return false;
    }
    let Some(state) = editor(hwnd) else {
        return false;
    };
    let key = msg.wParam.0 as u32;
    match msg.message {
        WM_KEYDOWN | WM_SYSKEYDOWN if state.key_up.get() == Some(key) => true,
        WM_KEYDOWN | WM_SYSKEYDOWN if state.capturing.get() && key != u32::from(VK_TAB.0) => {
            state.key_up.set(Some(key));
            if key == u32::from(VK_ESCAPE.0) {
                set_capture(hwnd, &state, false);
                status(hwnd, t("已取消本次录入。", "Shortcut recording cancelled."));
            } else if msg.lParam.0 & (1 << 30) == 0
                && !matches!(key, 0x10..=0x12 | 0x5b..=0x5c | 0xa0..=0xa5)
            {
                let mut modifiers = 0;
                for (vk, bit) in [
                    (VK_MENU, 1),
                    (VK_CONTROL, 2),
                    (VK_SHIFT, 4),
                    (VK_LWIN, 8),
                    (VK_RWIN, 8),
                ] {
                    if GetKeyState(i32::from(vk.0)) < 0 {
                        modifiers |= bit;
                    }
                }
                record(hwnd, &state, Hotkey { key, modifiers });
            }
            true
        }
        WM_KEYUP | WM_SYSKEYUP if state.key_up.get() == Some(key) => {
            state.key_up.set(None);
            true
        }
        WM_CHAR | WM_SYSCHAR if state.capturing.get() || state.key_up.get().is_some() => true,
        _ => false,
    }
}

unsafe fn read_binding(hwnd: HWND, state: &Editor) -> Result<Binding, String> {
    let locale = i18n::current();
    let key = state
        .key
        .get()
        .ok_or_else(|| tr(locale, "请先录入快捷键。", "Record a shortcut first."))?;
    if is_preset_mode(hwnd) {
        let preset = selected_preset(hwnd, state)
            .filter(|choice| choice.unavailable.is_none())
            .ok_or_else(|| {
                tr(
                    locale,
                    "请选择已启用且包含亮度目标的预设。",
                    "Select an enabled preset with a valid target.",
                )
            })?;
        return Ok(Binding::Preset(PresetHotkey {
            key,
            preset_id: preset.id.clone(),
        }));
    }
    let device = selected(hwnd, DISPLAY)
        .and_then(|index| state.devices.get(index))
        .ok_or_else(|| tr(locale, "请选择目标显示器。", "Select a target display."))?;
    let property = selected(hwnd, PROPERTY)
        .and_then(|index| PROPERTIES.get(index))
        .copied()
        .ok_or_else(|| tr(locale, "请选择显示属性。", "Select a display property."))?;
    if property != VcpProperty::SdrWhiteLevel && device.2 {
        return Err(tr(
            locale,
            "对比度和音量热键仅支持外接显示器。",
            "Contrast and volume hotkeys require an external monitor.",
        )
        .into());
    }
    let value = text(control(hwnd, VALUE))
        .trim()
        .parse::<i32>()
        .map_err(|_| tr(locale, "请输入有效值。", "Enter a valid number."))?;
    let adjustment = match selected(hwnd, ACTION) {
        Some(0) if property == VcpProperty::SdrWhiteLevel => {
            if !(80..=480).contains(&value) || value % 4 != 0 {
                return Err(tr(
                    locale,
                    "SDR 白级固定值须为 80–480 nit，步长为 4。",
                    "SDR white level must be 80–480 nit in 4-nit steps.",
                )
                .into());
            }
            VcpAdjustment::SetRaw(value as u32)
        }
        Some(0) => VcpAdjustment::SetRaw(u32::try_from(value).map_err(|_| {
            tr(
                locale,
                "参数值须为 0–65535。",
                "Value must be between 0 and 65535.",
            )
        })?),
        Some(1) if property == VcpProperty::SdrWhiteLevel => {
            if !(4..=400).contains(&value) || value % 4 != 0 {
                return Err(tr(
                    locale,
                    "SDR 白级偏移须为 4–400 nit，步长为 4。",
                    "SDR white level offset must be 4–400 nit in 4-nit steps.",
                )
                .into());
            }
            VcpAdjustment::OffsetRaw(value)
        }
        Some(2) if property == VcpProperty::SdrWhiteLevel => {
            if !(4..=400).contains(&value) || value % 4 != 0 {
                return Err(tr(
                    locale,
                    "SDR 白级偏移须为 4–400 nit，步长为 4。",
                    "SDR white level offset must be 4–400 nit in 4-nit steps.",
                )
                .into());
            }
            VcpAdjustment::OffsetRaw(-value)
        }
        Some(1) => {
            if !(1..=65535).contains(&value) {
                return Err(tr(
                    locale,
                    "偏移值须为 1–65535。",
                    "Offset must be between 1 and 65535.",
                )
                .into());
            }
            VcpAdjustment::OffsetRaw(value)
        }
        Some(2) => {
            if !(1..=65535).contains(&value) {
                return Err(tr(
                    locale,
                    "偏移值须为 1–65535。",
                    "Offset must be between 1 and 65535.",
                )
                .into());
            }
            VcpAdjustment::OffsetRaw(-value)
        }
        _ => return Err(tr(locale, "请选择调节方式。", "Select an adjustment mode.").into()),
    };
    let bare = strip_hdr_prefix(&device.0);
    let device_id = if property == VcpProperty::SdrWhiteLevel {
        format!("hdr:{}", bare.to_ascii_lowercase())
    } else {
        bare.to_owned()
    };
    Ok(Binding::Vcp(VcpHotkey {
        key,
        device_id,
        property,
        adjustment,
    }))
}

unsafe fn submit(hwnd: HWND, state: &Editor, remove: bool) {
    let locale = i18n::current();
    let Some(selected) = selected(hwnd, BINDINGS) else {
        return;
    };
    let mut bindings = state.bindings.borrow().clone();
    let (selected, message) = if remove {
        let Some(index) = selected
            .checked_sub(1)
            .filter(|index| *index < bindings.len())
        else {
            return;
        };
        bindings.remove(index);
        (
            selected.min(bindings.len()),
            tr(locale, "已删除热键。", "Hotkey deleted."),
        )
    } else {
        let binding = match read_binding(hwnd, state) {
            Ok(binding) => binding,
            Err(error) => {
                status(hwnd, &error);
                return;
            }
        };
        if let Some(current) = selected
            .checked_sub(1)
            .and_then(|index| bindings.get_mut(index))
        {
            *current = binding;
            (selected, tr(locale, "已保存热键。", "Hotkey saved."))
        } else {
            bindings.push(binding);
            (bindings.len(), tr(locale, "已添加热键。", "Hotkey added."))
        }
    };
    if *state.bindings.borrow() == bindings {
        status(hwnd, message);
        return;
    }
    let mut vcp = Vec::new();
    let mut preset = Vec::new();
    for binding in &bindings {
        match binding {
            Binding::Vcp(binding) => vcp.push(binding.clone()),
            Binding::Preset(binding) => preset.push(binding.clone()),
        }
    }
    state.pending.replace(Some(Pending {
        bindings,
        selected,
        message,
    }));
    update_enabled(hwnd, state);
    status(hwnd, tr(locale, "正在保存…", "Saving…"));
    if let Err(error) = app::submit_vcp_hotkeys(hwnd, vcp, preset) {
        saved(hwnd, Err(&error));
    }
}

pub(crate) unsafe fn saved(hwnd: HWND, result: Result<(), &str>) {
    let Some(state) = editor(hwnd) else {
        return;
    };
    let Some(pending) = state.pending.take() else {
        return;
    };
    let locale = i18n::current();
    match result {
        Ok(()) => {
            state.bindings.replace(pending.bindings);
            match load_bindings(hwnd, &state, pending.selected) {
                Ok(()) => status(hwnd, pending.message),
                Err(error) => {
                    let msg = match locale {
                        Locale::Zh => format!("设置已保存。{error}，请重开窗口。"),
                        Locale::En => format!("Settings saved. {error}; reopen the dialog."),
                    };
                    status(hwnd, &msg);
                }
            }
        }
        Err(error) => {
            update_enabled(hwnd, &state);
            let msg = match locale {
                Locale::Zh => format!("保存失败，内容已保留。{error}"),
                Locale::En => format!("Save failed; edits kept. {error}"),
            };
            status(hwnd, &msg);
        }
    }
    if state.modal.get()
        && !state.closing.get()
        && GetForegroundWindow() == hwnd
        && GetFocus().0.is_null()
    {
        let _ = SetFocus(control(hwnd, BINDINGS));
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
    if state.pending.borrow().is_some() || state.closing.replace(true) {
        return;
    }
    state.capturing.set(false);
    let activate = GetForegroundWindow() == hwnd;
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
        let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Editor;
        if !ptr.is_null() {
            let state = Rc::from_raw(ptr);
            state.closing.set(true);
            state.capturing.set(false);
            app::vcp_hotkey_editor_closed(hwnd);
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
                        LBL_SUBTITLE | IDENTITY | VALUE_HINT | CAP_HINT | STATUS => {
                            state.hint_font.get()
                        }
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
        WM_COMMAND => {
            if state.closing.get() || state.pending.borrow().is_some() {
                return LRESULT(0);
            }
            let id = (wparam.0 & 0xffff) as i32;
            let event = (wparam.0 >> 16) as u32;
            match (id, event) {
                (BINDINGS, CBN_SELCHANGE) => {
                    if let Some(index) = selected(hwnd, BINDINGS) {
                        load_selection(hwnd, &state, index);
                    }
                }
                (PROPERTY, CBN_SELCHANGE) => {
                    let _batch = WindowRedrawBatch::new(hwnd);
                    update_mode(hwnd, &state);
                }
                (ACTION, CBN_SELCHANGE) => update_value_labels(hwnd),
                (DISPLAY | PRESET_TARGET, CBN_SELCHANGE) => update_target(hwnd, &state),
                (CAPTURE, BN_CLICKED) => {
                    let active = !state.capturing.get();
                    set_capture(hwnd, &state, active);
                    if active && state.modal.get() {
                        let _ = SetFocus(control(hwnd, CAPTURE));
                    }
                }
                (NEW, BN_CLICKED) => {
                    select(hwnd, BINDINGS, 0);
                    load_selection(hwnd, &state, 0);
                    if state.modal.get() {
                        let _ = SetFocus(control(hwnd, PROPERTY));
                    }
                }
                (REMOVE, BN_CLICKED) => submit(hwnd, &state, true),
                (id, event) if id == IDOK.0 && (event == 0 || event == BN_CLICKED) => {
                    submit(hwnd, &state, false)
                }
                (id, event) if id == IDCANCEL.0 && (event == 0 || event == BN_CLICKED) => {
                    close(hwnd, &state)
                }
                _ => {}
            }
        }
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let footer_backdrop = editor_ui::footer_bg(state.palette);
                let style = match id {
                    x if x == IDOK.0 => Some((ButtonKind::Primary, false, footer_backdrop)),
                    x if x == IDCANCEL.0 => Some((ButtonKind::Secondary, false, footer_backdrop)),
                    NEW => Some((ButtonKind::Secondary, true, state.palette.surface)),
                    REMOVE => Some((ButtonKind::Danger, true, state.palette.surface)),
                    CAPTURE => Some((
                        if state.capturing.get() {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Secondary
                        },
                        true,
                        state.palette.surface,
                    )),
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
        WM_CLOSE => close(hwnd, &state),
        WM_DESTROY => state.closing.set(true),
        WM_ERASEBKGND => return LRESULT(1),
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
            let is_disabled_edit = id == VALUE && !IsWindowEnabled(child).as_bool();
            let muted = matches!(id, LBL_SUBTITLE | IDENTITY | VALUE_HINT | CAP_HINT | STATUS);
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
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_choices_restore_ids_and_do_not_redirect_unavailable_bindings() {
        let preset = |id: &str, enabled| BrightnessPreset {
            id: id.into(),
            name: "同名预设".into(),
            enabled,
            values: Default::default(),
            uniform_level: None,
            system_theme: Some(sog::config::SystemTheme::Dark),
        };
        let bindings = [
            PresetHotkey {
                key: Hotkey::default(),
                preset_id: "DELETED".into(),
            },
            PresetHotkey {
                key: Hotkey::default(),
                preset_id: "deleted".into(),
            },
        ];
        let choices = preset_choices(&[preset("offline", false), preset("on", true)], &bindings);
        assert_eq!(choices.len(), 3);
        assert_eq!(preset_selection(&choices, None), Some(1));
        assert_eq!(preset_selection(&choices, Some("ON")), Some(1));
        assert_ne!(choices[0].label, choices[1].label);
        assert_eq!(choices[0].unavailable, Some("已停用"));
        assert_eq!(preset_selection(&choices, Some("deleted")), Some(2));
        assert_eq!(choices[2].unavailable, Some("已删除"));
        assert_eq!(preset_selection(&choices, Some("unbound")), None);
    }
}
