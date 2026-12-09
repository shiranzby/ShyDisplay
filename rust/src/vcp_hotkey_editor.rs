use crate::{app, editor_ui, panel, theme::Palette, win::*};
use sog::{
    config::{valid_display_id, Config, Hotkey, VcpHotkey},
    native::DisplayInfo,
    preset::{BrightnessPreset, PresetHotkey},
    vcp::{VcpAdjustment, VcpProperty},
};
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    rc::Rc,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::{
                SetWindowTheme, DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_DISABLED, ODS_FOCUS,
                ODS_SELECTED,
            },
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
const BINDINGS_LABEL: i32 = 394;
const ACTION_LABEL: i32 = 395;
const TARGET_LABEL: i32 = 396;
const KEY_LABEL: i32 = 397;
const PROPERTIES: [VcpProperty; 3] = [
    VcpProperty::Contrast,
    VcpProperty::Volume,
    VcpProperty::SdrWhiteLevel,
];
const PRESET_ACTION: usize = PROPERTIES.len();
const COMBO: WINDOW_STYLE = WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0);
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_CONTROLPARENT.0);

fn strip_hdr_prefix(id: &str) -> &str {
    if id.len() >= 4 && id[..4].eq_ignore_ascii_case("hdr:") {
        &id[4..]
    } else {
        id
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
    font: Cell<HFONT>,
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
            let _ = DeleteObject(self.font.get());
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
        return Err("无法填充高级显示快捷键列表".into());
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
    area: RECT,
) -> Result<HWND, String> {
    let child = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(caption).as_ptr()),
        WS_CHILD | WS_VISIBLE | style,
        area.left,
        area.top,
        area.right - area.left,
        area.bottom - area.top,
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
    let scheme = if state.palette.dark {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };
    let _ = SetWindowTheme(child, scheme, PCWSTR::null());
    Ok(child)
}

fn devices(displays: &[DisplayInfo], cfg: &Config) -> Result<Vec<(String, String, bool)>, String> {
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
            return Err("显示器身份重复，请刷新后重试".into());
        }
        let name = preferred_name(&display.id).unwrap_or(&display.name);
        let label = display.source.rsplit_once("DISPLAY").map_or_else(
            || {
                if display.internal {
                    format!("内置 · {name}")
                } else {
                    name.to_owned()
                }
            },
            |(_, index)| {
                if display.internal {
                    format!("屏幕 {index} · 内置 · {name}")
                } else {
                    format!("屏幕 {index} · {name}")
                }
            },
        );
        devices.push((display.id.clone(), label, display.internal));
    }
    for binding in &cfg.vcp_hotkeys {
        let bare = strip_hdr_prefix(&binding.device_id);
        if !devices.iter().any(|(id, _, _)| {
            id.eq_ignore_ascii_case(&binding.device_id) || id.eq_ignore_ascii_case(bare)
        }) {
            let fallback = if binding.property == VcpProperty::SdrWhiteLevel {
                "显示器"
            } else {
                "外接显示器"
            };
            let name = preferred_name(bare).unwrap_or(fallback);
            devices.push((
                binding.device_id.clone(),
                format!("{name}（未连接）"),
                false,
            ));
        }
    }
    Ok(devices)
}

