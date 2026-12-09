//! Native editor for time based automation rules.
use crate::{
    app,
    editor_ui::{self, ButtonKind},
    theme::Palette,
    win::*,
};
use sog::{
    automation::{
        self, AutomationAction, AutomationRule, AutomationTiming, SolarTiming,
        MAX_AUTOMATION_ACTIONS,
    },
    config::{SystemTheme, Time},
    i18n::t,
    preset::BrightnessPreset,
    solar_time::SolarEvent,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
    sync::mpsc,
    thread,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{SetWindowTheme, EM_SETSEL, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

const LIST: i32 = 1;
const ID: i32 = 2;
const ENABLED: i32 = 3;
const PRIORITY: i32 = 4;
const START: i32 = 5;
const END: i32 = 6;
const WEEKDAYS: i32 = 7;
const ACTION: i32 = 8;
const VALUES: i32 = 9;
const NEW: i32 = 10;
const DELETE: i32 = 11;
const SAVE: i32 = 12;
const CLOSE: i32 = 13;
const STATUS: i32 = 14;
const TIMING: i32 = 15;
const PRESET: i32 = 16;
const SUN_EVENT: i32 = 17;
const SUN_OFFSET: i32 = 18;
const LATITUDE: i32 = 19;
const LONGITUDE: i32 = 22;
const CLONE: i32 = 23;
const MOVE_UP: i32 = 24;
const MOVE_DOWN: i32 = 25;
const ACTION_LIST: i32 = 26;
const ACTION_ADD: i32 = 27;
const ACTION_CLONE: i32 = 28;
const ACTION_UP: i32 = 29;
const ACTION_DOWN: i32 = 30;
const ACTION_DELETE: i32 = 31;
const TIMER_SAVE: usize = 1;
const COMBO_STYLE: u32 = WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0;
const STATIC_LITERAL: u32 = 0x0080; // SS_NOPREFIX
const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;
const ACTION_SYSTEM_LIGHT: usize = 6;
const ACTION_SYSTEM_DARK: usize = 7;
const ACTION_LABELS: [&str; 8] = [
    "模拟熄屏",
    "模拟亮屏",
    "设置亮度",
    "应用亮度预设",
    "物理熄屏",
    "物理亮屏",
    "切换 Windows 为浅色模式",
    "切换 Windows 为深色模式",
];
const SOLAR_EVENTS: [(SolarEvent, &str); 8] = [
    (SolarEvent::Sunrise, "日出"),
    (SolarEvent::Dawn, "晨曦"),
    (SolarEvent::SolarNoon, "太阳正午"),
    (SolarEvent::GoldenHour, "傍晚黄金时段"),
    (SolarEvent::SunsetStart, "日落开始"),
    (SolarEvent::Sunset, "日落"),
    (SolarEvent::Dusk, "暮光结束"),
    (SolarEvent::Night, "入夜"),
];

struct Editor {
    owner: HWND,
    focus: HWND,
    dir: PathBuf,
    colors: Palette,
    brush: HBRUSH,
    surface: HBRUSH,
    dpi: Cell<u32>,
    body: Cell<HFONT>,
    title: Cell<HFONT>,
    section: Cell<HFONT>,
    hint: Cell<HFONT>,
    rules: RefCell<Vec<AutomationRule>>,
    presets: Vec<(String, String)>,
    new_rule: RefCell<Option<AutomationRule>>,
    selected: Cell<isize>,
    steps: RefCell<Vec<AutomationAction>>,
    selected_step: Cell<isize>,
    pending: RefCell<Option<PendingSave>>,
    list: Cell<HWND>,
    id: Cell<HWND>,
    enabled: Cell<HWND>,
    priority: Cell<HWND>,
    start: Cell<HWND>,
    end: Cell<HWND>,
    weekdays: Cell<HWND>,
    action: Cell<HWND>,
    values: Cell<HWND>,
    status: Cell<HWND>,
    activate: bool,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

struct PendingSave {
    result: mpsc::Receiver<Result<Vec<AutomationRule>, String>>,
    selected: isize,
    from_draft: bool,
    message: &'static str,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.body.get());
            let _ = DeleteObject(self.title.get());
            let _ = DeleteObject(self.section.get());
            let _ = DeleteObject(self.hint.get());
        }
    }
}

unsafe fn state(h: HWND) -> Option<Rc<Editor>> {
    let pointer = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Editor;
    if pointer.is_null() {
        return None;
    }
    // Win32 can reenter the window procedure before a control call returns.
    Rc::increment_strong_count(pointer);
    Some(Rc::from_raw(pointer))
}

pub(crate) unsafe fn saving(h: HWND) -> bool {
    state(h).is_some_and(|editor| editor.pending.borrow().is_some())
}

fn scale_px(value: i32, dpi: u32) -> i32 {
    (i64::from(value) * i64::from(dpi) / 96) as i32
}

unsafe fn add(
    h: HWND,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: u32,
    rect: RECT,
) -> Result<HWND, String> {
    let p = state(h).ok_or("自动化规则窗口状态缺失")?;
    let child = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(caption).as_ptr()),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
        h,
        HMENU(id as usize as *mut _),
        instance(),
        None,
    )
    .map_err(|error| error.to_string())?;
    SendMessageW(
        child,
        WM_SETFONT,
        WPARAM(p.body.get().0 as usize),
        LPARAM(0),
    );
    if class == w!("BUTTON") || class == w!("COMBOBOX") || class == w!("LISTBOX") {
        let theme_name = if p.colors.dark {
            if class == w!("COMBOBOX") {
                w!("DarkMode_CFD")
            } else {
                w!("DarkMode_Explorer")
            }
        } else {
            w!("Explorer")
        };
        let _ = SetWindowTheme(child, theme_name, PCWSTR::null());
    }
    Ok(child)
}

pub unsafe fn show(
    owner: HWND,
    dir: PathBuf,
    rules: Vec<AutomationRule>,
    presets: &[BrightnessPreset],
    colors: Palette,
    activate: bool,
) -> Result<HWND, String> {
    let area = match crate::panel::test_workarea(!activate)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    register("SOGRustAutomationEditor", Some(proc), HBRUSH::default())?;
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(owner).max(96);
    let s = |value: i32| scale_px(value, dpi);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME;
    // 三卡片布局：左上规则列表、左下动作顺序、右侧规则详情，底部状态与操作栏。
    let (width, height) = fit_window_size(
        (s(820), s(716)),
        (s(736), s(686)),
        area,
        style,
        ex_style,
        dpi,
    )
    .ok_or("当前显示区域过小，无法打开自动化规则。")?;
    let data = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        dir,
        colors,
        brush: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        dpi: Cell::new(dpi),
        body: Cell::new(font(s(14), 400)),
        title: Cell::new(font(s(20), 600)),
        section: Cell::new(font(s(14), 600)),
        hint: Cell::new(font(s(13), 400)),
        rules: RefCell::new(rules),
        presets: presets
            .iter()
            .map(|preset| {
                let mut name = preset.name.clone();
                if let Some(system_theme) = preset.system_theme {
                    name.push_str(" · Windows ");
                    name.push_str(system_theme.label());
                }
                (preset.id.clone(), name)
            })
            .collect(),
        new_rule: RefCell::new(None),
        selected: Cell::new(-1),
        steps: RefCell::new(Vec::new()),
        selected_step: Cell::new(-1),
        pending: RefCell::new(None),
        list: Cell::new(HWND::default()),
        id: Cell::new(HWND::default()),
        enabled: Cell::new(HWND::default()),
        priority: Cell::new(HWND::default()),
        start: Cell::new(HWND::default()),
        end: Cell::new(HWND::default()),
        weekdays: Cell::new(HWND::default()),
        action: Cell::new(HWND::default()),
        values: Cell::new(HWND::default()),
        status: Cell::new(HWND::default()),
        activate,
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let h = CreateWindowExW(
        ex_style,
        w!("SOGRustAutomationEditor"),
        PCWSTR(wide(t("自动化规则", "Automation Rules")).as_ptr()),
        style,
        area.left + ((area.right - area.left - width) / 2).max(0),
        area.top + ((area.bottom - area.top - height) / 2).max(0),
        width,
        height,
        owner,
        None,
        instance(),
        Some(std::ptr::from_ref(&data).cast()),
    )
    .map_err(|error| error.to_string())?;
    let actual_dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(h).max(96);
    if actual_dpi != dpi {
        data.dpi.set(actual_dpi);
        let old_body = data.body.replace(font(scale_px(14, actual_dpi), 400));
        let old_title = data.title.replace(font(scale_px(20, actual_dpi), 600));
        let old_sec = data.section.replace(font(scale_px(14, actual_dpi), 600));
        let old_hint = data.hint.replace(font(scale_px(13, actual_dpi), 400));
        for handle in [old_body, old_title, old_sec, old_hint] {
            let _ = DeleteObject(handle);
        }
    }
    if let Err(error) = children(h) {
        let _ = DestroyWindow(h);
        return Err(error);
    }
    layout(h, &data);
    editor_ui::apply_chrome(h, colors);
    if !data.closing.get() {
        data.modal.set(true);
        let _ = EnableWindow(owner, false);
        refresh(h);
        let _ = ShowWindow(h, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
        if activate {
            let _ = SetForegroundWindow(h);
            if let Ok(button) = GetDlgItem(h, NEW) {
                let _ = SetFocus(button);
            }
        }
    }
    if data.closing.get() {
        Err("自动化规则窗口已关闭。".into())
    } else {
        Ok(h)
    }
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 3], [(RECT, &'static str); 1], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(20);
    let top = s(74);
    let divider_y = (client.bottom - s(86)).max(top + s(480));
    let bottom = divider_y - s(12);
    let left_w = s(336).min(((client.right - pad * 2) * 45 / 100).max(s(292)));
    let gap = s(14);
    let rules_h = s(242);
    let card_rules = rect(pad, top, left_w, rules_h);
    let card_actions_top = card_rules.bottom + s(12);
    let card_actions = rect(
        pad,
        card_actions_top,
        left_w,
        (bottom - card_actions_top).max(s(140)),
    );
    let right_x = card_rules.right + gap;
    let right_w = (client.right - pad - right_x).max(s(280));
    let card_detail = rect(right_x, top, right_w, (bottom - top).max(s(460)));
    let headers = [(
        rect(
            card_detail.left + s(16),
            top + s(12),
            right_w - s(32),
            s(20),
        ),
        t("规则详情", "Rule details"),
    )];
    ([card_rules, card_actions, card_detail], headers, divider_y)
}

unsafe fn layout(h: HWND, p: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(h, &mut client).is_err() {
        return;
    }
    let dpi = p.dpi.get();
    let s = |value: i32| scale_px(value, dpi);
    let mv = |id: i32, r: RECT| {
        let _ = MoveWindow(
            control(h, id),
            r.left,
            r.top,
            (r.right - r.left).max(1),
            (r.bottom - r.top).max(1),
            false,
        );
    };
    let pad = s(20);
    let ([card_rules, card_actions, card_detail], _, divider_y) = card_geometry(client, dpi);
    let inner = s(14);
    let btn_gap = s(6);
    let tool_h = s(32);

    mv(
        20,
        rect(pad, s(14), (client.right - pad * 2 - s(148)).max(1), s(28)),
    );
    mv(NEW, rect(client.right - pad - s(136), s(14), s(136), s(34)));
    mv(
        21,
        rect(pad, s(44), (client.right - pad * 2 - s(148)).max(1), s(22)),
    );

    // Card 1: Rules list + 4 equal-width toolbar buttons
    let r_x = card_rules.left + inner;
    let r_w = (card_rules.right - card_rules.left - inner * 2).max(1);
    mv(LIST + 100, rect(r_x, card_rules.top + s(12), r_w, s(20)));
    mv(
        LIST,
        rect(
            r_x,
            card_rules.top + s(38),
            r_w,
            (card_rules.bottom - card_rules.top - s(86)).max(s(80)),
        ),
    );
    let rule_tool_y = card_rules.bottom - s(42);
    let rule_btns = [CLONE, MOVE_UP, MOVE_DOWN, DELETE];
    let rule_usable = (r_w - btn_gap * 3).max(4);
    for (idx, id) in rule_btns.into_iter().enumerate() {
        let i = idx as i32;
        let x0 = r_x + btn_gap * i + rule_usable * i / 4;
        let w = rule_usable * (i + 1) / 4 - rule_usable * i / 4;
        mv(id, rect(x0, rule_tool_y, w.max(1), tool_h));
    }

    // Card 2: Action sequence list + 5 balanced toolbar buttons
    let a_x = card_actions.left + inner;
    let a_w = (card_actions.right - card_actions.left - inner * 2).max(1);
    mv(
        ACTION_LIST + 100,
        rect(a_x, card_actions.top + s(12), a_w, s(20)),
    );
    mv(
        ACTION_LIST,
        rect(
            a_x,
            card_actions.top + s(38),
            a_w,
            (card_actions.bottom - card_actions.top - s(86)).max(s(64)),
        ),
    );
    let action_tool_y = card_actions.bottom - s(42);
    let add_w = s(78).min(a_w / 3);
    mv(ACTION_ADD, rect(a_x, action_tool_y, add_w, tool_h));
    let rest_x = a_x + add_w + btn_gap;
    let rest_w = (a_x + a_w - rest_x).max(4);
    let rest_usable = (rest_w - btn_gap * 3).max(4);
    for (idx, id) in [ACTION_UP, ACTION_DOWN, ACTION_CLONE, ACTION_DELETE]
        .into_iter()
        .enumerate()
    {
        let i = idx as i32;
        let x0 = rest_x + btn_gap * i + rest_usable * i / 4;
        let w = rest_usable * (i + 1) / 4 - rest_usable * i / 4;
        mv(id, rect(x0, action_tool_y, w.max(1), tool_h));
    }

    // Card 3: Rule details form (balanced 2-column grid, collapses unused solar row)
    let left = card_detail.left + s(16);
    let right = card_detail.right - s(16);
    let middle = (left + right) / 2;
    let first = (left, middle - s(6));
    let second = (middle + s(6), right);
    let full = (left, right);
    let row_y = |row: i32| card_detail.top + s(40 + row * 56);
    let label_h = s(20);
    let field_off = s(22);
    let field_h = s(28);
    let combo_h = s(180);
    let timing_idx = combo_index(h, TIMING);
    let action_idx = combo_index(h, ACTION);
    let solar_active = timing_idx == 2 && !contains_physical_step(p, action_idx);
    let weekdays_row = if solar_active { 5 } else { 4 };
    let action_row = weekdays_row + 1;
    let values_row = weekdays_row + 2;

    for (id, row, (x0, x1)) in [
        (ID, 0, full),
        (PRIORITY, 1, first),
        (START, 3, first),
        (END, 3, second),
        (SUN_OFFSET, 3, second),
        (LATITUDE, 4, first),
        (LONGITUDE, 4, second),
        (WEEKDAYS, weekdays_row, full),
        (VALUES, values_row, full),
    ] {
        let top = row_y(row);
        mv(id + 100, rect(x0, top, (x1 - x0).max(1), label_h));
        mv(id, rect(x0, top + field_off, (x1 - x0).max(1), field_h));
    }
    mv(
        ENABLED,
        rect(
            second.0,
            row_y(1) + field_off,
            (second.1 - second.0).max(1),
            field_h,
        ),
    );
    for (id, row, (x0, x1)) in [
        (TIMING, 2, full),
        (SUN_EVENT, 3, first),
        (ACTION, action_row, full),
    ] {
        let top = row_y(row);
        mv(id + 100, rect(x0, top, (x1 - x0).max(1), label_h));
        mv(id, rect(x0, top + field_off, (x1 - x0).max(1), combo_h));
    }
    mv(
        PRESET,
        rect(
            left,
            row_y(values_row) + field_off,
            (right - left).max(1),
            combo_h,
        ),
    );
    for list_id in [LIST, ACTION_LIST] {
        SendMessageW(
            control(h, list_id),
            LB_SETITEMHEIGHT,
            WPARAM(0),
            LPARAM(s(24) as isize),
        );
    }

    // Footer status & buttons
    let footer_btn_y = client.bottom - s(48);
    let btn_h = s(34);
    mv(
        STATUS,
        rect(
            pad,
            divider_y + s(8),
            (client.right - pad * 2).max(1),
            (footer_btn_y - divider_y - s(12)).max(s(18)),
        ),
    );
    let right_edge = client.right - pad;
    mv(SAVE, rect(right_edge - s(230), footer_btn_y, s(116), btn_h));
    mv(
        CLOSE,
        rect(right_edge - s(104), footer_btn_y, s(104), btn_h),
    );

    for edit_id in [
        ID, PRIORITY, START, END, SUN_OFFSET, LATITUDE, LONGITUDE, WEEKDAYS, VALUES,
    ] {
        editor_ui::style_edit(control(h, edit_id), p.colors, dpi, p.body.get(), true);
    }
    let _ = RedrawWindow(
        h,
        None,
        None,
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(h: HWND) -> Result<(), String> {
    let p = state(h).ok_or("自动化规则窗口状态缺失")?;
    let zero = rect(0, 0, 1, 1);
    let title = add(
        h,
        20,
        t("自动化规则", "Automation Rules"),
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    SendMessageW(
        title,
        WM_SETFONT,
        WPARAM(p.title.get().0 as usize),
        LPARAM(0),
    );
    let subtitle = add(
        h,
        21,
        t(
            "时段规则优先；亮度可在时点间渐变，Windows 模式在对应时点直接切换。",
            "Window rules take priority; brightness interpolates between times while Windows theme switches on trigger.",
        ),
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    SendMessageW(
        subtitle,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );
    let list_hdr = add(
        h,
        LIST + 100,
        t("自动化列表", "Rules"),
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    SendMessageW(
        list_hdr,
        WM_SETFONT,
        WPARAM(p.section.get().0 as usize),
        LPARAM(0),
    );
    add(
        h,
        NEW,
        t("创建自动化", "New rule"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;
    let list = add(
        h,
        LIST,
        "",
        w!("LISTBOX"),
        WS_TABSTOP.0 | WS_BORDER.0 | LBS_NOTIFY as u32 | WS_VSCROLL.0,
        zero,
    )?;
    p.list.set(list);
    let act_hdr = add(
        h,
        ACTION_LIST + 100,
        t("动作顺序", "Action sequence"),
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    SendMessageW(
        act_hdr,
        WM_SETFONT,
        WPARAM(p.section.get().0 as usize),
        LPARAM(0),
    );
    add(
        h,
        ACTION_LIST,
        "",
        w!("LISTBOX"),
        WS_TABSTOP.0 | WS_BORDER.0 | LBS_NOTIFY as u32 | WS_VSCROLL.0,
        zero,
    )?;
    for (id, caption) in [
        (ACTION_ADD, t("添加动作", "Add step")),
        (ACTION_UP, t("上移", "Up")),
        (ACTION_DOWN, t("下移", "Down")),
        (ACTION_CLONE, t("克隆", "Clone")),
        (ACTION_DELETE, t("删除", "Delete")),
    ] {
        add(
            h,
            id,
            caption,
            w!("BUTTON"),
            WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
            zero,
        )?;
    }
    let text_style = ES_AUTOHSCROLL as u32;
    let fields = [
        (ID, t("自动化名称", "Rule name"), text_style),
        (PRIORITY, t("优先级", "Priority"), text_style),
        (START, t("开始时间", "Start time"), text_style),
        (END, t("结束时间", "End time"), text_style),
        (
            SUN_OFFSET,
            t("偏移分钟（±1440）", "Offset minutes (±1440)"),
            text_style,
        ),
        (
            LATITUDE,
            t("纬度（北纬为正）", "Latitude (N positive)"),
            text_style,
        ),
        (
            LONGITUDE,
            t("经度（东经为正）", "Longitude (E positive)"),
            text_style,
        ),
        (
            WEEKDAYS,
            t(
                "执行星期（周一=1，留空为每天）",
                "Weekdays (Mon=1, blank for daily)",
            ),
            text_style,
        ),
        (
            VALUES,
            t(
                "亮度目标（设备 ID=百分比，用分号分隔）",
                "Brightness targets (deviceId=percent; ...)",
            ),
            text_style,
        ),
    ];
    for (id, caption, style) in fields {
        add(h, id + 100, caption, w!("STATIC"), STATIC_LITERAL, zero)?;
        let field = add(h, id, "", w!("EDIT"), WS_TABSTOP.0 | style, zero)?;
        match id {
            ID => p.id.set(field),
            PRIORITY => p.priority.set(field),
            START => p.start.set(field),
            END => p.end.set(field),
            WEEKDAYS => p.weekdays.set(field),
            VALUES => p.values.set(field),
            _ => {}
        }
    }
    let enabled = add(
        h,
        ENABLED,
        t("启用此规则", "Enable rule"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
        zero,
    )?;
    p.enabled.set(enabled);
    for (id, caption, labels) in [
        (
            TIMING,
            t("触发时间", "Trigger mode"),
            &[
                t("时段", "Time window"),
                t("固定时点", "Fixed time"),
                t("日照事件", "Solar event"),
            ][..],
        ),
        (
            SUN_EVENT,
            t("日照事件", "Solar event"),
            &SOLAR_EVENTS.map(|(_, label)| label)[..],
        ),
        (ACTION, t("动作类型", "Action type"), &ACTION_LABELS[..]),
    ] {
        add(h, id + 100, caption, w!("STATIC"), STATIC_LITERAL, zero)?;
        let combo = add(h, id, "", w!("COMBOBOX"), COMBO_STYLE, zero)?;
        for label in labels {
            let _ = SendMessageW(
                combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(label).as_ptr() as isize),
            );
        }
        if id == ACTION {
            p.action.set(combo);
        }
    }
    let preset = add(h, PRESET, "", w!("COMBOBOX"), COMBO_STYLE, zero)?;
    for (id, name) in &p.presets {
        let label = format!("{name}（{id}）");
        let _ = SendMessageW(
            preset,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&label).as_ptr() as isize),
        );
    }
    let status = add(h, STATUS, "", w!("STATIC"), STATIC_LITERAL, zero)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );
    p.status.set(status);
    for (id, caption) in [
        (CLONE, t("克隆", "Clone")),
        (MOVE_UP, t("上移", "Up")),
        (MOVE_DOWN, t("下移", "Down")),
        (DELETE, t("删除", "Delete")),
        (SAVE, t("保存自动化", "Save rule")),
        (CLOSE, t("关闭", "Close")),
    ] {
        add(
            h,
            id,
            caption,
            w!("BUTTON"),
            WS_TABSTOP.0
                | if id == SAVE {
                    BS_DEFPUSHBUTTON as u32
                } else {
                    BS_PUSHBUTTON as u32
                },
            zero,
        )?;
    }
    Ok(())
}

fn minute_label(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn parse_minute(value: &str) -> Result<u16, String> {
    Ok(Time::parse(value)?.minutes())
}

fn weekday_label(mask: u8) -> String {
    if mask == 0 {
        return "每天".into();
    }
    (1..=7)
        .filter(|day| mask & (1 << (day - 1)) != 0)
        .map(|day| day.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn parse_weekdays(value: &str) -> Result<u8, String> {
    let value = value.trim();
    if value.is_empty() || matches!(value, "每天" | "0") {
        return Ok(0);
    }
    if value == "127" {
        return Ok(0x7f);
    }
    let error = || "星期请填写 1–7，以逗号或空格分隔，例如 1,3,5；留空表示每天".to_string();
    let mut mask = 0u8;
    for day in value
        .split(|c: char| matches!(c, ',' | '，') || c.is_whitespace())
        .filter(|day| !day.is_empty())
    {
        let day = day
            .parse::<u8>()
            .ok()
            .filter(|day| (1..=7).contains(day))
            .ok_or_else(error)?;
        mask |= 1 << (day - 1);
    }
    if mask == 0 {
        return Err(error());
    }
    Ok(mask)
}

fn timing_label(rule: &AutomationRule) -> String {
    match rule.timing {
        AutomationTiming::Window if rule.start_minute == rule.end_minute => {
            minute_label(rule.start_minute)
        }
        AutomationTiming::Window => format!(
            "{}–{}",
            minute_label(rule.start_minute),
            minute_label(rule.end_minute)
        ),
        AutomationTiming::FixedTime => minute_label(rule.start_minute),
        AutomationTiming::Solar(solar) => {
            let label = SOLAR_EVENTS[solar_index(solar.event)].1;
            if solar.offset_minutes == 0 {
                label.into()
            } else {
                format!("{label} {:+} 分", solar.offset_minutes)
            }
        }
    }
}

fn solar_index(event: SolarEvent) -> usize {
    SOLAR_EVENTS
        .iter()
        .position(|(choice, _)| *choice == event)
        .unwrap_or_default()
}

unsafe fn control(h: HWND, id: i32) -> HWND {
    GetDlgItem(h, id).unwrap_or_default()
}

unsafe fn combo_index(h: HWND, id: i32) -> usize {
    SendMessageW(control(h, id), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize
}

unsafe fn set_combo_index(h: HWND, id: i32, index: usize) {
    let _ = SendMessageW(control(h, id), CB_SETCURSEL, WPARAM(index), LPARAM(0));
}

unsafe fn refresh(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let _redraw = WindowRedrawBatch::new(h);
    let index = p.selected.get();
    let (mut labels, selected) = {
        let rules = p.rules.borrow();
        let draft = p.new_rule.borrow();
        let labels: Vec<_> = rules
            .iter()
            .map(|rule| {
                format!(
                    "{} · {} · {}",
                    rule.id,
                    if rule.enabled { "启用" } else { "停用" },
                    timing_label(rule)
                )
            })
            .collect();
        let selected = if index == rules.len() as isize {
            draft.clone()
        } else {
            rules.get(index as usize).cloned()
        };
        (labels, selected)
    };
    if p.new_rule.borrow().is_some() {
        labels.push("新规则 · 草稿".into());
    }
    let list = p.list.get();
    let _ = SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for label in labels {
        let _ = SendMessageW(
            list,
            LB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&label).as_ptr() as isize),
        );
    }
    let mut active_solar = None;
    p.selected_step.set(-1);
    p.steps.borrow_mut().clear();
    if let Some(rule) = selected {
        let _ = SendMessageW(list, LB_SETCURSEL, WPARAM(index as usize), LPARAM(0));
        set_text(p.id.get(), &rule.id);
        set_text(p.priority.get(), &rule.priority.to_string());
        set_text(p.start.get(), &minute_label(rule.start_minute));
        set_text(p.end.get(), &minute_label(rule.end_minute));
        set_text(p.weekdays.get(), &weekday_label(rule.weekday_mask));
        if !rule.action.steps().is_empty() {
            p.selected_step.set(0);
            p.steps.replace(rule.action.steps().to_vec());
        }
        let timing_index = match rule.timing {
            AutomationTiming::Window => 0,
            AutomationTiming::FixedTime => 1,
            AutomationTiming::Solar(solar) => {
                active_solar = Some(solar);
                2
            }
        };
        set_combo_index(h, TIMING, timing_index);
        let _ = SendMessageW(
            p.enabled.get(),
            BM_SETCHECK,
            WPARAM(usize::from(rule.enabled)),
            LPARAM(0),
        );
    } else {
        for field in [
            p.id.get(),
            p.priority.get(),
            p.start.get(),
            p.end.get(),
            p.weekdays.get(),
            p.values.get(),
        ] {
            set_text(field, "");
        }
        let _ = SendMessageW(p.enabled.get(), BM_SETCHECK, WPARAM(0), LPARAM(0));
        set_combo_index(h, TIMING, 0);
    }
    set_combo_index(
        h,
        SUN_EVENT,
        solar_index(active_solar.map_or(SolarEvent::Sunrise, |solar| solar.event)),
    );
    set_text(
        control(h, LATITUDE),
        &active_solar.map_or_else(String::new, |solar| solar.latitude.to_string()),
    );
    set_text(
        control(h, LONGITUDE),
        &active_solar.map_or_else(String::new, |solar| solar.longitude.to_string()),
    );
    set_text(
        control(h, SUN_OFFSET),
        &active_solar
            .map_or(0, |solar| solar.offset_minutes)
            .to_string(),
    );
    refresh_steps(h, &p);
}

fn action_kind(action: &AutomationAction) -> usize {
    match action {
        AutomationAction::SimulatedDark => 0,
        AutomationAction::SimulatedLight => 1,
        AutomationAction::SetBrightness(_) => 2,
        AutomationAction::ApplyPreset(_) => 3,
        AutomationAction::PhysicalOff => 4,
        AutomationAction::PhysicalOn => 5,
        AutomationAction::SetSystemTheme(SystemTheme::Light) => ACTION_SYSTEM_LIGHT,
        AutomationAction::SetSystemTheme(SystemTheme::Dark) => ACTION_SYSTEM_DARK,
        AutomationAction::Sequence(_) => unreachable!("validated action lists are flat"),
    }
}

unsafe fn refresh_steps(h: HWND, p: &Editor) {
    let _redraw = WindowRedrawBatch::new(h);
    let selected = p.selected_step.get();
    let (labels, action) = {
        let steps = p.steps.borrow();
        let labels: Vec<_> = steps
            .iter()
            .map(|action| match action {
                AutomationAction::ApplyPreset(id) => {
                    let name = p
                        .presets
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(id))
                        .map_or(id, |(_, name)| name);
                    format!("{} · {name}", ACTION_LABELS[action_kind(action)])
                }
                _ => ACTION_LABELS[action_kind(action)].into(),
            })
            .collect();
        (labels, steps.get(selected as usize).cloned())
    };
    let list = control(h, ACTION_LIST);
    SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for label in &labels {
        SendMessageW(
            list,
            LB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(label).as_ptr() as isize),
        );
    }
    SendMessageW(list, LB_SETCURSEL, WPARAM(selected as usize), LPARAM(0));
    set_combo_index(h, ACTION, action.as_ref().map_or(usize::MAX, action_kind));
    let values = match &action {
        Some(AutomationAction::SetBrightness(values)) => values
            .iter()
            .map(|(id, value)| format!("{id}={value}"))
            .collect::<Vec<_>>()
            .join(";"),
        _ => String::new(),
    };
    set_text(p.values.get(), &values);
    let preset_index = match &action {
        Some(AutomationAction::ApplyPreset(id)) => p
            .presets
            .iter()
            .position(|(key, _)| key.eq_ignore_ascii_case(id)),
        _ => None,
    };
    set_combo_index(h, PRESET, preset_index.unwrap_or(usize::MAX));
    show_rule_fields(h, p);
}

fn contains_physical_step(p: &Editor, editing_kind: usize) -> bool {
    matches!(editing_kind, 4 | 5)
        || p.steps.borrow().iter().enumerate().any(|(index, step)| {
            index as isize != p.selected_step.get() && step.is_physical_power()
        })
}

unsafe fn show_rule_fields(h: HWND, p: &Editor) {
    let _redraw = WindowRedrawBatch::new(h);
    let action = combo_index(h, ACTION);
    let values_label = GetDlgItem(h, VALUES + 100).unwrap_or_default();
    let preset = GetDlgItem(h, PRESET).unwrap_or_default();
    let _ = ShowWindow(p.values.get(), if action == 2 { SW_SHOW } else { SW_HIDE });
    let _ = ShowWindow(preset, if action == 3 { SW_SHOW } else { SW_HIDE });
    set_text(
        values_label,
        if action == 3 {
            t("亮度预设", "Brightness preset")
        } else {
            t(
                "亮度目标（设备 ID=百分比，用分号分隔）",
                "Brightness targets (deviceId=percent; ...)",
            )
        },
    );
    let _ = ShowWindow(
        values_label,
        if matches!(action, 2 | 3) {
            SW_SHOW
        } else {
            SW_HIDE
        },
    );
    let timing = combo_index(h, TIMING);
    let physical = contains_physical_step(p, action);
    set_text(
        control(h, START + 100),
        if physical || timing == 1 {
            t("执行时间", "Trigger time")
        } else {
            t("开始时间", "Start time")
        },
    );
    for (id, visible) in [
        (TIMING, !physical),
        (START, physical || timing != 2),
        (END, !physical && timing == 0),
        (SUN_EVENT, !physical && timing == 2),
        (SUN_OFFSET, !physical && timing == 2),
        (LATITUDE, !physical && timing == 2),
        (LONGITUDE, !physical && timing == 2),
    ] {
        let show = if visible { SW_SHOW } else { SW_HIDE };
        let _ = ShowWindow(control(h, id), show);
        let _ = ShowWindow(control(h, id + 100), show);
    }
    let selected = p.selected_step.get();
    let count = p.steps.borrow().len();
    let can_add = p.selected.get() >= 0 && count < MAX_AUTOMATION_ACTIONS;
    for (id, enabled) in [
        (ACTION, selected >= 0),
        (ACTION_ADD, can_add),
        (ACTION_CLONE, can_add && selected >= 0),
        (ACTION_UP, selected > 0),
        (
            ACTION_DOWN,
            selected >= 0 && (selected as usize + 1) < count,
        ),
        (ACTION_DELETE, selected >= 0),
    ] {
        let _ = EnableWindow(control(h, id), enabled);
    }
    layout(h, p);
}

unsafe fn read_editor(h: HWND) -> Result<AutomationRule, String> {
    let Some(p) = state(h) else {
        return Err("自动化规则窗口状态缺失".into());
    };
    let id = text(p.id.get()).trim().to_string();
    if id.is_empty() {
        return Err("自动化名称不能为空".into());
    }
    let priority = text(p.priority.get())
        .trim()
        .parse::<i32>()
        .map_err(|_| "优先级必须是整数".to_string())?;
    let action_index = combo_index(h, ACTION);
    let (timing, start_minute, end_minute) = if contains_physical_step(&p, action_index) {
        let minute = parse_minute(&text(p.start.get()))?;
        (AutomationTiming::Window, minute, minute)
    } else {
        read_timing(h, &p)?
    };
    let weekday_mask = parse_weekdays(&text(p.weekdays.get()))?;
    store_current_step(h, &p)?;
    let action = match p.steps.borrow().as_slice() {
        [] => return Err("请先添加至少一个动作".into()),
        [action] => action.clone(),
        steps => AutomationAction::Sequence(steps.to_vec()),
    };
    let enabled = SendMessageW(p.enabled.get(), BM_GETCHECK, WPARAM(0), LPARAM(0)).0 != 0;
    Ok(AutomationRule {
        id,
        enabled,
        priority,
        timing,
        start_minute,
        end_minute,
        weekday_mask,
        action,
    })
}

unsafe fn read_timing(h: HWND, p: &Editor) -> Result<(AutomationTiming, u16, u16), String> {
    match combo_index(h, TIMING) {
        0 => Ok((
            AutomationTiming::Window,
            parse_minute(&text(p.start.get()))?,
            parse_minute(&text(p.end.get()))?,
        )),
        1 => {
            let minute = parse_minute(&text(p.start.get()))?;
            Ok((AutomationTiming::FixedTime, minute, minute))
        }
        2 => {
            let &(event, _) = SOLAR_EVENTS
                .get(combo_index(h, SUN_EVENT))
                .ok_or("请选择日照事件")?;
            let latitude = text(control(h, LATITUDE))
                .trim()
                .parse()
                .map_err(|_| "纬度须填写十进制度数")?;
            let longitude = text(control(h, LONGITUDE))
                .trim()
                .parse()
                .map_err(|_| "经度须填写十进制度数")?;
            let offset_minutes = text(control(h, SUN_OFFSET))
                .trim()
                .parse()
                .map_err(|_| "日照偏移须填写整数分钟")?;
            let solar = SolarTiming {
                event,
                latitude,
                longitude,
                offset_minutes,
            };
            solar.validate()?;
            Ok((AutomationTiming::Solar(solar), 0, 0))
        }
        _ => Err("请选择触发时间类型".into()),
    }
}

unsafe fn read_action(h: HWND, p: &Editor, index: usize) -> Result<AutomationAction, String> {
    match index {
        0 => Ok(AutomationAction::SimulatedDark),
        1 => Ok(AutomationAction::SimulatedLight),
        2 => {
            let mut values = BTreeMap::new();
            for item in text(p.values.get())
                .split(';')
                .map(str::trim)
                .filter(|item| !item.is_empty())
            {
                let Some((device_id, value)) = item.split_once('=') else {
                    return Err("亮度目标格式应为 设备ID=百分比".into());
                };
                let value = value
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "亮度目标百分比无效".to_string())?;
                if device_id.trim().is_empty() || value > 100 {
                    return Err("亮度目标百分比必须在 0 到 100 之间".into());
                }
                if values.insert(device_id.trim().to_string(), value).is_some() {
                    return Err("同一显示器只能设置一个亮度目标".into());
                }
            }
            if values.is_empty() {
                return Err("设置亮度动作至少需要一个设备目标".into());
            }
            Ok(AutomationAction::SetBrightness(values))
        }
        3 => {
            let preset = GetDlgItem(h, PRESET).unwrap_or_default();
            let index = SendMessageW(preset, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            let id = p.presets.get(index as usize).ok_or("请选择亮度预设")?;
            Ok(AutomationAction::ApplyPreset(id.0.clone()))
        }
        4 => Ok(AutomationAction::PhysicalOff),
        5 => Ok(AutomationAction::PhysicalOn),
        ACTION_SYSTEM_LIGHT => Ok(AutomationAction::SetSystemTheme(SystemTheme::Light)),
        ACTION_SYSTEM_DARK => Ok(AutomationAction::SetSystemTheme(SystemTheme::Dark)),
        _ => Err("请选择动作类型".into()),
    }
}

unsafe fn store_current_step(h: HWND, p: &Editor) -> Result<(), String> {
    let index = p.selected_step.get();
    if index >= 0 {
        let action = read_action(h, p, combo_index(h, ACTION))?;
        p.steps.borrow_mut()[index as usize] = action;
    }
    Ok(())
}

unsafe fn select_step(h: HWND, p: &Editor) {
    let list = control(h, ACTION_LIST);
    let next = SendMessageW(list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    let current = p.selected_step.get();
    if next == current {
        return;
    }
    if let Err(error) = store_current_step(h, p) {
        SendMessageW(list, LB_SETCURSEL, WPARAM(current as usize), LPARAM(0));
        set_text(p.status.get(), &error);
        return;
    }
    p.selected_step.set(next);
    refresh_steps(h, p);
}

unsafe fn change_steps(h: HWND, p: &Editor, command: i32) {
    if p.selected.get() < 0 {
        return;
    }
    let index = p.selected_step.get();
    if command != ACTION_DELETE {
        if let Err(error) = store_current_step(h, p) {
            set_text(p.status.get(), &error);
            return;
        }
    }
    let next = {
        let mut steps = p.steps.borrow_mut();
        let count = steps.len();
        match command {
            ACTION_ADD if count < MAX_AUTOMATION_ACTIONS => {
                // A theme action is editable immediately and valid for every trigger type.
                steps.push(AutomationAction::SetSystemTheme(SystemTheme::Light));
                count as isize
            }
            ACTION_CLONE if index >= 0 && count < MAX_AUTOMATION_ACTIONS => {
                let copy = steps[index as usize].clone();
                steps.insert(index as usize + 1, copy);
                index + 1
            }
            ACTION_UP | ACTION_DOWN if index >= 0 => {
                let target = index + if command == ACTION_UP { -1 } else { 1 };
                if !(0..count as isize).contains(&target) {
                    return;
                }
                steps.swap(index as usize, target as usize);
                target
            }
            ACTION_DELETE if index >= 0 => {
                steps.remove(index as usize);
                selected_after_delete(index, steps.len())
            }
            _ => return,
        }
    };
    p.selected_step.set(next);
    refresh_steps(h, p);
    set_text(p.status.get(), "动作列表已修改，请保存自动化。");
}

unsafe fn save_current(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(p.status.get(), "请先选择或创建自动化。");
        return;
    }
    let draft = match read_editor(h) {
        Ok(draft) => draft,
        Err(error) => {
            set_text(p.status.get(), &error);
            return;
        }
    };
    let mut candidate = p.rules.borrow().clone();
    let from_draft = index as usize == candidate.len() && p.new_rule.borrow().is_some();
    if from_draft {
        candidate.push(draft);
    } else if let Some(rule) = candidate.get_mut(index as usize) {
        *rule = draft;
    } else {
        set_text(p.status.get(), "规则选择已失效，请重新选择。");
        return;
    }
    submit(h, &p, candidate, index, from_draft, "已保存自动化规则。");
}

unsafe fn create_rule(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let rules = p.rules.borrow();
    let index = rules.len() as isize;
    if p.new_rule.borrow().is_some() {
        drop(rules);
        if p.selected.replace(index) != index {
            refresh(h);
        }
        return;
    }
    let id = unique_rule_id(&rules);
    drop(rules);
    p.new_rule.replace(Some(AutomationRule {
        id: id.clone(),
        enabled: false,
        priority: 10,
        timing: AutomationTiming::Window,
        start_minute: 23 * 60,
        end_minute: 7 * 60,
        weekday_mask: 0,
        action: AutomationAction::Sequence(Vec::new()),
    }));
    p.selected.set(index);
    refresh(h);
    let _ = SetFocus(p.id.get());
    SendMessageW(p.id.get(), EM_SETSEL, WPARAM(0), LPARAM(-1));
    set_text(
        p.status.get(),
        &format!("已创建{id}草稿。请添加动作后保存。"),
    );
}

fn unique_rule_id(rules: &[AutomationRule]) -> String {
    let mut suffix = 1;
    loop {
        let candidate = format!("自动化{suffix}");
        if rules
            .iter()
            .all(|rule| !rule.id.eq_ignore_ascii_case(&candidate))
        {
            return candidate;
        }
        suffix += 1;
    }
}

fn unique_clone_id(rules: &[AutomationRule], source: &str) -> String {
    let base = format!("{source}-副本");
    if !rules.iter().any(|rule| rule.id.eq_ignore_ascii_case(&base)) {
        return base;
    }
    let mut suffix = 2;
    loop {
        let candidate = format!("{base}{suffix}");
        if !rules
            .iter()
            .any(|rule| rule.id.eq_ignore_ascii_case(&candidate))
        {
            return candidate;
        }
        suffix += 1;
    }
}

unsafe fn clone_rule(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    let candidate = {
        let rules = p.rules.borrow();
        let Some(source) = rules.get(index as usize) else {
            drop(rules);
            set_text(p.status.get(), "请先选择要克隆的自动化。");
            return;
        };
        let mut candidate = rules.clone();
        let mut cloned = source.clone();
        cloned.id = unique_clone_id(&candidate, &source.id);
        let insert_at = index as usize + 1;
        candidate.insert(insert_at, cloned);
        (candidate, insert_at as isize)
    };
    submit(
        h,
        &p,
        candidate.0,
        candidate.1,
        false,
        "已克隆自动化，并插入原自动化下方。",
    );
}

unsafe fn move_rule(h: HWND, direction: isize) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    let target = index + direction;
    let candidate = {
        let rules = p.rules.borrow();
        if index < 0 || target < 0 || target >= rules.len() as isize {
            drop(rules);
            set_text(
                p.status.get(),
                if direction < 0 {
                    "当前自动化已经在最上方。"
                } else {
                    "当前自动化已经在最下方。"
                },
            );
            return;
        }
        let mut candidate = rules.clone();
        candidate.swap(index as usize, target as usize);
        candidate
    };
    submit(
        h,
        &p,
        candidate,
        target,
        false,
        if direction < 0 {
            "自动化已上移。"
        } else {
            "自动化已下移。"
        },
    );
}

unsafe fn delete_rule(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(p.status.get(), "请先选择要删除的规则。");
        return;
    }
    let mut candidate = p.rules.borrow().clone();
    if index as usize == candidate.len() && p.new_rule.borrow().is_some() {
        p.new_rule.take();
        p.selected.set((index - 1).max(-1));
        refresh(h);
        set_text(p.status.get(), "已丢弃新规则草稿。");
    } else if (index as usize) < candidate.len() {
        candidate.remove(index as usize);
        let remaining = candidate.len();
        submit(
            h,
            &p,
            candidate,
            selected_after_delete(index, remaining),
            false,
            "已删除自动化规则。",
        );
    }
}

fn selected_after_delete(index: isize, remaining: usize) -> isize {
    if remaining == 0 {
        -1
    } else {
        index.min(remaining as isize - 1)
    }
}

unsafe fn set_editing(h: HWND, p: &Editor, enabled: bool) {
    for child in [
        p.list.get(),
        p.id.get(),
        p.enabled.get(),
        p.priority.get(),
        p.start.get(),
        p.end.get(),
        p.weekdays.get(),
        p.action.get(),
        p.values.get(),
    ] {
        let _ = EnableWindow(child, enabled);
    }
    for id in [
        NEW,
        CLONE,
        MOVE_UP,
        MOVE_DOWN,
        DELETE,
        SAVE,
        CLOSE,
        TIMING,
        PRESET,
        SUN_EVENT,
        SUN_OFFSET,
        LATITUDE,
        LONGITUDE,
        ACTION_LIST,
        ACTION_ADD,
        ACTION_CLONE,
        ACTION_UP,
        ACTION_DOWN,
        ACTION_DELETE,
    ] {
        if let Ok(button) = GetDlgItem(h, id) {
            let _ = EnableWindow(button, enabled);
        }
    }
    if enabled {
        show_rule_fields(h, p);
    }
}

unsafe fn submit(
    h: HWND,
    p: &Editor,
    candidate: Vec<AutomationRule>,
    selected: isize,
    from_draft: bool,
    message: &'static str,
) {
    if let Err(error) = automation::validate_rules(&candidate) {
        set_text(p.status.get(), &error);
        return;
    }
    if SetTimer(h, TIMER_SAVE, 40, None) == 0 {
        set_text(p.status.get(), "无法等待规则保存，请重试。");
        return;
    }
    let dir = p.dir.clone();
    let (send, result) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("automation-save".into())
        .spawn(move || {
            let saved = automation::save_rules(&dir, &candidate).map(|()| candidate);
            let _ = send.send(saved);
        });
    if let Err(error) = worker {
        let _ = KillTimer(h, TIMER_SAVE);
        set_text(p.status.get(), &format!("无法启动规则保存：{error}"));
        return;
    }
    p.pending.replace(Some(PendingSave {
        result,
        selected,
        from_draft,
        message,
    }));
    set_editing(h, p, false);
    set_text(p.status.get(), "正在保存自动化规则…");
}

unsafe fn receive_save(h: HWND, p: &Editor) {
    let result = {
        let pending = p.pending.borrow();
        let Some(pending) = pending.as_ref() else {
            return;
        };
        match pending.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("规则保存线程已停止".into()),
        }
    };
    let Some(pending) = p.pending.take() else {
        return;
    };
    let _ = KillTimer(h, TIMER_SAVE);
    set_editing(h, p, true);
    match result {
        Ok(rules) => {
            app::automation_rules_saved(h, rules.clone());
            p.rules.replace(rules);
            if pending.from_draft {
                p.new_rule.take();
            }
            p.selected.set(pending.selected);
            refresh(h);
            set_text(p.status.get(), pending.message);
        }
        Err(error) => set_text(p.status.get(), &format!("保存失败：{error}")),
    }
    app::finish_exit();
}

unsafe extern "system" fn proc(h: HWND, m: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if m == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        let p = &*create.lpCreateParams.cast::<Rc<Editor>>();
        SetWindowLongPtrW(h, GWLP_USERDATA, Rc::into_raw(p.clone()) as isize);
        return LRESULT(1);
    }
    if m == WM_NCDESTROY {
        let pointer = SetWindowLongPtrW(h, GWLP_USERDATA, 0) as *const Editor;
        if !pointer.is_null() {
            let p = Rc::from_raw(pointer);
            p.closing.set(true);
            let _ = KillTimer(h, TIMER_SAVE);
            app::automation_editor_closed(h);
            if p.modal.replace(false) {
                editor_ui::restore_owner(p.owner, p.focus, p.activate);
            }
        }
        return DefWindowProcW(h, m, wparam, lparam);
    }
    let Some(p) = state(h) else {
        return DefWindowProcW(h, m, wparam, lparam);
    };
    match m {
        WM_ERASEBKGND => LRESULT(1),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let style = match id {
                    SAVE => Some((ButtonKind::Primary, false)),
                    CLOSE | NEW => Some((ButtonKind::Secondary, false)),
                    CLONE | MOVE_UP | MOVE_DOWN | ACTION_ADD | ACTION_UP | ACTION_DOWN
                    | ACTION_CLONE => Some((ButtonKind::Secondary, true)),
                    DELETE | ACTION_DELETE => Some((ButtonKind::Danger, true)),
                    ENABLED => Some((ButtonKind::Checkbox, true)),
                    _ => None,
                };
                if let Some((kind, on_card)) = style {
                    return editor_ui::custom_draw_button(
                        draw,
                        p.colors,
                        p.dpi.get(),
                        p.body.get(),
                        kind,
                        on_card,
                    );
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(h, &mut client);
            let (cards, headers, divider_y) = card_geometry(client, p.dpi.get());
            editor_ui::paint_surface(
                h,
                p.colors,
                p.dpi.get(),
                &cards,
                &headers,
                p.section.get(),
                Some(divider_y),
            );
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let muted = matches!(id, 21 | STATUS);
            SetTextColor(
                dc,
                if muted {
                    p.colors.secondary
                } else {
                    p.colors.ink
                },
            );
            let on_bg = m == WM_CTLCOLORSTATIC && matches!(id, 20 | 21 | STATUS);
            let (color, brush) = if on_bg {
                (p.colors.bg, p.brush)
            } else {
                (p.colors.surface, p.surface)
            };
            SetBkColor(dc, color);
            LRESULT(brush.0 as isize)
        }
        DM_GETDEFID => LRESULT(((DC_HASDEFID << 16) | SAVE as usize) as isize),
        WM_DPICHANGED => {
            let dpi = (wparam.0 as u16 as u32).max(96);
            p.dpi.set(dpi);
            let old_body = p.body.replace(font(scale_px(14, dpi), 400));
            let old_title = p.title.replace(font(scale_px(20, dpi), 600));
            let old_sec = p.section.replace(font(scale_px(14, dpi), 600));
            let old_hint = p.hint.replace(font(scale_px(13, dpi), 400));
            let mut child = GetWindow(h, GW_CHILD).unwrap_or_default();
            while !child.0.is_null() {
                let font_handle = match GetDlgCtrlID(child) {
                    20 => p.title.get(),
                    21 | STATUS => p.hint.get(),
                    x if x == LIST + 100 || x == ACTION_LIST + 100 => p.section.get(),
                    _ => p.body.get(),
                };
                let _ = SendMessageW(child, WM_SETFONT, WPARAM(font_handle.0 as usize), LPARAM(0));
                child = GetWindow(child, GW_HWNDNEXT).unwrap_or_default();
            }
            for handle in [old_body, old_title, old_sec, old_hint] {
                let _ = DeleteObject(handle);
            }
            if lparam.0 != 0 {
                let bounds = &*(lparam.0 as *const RECT);
                let mut left = bounds.left;
                let mut top = bounds.top;
                let mut width = bounds.right - bounds.left;
                let mut height = bounds.bottom - bounds.top;
                if let Ok(work) = window_work_area(h) {
                    let max_w = (work.right - work.left).max(1);
                    let max_h = (work.bottom - work.top).max(1);
                    width = width.min(max_w);
                    height = height.min(max_h);
                    left = left.clamp(work.left, work.right - width);
                    top = top.clamp(work.top, work.bottom - height);
                }
                let _ = SetWindowPos(
                    h,
                    None,
                    left,
                    top,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            layout(h, &p);
            LRESULT(0)
        }
        WM_COMMAND => {
            if p.pending.borrow().is_some() {
                return LRESULT(0);
            }
            let id = (wparam.0 & 0xffff) as i32;
            let event = (wparam.0 >> 16) as u32;
            match id {
                LIST if event == LBN_SELCHANGE => {
                    let index = SendMessageW(p.list.get(), LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    p.selected.set(index);
                    refresh(h);
                }
                ACTION_LIST if event == LBN_SELCHANGE => select_step(h, &p),
                ACTION | TIMING if event == CBN_SELCHANGE => show_rule_fields(h, &p),
                ACTION_ADD | ACTION_CLONE | ACTION_UP | ACTION_DOWN | ACTION_DELETE
                    if event == BN_CLICKED =>
                {
                    change_steps(h, &p, id);
                }
                NEW if event == BN_CLICKED => create_rule(h),
                CLONE if event == BN_CLICKED => clone_rule(h),
                MOVE_UP if event == BN_CLICKED => move_rule(h, -1),
                MOVE_DOWN if event == BN_CLICKED => move_rule(h, 1),
                DELETE if event == BN_CLICKED => delete_rule(h),
                SAVE if event == 0 || event == BN_CLICKED => save_current(h),
                CLOSE if event == 0 || event == BN_CLICKED => {
                    let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                _ if id == IDCANCEL.0 && (event == 0 || event == BN_CLICKED) => {
                    let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_SAVE => {
            receive_save(h, &p);
            LRESULT(0)
        }
        WM_CLOSE => {
            if p.pending.borrow().is_some() || p.closing.replace(true) {
                return LRESULT(0);
            }
            let owner = p.owner;
            let focus = p.focus;
            let activate = p.activate;
            let restore = p.modal.replace(false);
            if restore && IsWindow(owner).as_bool() {
                let _ = EnableWindow(owner, true);
            }
            let _ = DestroyWindow(h);
            if restore {
                editor_ui::restore_owner(owner, focus, activate);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wparam, lparam),
    }
}
#[cfg(test)]
mod editor_logic_tests {
    use super::{
        parse_weekdays, selected_after_delete, unique_clone_id, unique_rule_id, weekday_label,
    };
    use sog::automation::{AutomationAction, AutomationRule, AutomationTiming};

    fn rule(id: &str) -> AutomationRule {
        AutomationRule {
            id: id.into(),
            enabled: true,
            priority: 0,
            timing: AutomationTiming::Window,
            start_minute: 0,
            end_minute: 1,
            weekday_mask: 0,
            action: AutomationAction::SimulatedDark,
        }
    }

    #[test]
    fn clone_id_is_unique() {
        let rules = vec![rule("自动化1"), rule("自动化1-副本"), rule("自动化1-副本2")];
        assert_eq!(unique_clone_id(&rules, "自动化1"), "自动化1-副本3");
    }

    #[test]
    fn new_rule_id_uses_the_first_available_automation_number() {
        let rules = vec![rule("自动化1"), rule("自动化3")];
        assert_eq!(unique_rule_id(&rules), "自动化2");
    }

    #[test]
    fn deleting_a_rule_keeps_the_nearest_valid_selection() {
        assert_eq!(selected_after_delete(0, 2), 0);
        assert_eq!(selected_after_delete(1, 2), 1);
        assert_eq!(selected_after_delete(2, 2), 1);
        assert_eq!(selected_after_delete(0, 0), -1);
    }

    #[test]
    fn weekday_display_round_trips_every_existing_mask() {
        for mask in 0..=0x7f {
            assert_eq!(parse_weekdays(&weekday_label(mask)), Ok(mask));
        }
        assert_eq!(weekday_label(0), "每天");
        assert_eq!(weekday_label(0x7f), "1,2,3,4,5,6,7");
    }

    #[test]
    fn weekday_input_accepts_day_numbers_and_every_day() {
        for value in ["1,3,5", "1，3，5", "1 3 5", " 1，3 5 1 "] {
            assert_eq!(parse_weekdays(value), Ok(0b001_0101));
        }
        for value in ["", "  ", "每天", "0"] {
            assert_eq!(parse_weekdays(value), Ok(0));
        }
        assert_eq!(parse_weekdays("7"), Ok(0b100_0000));
        assert_eq!(parse_weekdays("127"), Ok(0x7f));
    }

    #[test]
    fn weekday_input_rejects_invalid_days() {
        for value in [",，", "8", "31", "0,1", "-1", "1;3", "周一"] {
            assert!(parse_weekdays(value).is_err(), "{value}");
        }
    }
}