fn preset_choices(presets: &[BrightnessPreset], bindings: &[PresetHotkey]) -> Vec<PresetChoice> {
    let mut choices = presets
        .iter()
        .map(|preset| {
            let unavailable = if !preset.enabled {
                Some("已停用")
            } else if !preset.is_available() {
                Some("没有亮度或主题目标")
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
                label.push_str(&format!("（{reason}）"));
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
            choices.push(PresetChoice {
                id: binding.preset_id.clone(),
                label: format!("已删除预设 · {}", binding.preset_id),
                unavailable: Some("已删除"),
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
    let s = |value: i32| (i64::from(value) * i64::from(dpi) / 96) as i32;
    let (width, height) = fit_window_size(
        (s(584), s(386)),
        (s(442), s(356)),
        work,
        STYLE,
        EX_STYLE,
        dpi,
    )
    .ok_or("当前显示区域过小，无法打开高级显示快捷键")?;
    register("SOGRustVcpHotkeyEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        font: Cell::new(font(s(15), 400)),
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
        w!("高级显示快捷键"),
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
        let old = state
            .font
            .replace(font((15i64 * i64::from(actual_dpi) / 96) as i32, 400));
        let _ = DeleteObject(old);
    }
    if let Err(error) = children(hwnd, &state) {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    let dark = BOOL::from(palette.dark);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        std::ptr::from_ref(&dark).cast(),
        size_of::<BOOL>() as u32,
    );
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
        return Err("高级显示快捷键窗口已关闭".into());
    }
    Ok(hwnd)
}

unsafe fn layout(hwnd: HWND, state: &Editor) {
    let dpi = state.dpi.get().max(96);
    let s = |value: i32| (i64::from(value) * i64::from(dpi) / 96) as i32;
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let left = s(20);
    let right = client.right - left;
    let field = left + s(96);
    let width = (right - field).max(s(160));
    let half = (width - s(8)) / 2;
    let footer = client.bottom - s(54);
    let mv = |id: i32, r: RECT| {
        let h = control(hwnd, id);
        if !h.0.is_null() {
            let _ = MoveWindow(h, r.left, r.top, r.right - r.left, r.bottom - r.top, true);
        }
    };
    for (id, y) in [
        (BINDINGS_LABEL, 23),
        (ACTION_LABEL, 73),
        (TARGET_LABEL, 122),
        (VALUE_LABEL, 184),
        (KEY_LABEL, 231),
    ] {
        mv(id, rect(left, s(y), s(90), s(24)));
    }
    mv(
        BINDINGS,
        rect(field, s(18), (width - s(80)).max(s(80)), s(210)),
    );
    mv(REMOVE, rect(right - s(72), s(10), s(72), s(44)));
    mv(PROPERTY, rect(field, s(68), half, s(120)));
    mv(
        ACTION,
        rect(field + half + s(8), s(68), width - half - s(8), s(120)),
    );
    let target_area = rect(field, s(117), width, s(190));
    mv(DISPLAY, target_area);
    mv(PRESET_TARGET, target_area);
    mv(IDENTITY, rect(field, s(148), width, s(24)));
    mv(VALUE, rect(field, s(178), s(77), s(30)));
    mv(
        VALUE_HINT,
        rect(field + s(88), s(184), (width - s(88)).max(s(60)), s(24)),
    );
    mv(CAPTURE, rect(field, s(220), width, s(44)));
    mv(
        STATUS,
        rect(left, s(274), right - left, (footer - s(280)).max(s(24))),
    );
    mv(NEW, rect(left, footer, s(100), s(44)));
    mv(IDOK.0, rect(right - s(184), footer, s(88), s(44)));
    mv(IDCANCEL.0, rect(right - s(88), footer, s(88), s(44)));
}

unsafe fn children(hwnd: HWND, state: &Editor) -> Result<(), String> {
    let empty = rect(0, 0, 10, 10);
    let add =
        |id, class, caption, style, area| widget(hwnd, state, id, class, caption, style, area);
    for (id, name) in [
        (BINDINGS_LABEL, "热键列表"),
        (ACTION_LABEL, "动作"),
        (TARGET_LABEL, "目标"),
        (VALUE_LABEL, "原始值"),
        (KEY_LABEL, "快捷键"),
    ] {
        add(id, w!("STATIC"), name, STATIC_LITERAL, empty)?;
    }
    add(BINDINGS, w!("COMBOBOX"), "", COMBO, empty)?;
    add(REMOVE, w!("BUTTON"), "删除", WS_TABSTOP, empty)?;
    let properties = add(PROPERTY, w!("COMBOBOX"), "", COMBO, empty)?;
    for property in PROPERTIES {
        combo_item(properties, property.label())?;
    }
    combo_item(properties, "应用亮度预设")?;
    let actions = add(ACTION, w!("COMBOBOX"), "", COMBO, empty)?;
    for action in ["设为固定值", "增加", "减少"] {
        combo_item(actions, action)?;
    }
    let display = add(DISPLAY, w!("COMBOBOX"), "", COMBO, empty)?;
    for (_, label, _) in &state.devices {
        combo_item(display, label)?;
    }
    let preset = add(PRESET_TARGET, w!("COMBOBOX"), "", COMBO, empty)?;
    for choice in &state.presets {
        combo_item(preset, &choice.label)?;
    }
    add(
        IDENTITY,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE((ES_READONLY | ES_AUTOHSCROLL) as u32),
        empty,
    )?;
    let value = add(
        VALUE,
        w!("EDIT"),
        "",
        WS_TABSTOP | WS_BORDER | WINDOW_STYLE((ES_NUMBER | ES_AUTOHSCROLL) as u32),
        empty,
    )?;
    SendMessageW(value, EM_SETLIMITTEXT, WPARAM(5), LPARAM(0));
    add(
        VALUE_HINT,
        w!("STATIC"),
        "以显示器报告的范围为准",
        STATIC_LITERAL,
        empty,
    )?;
    let capture = add(
        CAPTURE,
        w!("BUTTON"),
        "",
        WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
        empty,
    )?;
    if !SetWindowSubclass(capture, Some(capture_focus), 1, hwnd.0 as usize).as_bool() {
        return Err("无法初始化快捷键录入".into());
    }
    add(STATUS, w!("STATIC"), "", STATIC_LITERAL, empty)?;
    add(NEW, w!("BUTTON"), "新建热键", WS_TABSTOP, empty)?;
    for (id, caption) in [(IDOK.0, "保存"), (IDCANCEL.0, "关闭")] {
        add(id, w!("BUTTON"), caption, WS_TABSTOP, empty)?;
    }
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
    let entries = {
        let bindings = state.bindings.borrow();
        bindings
            .iter()
            .map(|binding| match binding {
                Binding::Vcp(binding) => {
                    let (mode, value) = binding_value(binding.adjustment);
                    let action = ["设为", "增加", "减少"][mode];
                    let bare = strip_hdr_prefix(&binding.device_id);
                    let display = state
                        .devices
                        .iter()
                        .find(|(id, _, _)| {
                            id.eq_ignore_ascii_case(&binding.device_id)
                                || id.eq_ignore_ascii_case(bare)
                        })
                        .map_or("显示器", |(_, label, _)| label);
                    let unit = if binding.property == VcpProperty::SdrWhiteLevel {
                        " nit"
                    } else {
                        ""
                    };
                    format!(
                        "{} · {} {action} {value}{unit} · {display}",
                        binding.key.label(),
                        binding.property.label()
                    )
                }
                Binding::Preset(binding) => {
                    let label = preset_selection(&state.presets, Some(&binding.preset_id))
                        .map_or(binding.preset_id.as_str(), |index| {
                            state.presets[index].label.as_str()
                        });
                    format!("{} · 预设 · {label}", binding.key.label())
                }
            })
            .collect::<Vec<_>>()
    };
    let combo = control(hwnd, BINDINGS);
    SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
    combo_item(combo, "新热键")?;
    for entry in entries {
        combo_item(combo, &entry)?;
    }
    select(hwnd, BINDINGS, index);
    load_selection(hwnd, state, index);
    Ok(())
}

unsafe fn load_selection(hwnd: HWND, state: &Editor, index: usize) {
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
    let property = selected(hwnd, PROPERTY).and_then(|index| PROPERTIES.get(index).copied());
    if property == Some(VcpProperty::SdrWhiteLevel) {
        set_text(control(hwnd, VALUE_LABEL), "白级 (nit)");
        let hint = if selected(hwnd, ACTION) == Some(0) {
            "80–480 nit，步长 4"
        } else {
            "4–400 nit，步长 4"
        };
        set_text(control(hwnd, VALUE_HINT), hint);
    } else {
        set_text(control(hwnd, VALUE_LABEL), "原始值");
        set_text(control(hwnd, VALUE_HINT), "以显示器报告的范围为准");
    }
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
    if is_preset_mode(hwnd) {
        match selected_preset(hwnd, state) {
            Some(choice) if choice.unavailable.is_some() => {
                status(hwnd, "此预设不可用。请选择已启用的预设，或删除此热键。")
            }
            Some(_) => status(hwnd, ""),
            None => status(hwnd, "请先在亮度预设中创建并启用预设。"),
        }
    } else {
        let property = selected(hwnd, PROPERTY).and_then(|index| PROPERTIES.get(index).copied());
        let selected_device = selected(hwnd, DISPLAY).and_then(|index| state.devices.get(index));
        let id = selected_device.map_or("", |(id, _, _)| id.as_str());
        set_text(control(hwnd, IDENTITY), id);
        status(
            hwnd,
            if state.devices.is_empty() {
                "连接显示器后可使用高级显示热键。"
            } else if property != Some(VcpProperty::SdrWhiteLevel)
                && selected_device.is_some_and(|(_, _, internal)| *internal)
            {
                "对比度和音量热键仅支持外接显示器，请改选外接屏或切换为 SDR 白级。"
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
    for id in [DISPLAY, IDENTITY, ACTION, VALUE] {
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
    state.capturing.set(active);
    let caption = if active {
        "按下组合键 · Esc 取消".into()
    } else {
        state.key.get().map_or_else(
            || "录入组合键或 F1–F24".into(),
            |key| format!("{} · 更改", key.label()),
        )
    };
    let button = control(hwnd, CAPTURE);
    set_text(button, &caption);
    let _ = InvalidateRect(button, None, false);
}

unsafe fn record(hwnd: HWND, state: &Editor, key: Hotkey) {
    if key.is_mouse() || key.validate().is_err() {
        status(hwnd, "请输入键盘组合键或 F1–F24。");
        return;
    }
    state.key.set(Some(key));
    set_capture(hwnd, state, false);
    status(hwnd, "已录入快捷键。点击保存后生效。");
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
                status(dialog, "已取消本次录入。");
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
                status(hwnd, "已取消本次录入。");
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
    let key = state.key.get().ok_or("请先录入快捷键。")?;
    if is_preset_mode(hwnd) {
        let preset = selected_preset(hwnd, state)
            .filter(|choice| choice.unavailable.is_none())
            .ok_or("请选择已启用且包含亮度目标的预设。")?;
        return Ok(Binding::Preset(PresetHotkey {
            key,
            preset_id: preset.id.clone(),
        }));
    }
    let device = selected(hwnd, DISPLAY)
        .and_then(|index| state.devices.get(index))
        .ok_or("请选择目标显示器。")?;
    let property = selected(hwnd, PROPERTY)
        .and_then(|index| PROPERTIES.get(index))
        .copied()
        .ok_or("请选择显示属性。")?;
    if property != VcpProperty::SdrWhiteLevel && device.2 {
        return Err("对比度和音量热键仅支持外接显示器。".into());
    }
    let value = text(control(hwnd, VALUE))
        .trim()
        .parse::<i32>()
        .map_err(|_| "请输入有效值。")?;
    let adjustment = match selected(hwnd, ACTION) {
        Some(0) if property == VcpProperty::SdrWhiteLevel => {
            if !(80..=480).contains(&value) || value % 4 != 0 {
                return Err("SDR 白级固定值须为 80–480 nit，步长为 4。".into());
            }
            VcpAdjustment::SetRaw(value as u32)
        }
        Some(0) => VcpAdjustment::SetRaw(u32::try_from(value).map_err(|_| "原始值须为 0–65535。")?),
        Some(1) if property == VcpProperty::SdrWhiteLevel => {
            if !(4..=400).contains(&value) || value % 4 != 0 {
                return Err("SDR 白级偏移须为 4–400 nit，步长为 4。".into());
            }
            VcpAdjustment::OffsetRaw(value)
        }
        Some(2) if property == VcpProperty::SdrWhiteLevel => {
            if !(4..=400).contains(&value) || value % 4 != 0 {
                return Err("SDR 白级偏移须为 4–400 nit，步长为 4。".into());
            }
            VcpAdjustment::OffsetRaw(-value)
        }
        Some(1) => {
            if !(1..=65535).contains(&value) {
                return Err("偏移值须为 1–65535。".into());
            }
            VcpAdjustment::OffsetRaw(value)
        }
        Some(2) => {
            if !(1..=65535).contains(&value) {
                return Err("偏移值须为 1–65535。".into());
            }
            VcpAdjustment::OffsetRaw(-value)
        }
        _ => return Err("请选择调节方式。".into()),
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
        (selected.min(bindings.len()), "已删除热键。")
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
            (selected, "已保存热键。")
        } else {
            bindings.push(binding);
            (bindings.len(), "已添加热键。")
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
    status(hwnd, "正在保存…");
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
    match result {
        Ok(()) => {
            state.bindings.replace(pending.bindings);
            match load_bindings(hwnd, &state, pending.selected) {
                Ok(()) => status(hwnd, pending.message),
                Err(error) => status(hwnd, &format!("设置已保存。{error}，请重开窗口。")),
            }
        }
        Err(error) => {
            update_enabled(hwnd, &state);
            status(hwnd, &format!("保存失败，内容已保留。{error}"));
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

unsafe fn paint_capture(state: &Editor, item: &DRAWITEMSTRUCT) {
    let active = state.capturing.get();
    let colors = state.palette;
    let dc = item.hDC;
    let saved = SaveDC(dc);
    SetDCBrushColor(
        dc,
        if item.itemState.0 & ODS_SELECTED.0 != 0 {
            colors.pressed
        } else {
            colors.surface
        },
    );
    FillRect(dc, &item.rcItem, HBRUSH(GetStockObject(DC_BRUSH).0));
    let mut frame = item.rcItem;
    SetDCBrushColor(dc, if active { colors.accent } else { colors.border });
    FrameRect(dc, &frame, HBRUSH(GetStockObject(DC_BRUSH).0));
    if active {
        let _ = InflateRect(&mut frame, -1, -1);
        FrameRect(dc, &frame, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
    label(
        dc,
        item.rcItem,
        &text(item.hwndItem),
        state.font.get(),
        if item.itemState.0 & ODS_DISABLED.0 != 0 {
            colors.disabled
        } else {
            colors.ink
        },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    if !active && item.itemState.0 & ODS_FOCUS.0 != 0 {
        let _ = InflateRect(&mut frame, -3, -3);
        let _ = DrawFocusRect(dc, &frame);
    }
    let _ = RestoreDC(dc, saved);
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
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
            state.dpi.set(new_dpi);
            let new_font = font((15i64 * i64::from(new_dpi) / 96) as i32, 400);
            let old_font = state.font.replace(new_font);
            for id in [
                BINDINGS_LABEL,
                ACTION_LABEL,
                TARGET_LABEL,
                VALUE_LABEL,
                KEY_LABEL,
                BINDINGS,
                REMOVE,
                PROPERTY,
                ACTION,
                DISPLAY,
                PRESET_TARGET,
                IDENTITY,
                VALUE,
                VALUE_HINT,
                CAPTURE,
                STATUS,
                NEW,
                IDOK.0,
                IDCANCEL.0,
            ] {
                let h = control(hwnd, id);
                if !h.0.is_null() {
                    SendMessageW(h, WM_SETFONT, WPARAM(new_font.0 as usize), LPARAM(0));
                }
            }
            let _ = DeleteObject(old_font);
            if lparam.0 != 0 {
                let suggested = *(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            layout(hwnd, &state);
            let _ = RedrawWindow(hwnd, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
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
                (PROPERTY, CBN_SELCHANGE) => update_mode(hwnd, &state),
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
                (id, BN_CLICKED) if id == IDOK.0 => submit(hwnd, &state, false),
                (id, BN_CLICKED) if id == IDCANCEL.0 => close(hwnd, &state),
                _ => {}
            }
        }
        WM_DRAWITEM if wparam.0 == CAPTURE as usize => {
            paint_capture(&state, &*(lparam.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        WM_CLOSE => close(hwnd, &state),
        WM_DESTROY => state.closing.set(true),
        WM_ERASEBKGND => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            FillRect(HDC(wparam.0 as *mut _), &client, state.background);
            return LRESULT(1);
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            let id = GetDlgCtrlID(HWND(lparam.0 as *mut _));
            let (background, brush) = if msg == WM_CTLCOLORSTATIC && id != IDENTITY {
                (state.palette.bg, state.background)
            } else {
                (state.palette.surface, state.surface)
            };
            SetTextColor(dc, state.palette.ink);
            SetBkColor(dc, background);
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
