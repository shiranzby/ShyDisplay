//! Native editor for time-based automation rules.
use crate::{
    antialias::FluentIcon,
    app,
    editor_ui::{self, ButtonKind, ListRow, SectionHeader},
    theme::Palette,
    win::*,
};
use sog::{
    automation::{
        self, AutomationAction, AutomationRule, AutomationTiming, SolarTiming,
        MAX_AUTOMATION_ACTIONS,
    },
    config::{SystemTheme, Time},
    i18n::{self, t, tr, Locale},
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
            Controls::{
                DRAWITEMSTRUCT, EM_SETSEL, MEASUREITEMSTRUCT, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW,
            },
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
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
const WEEKDAYS_LBL: i32 = 107;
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
const LBL_TITLE: i32 = 20;
const LBL_SUBTITLE: i32 = 21;
const LONGITUDE: i32 = 22;
const CLONE: i32 = 23;
const MOVE_UP: i32 = 24;
const MOVE_DOWN: i32 = 25;
const ACTION_LIST: i32 = 26;
const ACTION_ADD: i32 = 27;
const ACTION_UP: i32 = 29;
const ACTION_DOWN: i32 = 30;
const ACTION_DELETE: i32 = 31;
const FILL_CURRENT: i32 = 32;
const WEEKDAY_BASE: i32 = 40; // 40..=46 for Mon..Sun pills

const TIMER_SAVE: usize = 1;
const COMBO_STYLE: u32 = WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0;
const LIST_STYLE: u32 = WS_TABSTOP.0
    | WS_VSCROLL.0
    | LBS_OWNERDRAWFIXED as u32
    | LBS_HASSTRINGS as u32
    | LBS_NOTIFY as u32
    | LBS_NOINTEGRALHEIGHT as u32;
const STATIC_LITERAL: u32 = 0x0080; // SS_NOPREFIX
const STATIC_STATUS: u32 = 0x4280; // SS_ENDELLIPSIS | SS_CENTERIMAGE | SS_NOPREFIX
const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;
const ACTION_SYSTEM_LIGHT: usize = 6;
const ACTION_SYSTEM_DARK: usize = 7;

const WINDOW_STYLE_FLAGS: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const WINDOW_EX_FLAGS: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

const SOLAR_EVENT_LIST: [SolarEvent; 8] = [
    SolarEvent::Sunrise,
    SolarEvent::Dawn,
    SolarEvent::SolarNoon,
    SolarEvent::GoldenHour,
    SolarEvent::SunsetStart,
    SolarEvent::Sunset,
    SolarEvent::Dusk,
    SolarEvent::Night,
];

fn action_label(index: usize, locale: Locale) -> &'static str {
    match index {
        0 => tr(locale, "模拟熄屏", "Simulated dim"),
        1 => tr(locale, "模拟亮屏", "Simulated wake"),
        2 => tr(locale, "设置亮度", "Set brightness"),
        3 => tr(locale, "应用亮度预设", "Apply preset"),
        4 => tr(locale, "物理熄屏", "Monitor off"),
        5 => tr(locale, "物理亮屏", "Monitor on"),
        ACTION_SYSTEM_LIGHT => tr(locale, "切换 Windows 浅色模式", "Windows Light mode"),
        ACTION_SYSTEM_DARK => tr(locale, "切换 Windows 深色模式", "Windows Dark mode"),
        _ => "",
    }
}

fn solar_label(event: SolarEvent, locale: Locale) -> &'static str {
    match event {
        SolarEvent::Sunrise => tr(locale, "日出", "Sunrise"),
        SolarEvent::Dawn => tr(locale, "晨曦", "Dawn"),
        SolarEvent::SolarNoon => tr(locale, "太阳正午", "Solar noon"),
        SolarEvent::GoldenHour => tr(locale, "傍晚黄金时段", "Golden hour"),
        SolarEvent::SunsetStart => tr(locale, "日落开始", "Sunset start"),
        SolarEvent::Sunset => tr(locale, "日落", "Sunset"),
        SolarEvent::Dusk => tr(locale, "暮光结束", "Dusk"),
        SolarEvent::Night => tr(locale, "入夜", "Night"),
    }
}

fn weekday_pill_caption(day_index: usize, locale: Locale) -> &'static str {
    match locale {
        Locale::Zh => ["一", "二", "三", "四", "五", "六", "日"][day_index],
        Locale::En => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][day_index],
    }
}

fn pills_from_weekday_mask(mask: u8) -> [bool; 7] {
    if mask == 0 {
        return [false; 7];
    }
    let mut pills = [false; 7];
    for (idx, slot) in pills.iter_mut().enumerate() {
        *slot = (mask & (1 << idx)) != 0;
    }
    pills
}

fn weekday_mask_from_pills(pills: [bool; 7]) -> u8 {
    let mut mask = 0u8;
    for (idx, checked) in pills.into_iter().enumerate() {
        if checked {
            mask |= 1 << idx;
        }
    }
    if mask == 0x7f {
        0
    } else {
        mask
    }
}

fn weekday_summary(mask: u8, locale: Locale) -> String {
    if mask == 0 || mask == 0x7f {
        return tr(locale, "每天", "Daily").to_string();
    }
    if mask == 0x1f {
        return tr(locale, "工作日", "Weekdays").to_string();
    }
    if mask == 0x60 {
        return tr(locale, "周末", "Weekends").to_string();
    }
    let names: Vec<&str> = (0..7)
        .filter(|idx| (mask & (1 << idx)) != 0)
        .map(|idx| weekday_pill_caption(idx, locale))
        .collect();
    match locale {
        Locale::Zh => format!("周{}", names.join("、")),
        Locale::En => names.join(", "),
    }
}

fn weekday_header_text(mask: u8, locale: Locale) -> String {
    let summary = weekday_summary(mask, locale);
    match locale {
        Locale::Zh => format!("执行星期 · {summary}"),
        Locale::En => format!("Weekdays · {summary}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimingView {
    Window,
    FixedTime,
    Solar,
    Physical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionDetailView {
    None,
    SetBrightness,
    ApplyPreset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DetailMode {
    timing: TimingView,
    action: ActionDetailView,
}

#[derive(Clone, Copy, Debug)]
struct RowSlot {
    label: RECT,
    field: RECT,
}

#[derive(Clone, Debug)]
struct DetailLayout {
    id: RowSlot,
    priority: RowSlot,
    enabled: RECT,
    timing: Option<RowSlot>,
    start: Option<RowSlot>,
    end: Option<RowSlot>,
    sun_event: Option<RowSlot>,
    sun_offset: Option<RowSlot>,
    latitude: Option<RowSlot>,
    longitude: Option<RowSlot>,
    weekdays_label: RECT,
    weekday_pills: [RECT; 7],
    action: RowSlot,
    values: Option<RowSlot>,
    fill_current: Option<RECT>,
    preset: Option<RECT>,
    #[cfg(test)]
    row_tops: Vec<i32>,
    #[cfg(test)]
    row_step: i32,
}

fn compute_detail_layout(card: RECT, dpi: u32, mode: DetailMode) -> DetailLayout {
    let s = |v: i32| scale_px(v, dpi);
    let left = card.left + s(16);
    let right = card.right - s(16);
    let full_w = (right - left).max(s(120));
    let col_gap = s(12);
    let half_w = ((full_w - col_gap) / 2).max(s(50));
    let col2_x = left + half_w + col_gap;
    let col2_w = (right - col2_x).max(s(50));

    let visible_rows = 4 // id, priority+enabled, weekdays, action
        + i32::from(mode.timing != TimingView::Physical)
        + match mode.timing {
            TimingView::Solar => 2,
            TimingView::Window | TimingView::FixedTime | TimingView::Physical => 1,
        }
        + i32::from(mode.action != ActionDetailView::None);

    let start_y = card.top + s(38);
    let avail = (card.bottom - s(8) - start_y).max(s(200));
    let row_step = (avail / visible_rows).clamp(s(40), s(56));
    let label_gap = if row_step <= s(44) { s(1) } else { s(3) };
    let inter_gap = if row_step <= s(44) { s(2) } else { s(4) };
    let label_h = s(17).min(row_step - s(25)).max(s(14));
    let field_off = label_h + label_gap;
    let field_h = (row_step - field_off - inter_gap).clamp(s(20), s(28));
    let combo_h = s(180);

    let mut y = start_y;
    #[cfg(test)]
    let mut row_tops = Vec::new();
    let mut next_row = || -> i32 {
        let top = y;
        #[cfg(test)]
        row_tops.push(top);
        y += row_step;
        top
    };
    let slot = |x: i32, w: i32, top: i32, h: i32| RowSlot {
        label: rect(x, top, w, label_h),
        field: rect(x, top + field_off, w, h),
    };

    // Row 1: Rule name
    let y_id = next_row();
    let id = slot(left, full_w, y_id, field_h);

    // Row 2: Priority + Enable checkbox
    let y_prio = next_row();
    let priority = slot(left, half_w, y_prio, field_h);
    let enabled = rect(col2_x, y_prio + field_off, col2_w, field_h);

    // Row 3 (optional): Timing mode
    let timing = if mode.timing != TimingView::Physical {
        let top = next_row();
        Some(slot(left, full_w, top, combo_h))
    } else {
        None
    };

    // Timing-specific rows (zero gaps!)
    let (mut start, mut end, mut sun_event, mut sun_offset, mut latitude, mut longitude) =
        (None, None, None, None, None, None);
    match mode.timing {
        TimingView::Window => {
            let top = next_row();
            start = Some(slot(left, half_w, top, field_h));
            end = Some(slot(col2_x, col2_w, top, field_h));
        }
        TimingView::FixedTime | TimingView::Physical => {
            let top = next_row();
            start = Some(slot(left, full_w, top, field_h));
        }
        TimingView::Solar => {
            let top1 = next_row();
            sun_event = Some(slot(left, half_w, top1, combo_h));
            sun_offset = Some(slot(col2_x, col2_w, top1, field_h));
            let top2 = next_row();
            latitude = Some(slot(left, half_w, top2, field_h));
            longitude = Some(slot(col2_x, col2_w, top2, field_h));
        }
    }

    // Weekdays 7-pill row
    let y_week = next_row();
    let weekdays_label = rect(left, y_week, full_w, label_h);
    let pill_gap = s(4);
    let pill_usable = (full_w - pill_gap * 6).max(7);
    let mut weekday_pills = [RECT::default(); 7];
    for (idx, pill_rect) in weekday_pills.iter_mut().enumerate() {
        let i = idx as i32;
        let x0 = left + pill_gap * i + pill_usable * i / 7;
        let w = (pill_usable * (i + 1) / 7 - pill_usable * i / 7).max(1);
        *pill_rect = rect(x0, y_week + field_off, w, field_h);
    }

    // Action combo row
    let y_action = next_row();
    let action = slot(left, full_w, y_action, combo_h);

    // Action parameter row (only if SetBrightness or ApplyPreset)
    let (values, fill_current, preset) = match mode.action {
        ActionDetailView::None => (None, None, None),
        ActionDetailView::SetBrightness => {
            let top = next_row();
            let fill_w = s(108).min((full_w * 34 / 100).max(s(84)));
            let gap = s(8);
            let edit_w = (full_w - fill_w - gap).max(s(80));
            (
                Some(RowSlot {
                    label: rect(left, top, full_w, label_h),
                    field: rect(left, top + field_off, edit_w, field_h),
                }),
                Some(rect(left + edit_w + gap, top + field_off, fill_w, field_h)),
                None,
            )
        }
        ActionDetailView::ApplyPreset => {
            let top = next_row();
            (
                Some(RowSlot {
                    label: rect(left, top, full_w, label_h),
                    field: rect(left, top + field_off, full_w, field_h),
                }),
                None,
                Some(rect(left, top + field_off, full_w, combo_h)),
            )
        }
    };

    DetailLayout {
        id,
        priority,
        enabled,
        timing,
        start,
        end,
        sun_event,
        sun_offset,
        latitude,
        longitude,
        weekdays_label,
        weekday_pills,
        action,
        values,
        fill_current,
        preset,
        #[cfg(test)]
        row_tops,
        #[cfg(test)]
        row_step,
    }
}

struct Editor {
    owner: HWND,
    focus: HWND,
    dir: PathBuf,
    colors: Palette,
    brush: HBRUSH,
    surface: HBRUSH,
    control_brush: HBRUSH,
    footer_brush: HBRUSH,
    dpi: Cell<u32>,
    body: Cell<HFONT>,
    title: Cell<HFONT>,
    section: Cell<HFONT>,
    hint: Cell<HFONT>,
    rules: RefCell<Vec<AutomationRule>>,
    presets: Vec<(String, String)>,
    devices: Vec<(String, String, Option<u32>)>,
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
            let _ = DeleteObject(self.control_brush);
            let _ = DeleteObject(self.footer_brush);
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
    editor_ui::scale(value, dpi)
}

unsafe fn add(
    h: HWND,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: u32,
    rect: RECT,
) -> Result<HWND, String> {
    let p =
        state(h).ok_or_else(|| t("自动化规则窗口状态缺失", "Automation window state missing."))?;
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
    Ok(child)
}

pub unsafe fn show(
    owner: HWND,
    dir: PathBuf,
    rules: Vec<AutomationRule>,
    presets: &[BrightnessPreset],
    devices: Vec<(String, String, Option<u32>)>,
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
    let (width, height) = fit_window_size(
        (s(840), s(620)),
        (s(660), s(520)),
        area,
        WINDOW_STYLE_FLAGS,
        WINDOW_EX_FLAGS,
        dpi,
    )
    .ok_or_else(|| {
        t(
            "当前显示区域过小，无法打开自动化规则。",
            "Display work area is too small to open Automation Rules.",
        )
    })?;
    let initial_selected = if rules.is_empty() { -1 } else { 0 };
    let locale = i18n::current();
    let data = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        dir,
        colors,
        brush: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        control_brush: CreateSolidBrush(editor_ui::edit_bg(colors)),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(colors)),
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
                    let theme_name = match system_theme {
                        SystemTheme::Light => tr(locale, "浅色", "Light"),
                        SystemTheme::Dark => tr(locale, "深色", "Dark"),
                    };
                    name.push_str(" · Windows ");
                    name.push_str(theme_name);
                }
                (preset.id.clone(), name)
            })
            .collect(),
        devices,
        new_rule: RefCell::new(None),
        selected: Cell::new(initial_selected),
        steps: RefCell::new(Vec::new()),
        selected_step: Cell::new(-1),
        pending: RefCell::new(None),
        list: Cell::new(HWND::default()),
        id: Cell::new(HWND::default()),
        enabled: Cell::new(HWND::default()),
        priority: Cell::new(HWND::default()),
        start: Cell::new(HWND::default()),
        end: Cell::new(HWND::default()),
        action: Cell::new(HWND::default()),
        values: Cell::new(HWND::default()),
        status: Cell::new(HWND::default()),
        activate,
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let h = CreateWindowExW(
        WINDOW_EX_FLAGS,
        w!("SOGRustAutomationEditor"),
        PCWSTR(wide(t("自动化规则", "Automation Rules")).as_ptr()),
        WINDOW_STYLE_FLAGS,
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
            let focus_target = if initial_selected >= 0 { LIST } else { NEW };
            if let Ok(target) = GetDlgItem(h, focus_target) {
                let _ = SetFocus(target);
            }
        }
    }
    if data.closing.get() {
        Err(t(
            "自动化规则窗口已关闭。",
            "Automation Rules window was closed.",
        )
        .into())
    } else {
        Ok(h)
    }
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 3], [SectionHeader<'static>; 3], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(20);
    let top = s(72);
    let footer_y = (client.bottom - s(58)).max(top + s(320));
    let bottom = footer_y - s(14);
    let total_h = (bottom - top).max(s(300));
    let avail_w = (client.right - pad * 2).max(s(500));
    let left_w = s(304).min((avail_w * 40 / 100).max(s(248)));
    let gap = s(14);
    let left_gap = s(12);
    let rules_h = ((total_h - left_gap) * 55 / 100).max(s(154));
    let card_rules = rect(pad, top, left_w, rules_h);
    let card_actions_top = card_rules.bottom + left_gap;
    let card_actions = rect(
        pad,
        card_actions_top,
        left_w,
        (bottom - card_actions_top).max(s(134)),
    );
    let right_x = card_rules.right + gap;
    let right_w = (client.right - pad - right_x).max(s(260));
    let card_detail = rect(right_x, top, right_w, total_h);
    let headers = [
        SectionHeader {
            area: rect(
                card_rules.left + s(14),
                card_rules.top + s(11),
                left_w - s(28),
                s(22),
            ),
            title: t("自动化列表", "Rules"),
            icon: Some(FluentIcon::Automation),
        },
        SectionHeader {
            area: rect(
                card_actions.left + s(14),
                card_actions.top + s(11),
                left_w - s(28),
                s(22),
            ),
            title: t("动作顺序", "Action steps"),
            icon: Some(FluentIcon::Timer),
        },
        SectionHeader {
            area: rect(
                card_detail.left + s(16),
                card_detail.top + s(11),
                right_w - s(32),
                s(22),
            ),
            title: t("规则详情", "Rule details"),
            icon: Some(FluentIcon::Settings),
        },
    ];
    ([card_rules, card_actions, card_detail], headers, footer_y)
}

unsafe fn current_detail_mode(h: HWND, p: &Editor) -> DetailMode {
    let action_idx = combo_index(h, ACTION);
    let timing_idx = combo_index(h, TIMING);
    let physical = contains_physical_step(p, action_idx);
    let timing = if physical {
        TimingView::Physical
    } else {
        match timing_idx {
            1 => TimingView::FixedTime,
            2 => TimingView::Solar,
            _ => TimingView::Window,
        }
    };
    let action = match action_idx {
        2 => ActionDetailView::SetBrightness,
        3 => ActionDetailView::ApplyPreset,
        _ => ActionDetailView::None,
    };
    DetailMode { timing, action }
}

unsafe fn layout(h: HWND, p: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(h, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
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
    let ([card_rules, card_actions, card_detail], _, footer_y) = card_geometry(client, dpi);
    let inner = s(12);
    let btn_gap = s(6);
    let tool_h = s(32);

    // Header band
    let new_w = s(116);
    mv(
        LBL_TITLE,
        rect(
            pad,
            s(12),
            (client.right - pad * 2 - new_w - s(12)).max(1),
            s(28),
        ),
    );
    mv(NEW, rect(client.right - pad - new_w, s(14), new_w, s(34)));
    mv(
        LBL_SUBTITLE,
        rect(
            pad,
            s(42),
            (client.right - pad * 2 - new_w - s(12)).max(1),
            s(20),
        ),
    );

    // Card 1: Rules list + 4 balanced toolbar buttons
    let r_x = card_rules.left + inner;
    let r_w = (card_rules.right - card_rules.left - inner * 2).max(1);
    let rule_tool_y = card_rules.bottom - s(12) - tool_h;
    let rule_list_top = card_rules.top + s(38);
    mv(
        LIST,
        rect(
            r_x,
            rule_list_top,
            r_w,
            (rule_tool_y - s(10) - rule_list_top).max(s(48)),
        ),
    );
    let rule_usable = (r_w - btn_gap * 3).max(4);
    for (idx, id) in [CLONE, MOVE_UP, MOVE_DOWN, DELETE].into_iter().enumerate() {
        let i = idx as i32;
        let x0 = r_x + btn_gap * i + rule_usable * i / 4;
        let w = rule_usable * (i + 1) / 4 - rule_usable * i / 4;
        mv(id, rect(x0, rule_tool_y, w.max(1), tool_h));
    }

    // Card 2: Action sequence list + 4 roomy equal-width toolbar buttons
    let a_x = card_actions.left + inner;
    let a_w = (card_actions.right - card_actions.left - inner * 2).max(1);
    let action_tool_y = card_actions.bottom - s(12) - tool_h;
    let action_list_top = card_actions.top + s(38);
    mv(
        ACTION_LIST,
        rect(
            a_x,
            action_list_top,
            a_w,
            (action_tool_y - s(10) - action_list_top).max(s(44)),
        ),
    );
    let act_usable = (a_w - btn_gap * 3).max(4);
    for (idx, id) in [ACTION_ADD, ACTION_UP, ACTION_DOWN, ACTION_DELETE]
        .into_iter()
        .enumerate()
    {
        let i = idx as i32;
        let x0 = a_x + btn_gap * i + act_usable * i / 4;
        let w = act_usable * (i + 1) / 4 - act_usable * i / 4;
        mv(id, rect(x0, action_tool_y, w.max(1), tool_h));
    }

    // Card 3: Rule details dynamic zero-gap layout
    let mode = current_detail_mode(h, p);
    let detail = compute_detail_layout(card_detail, dpi, mode);
    let place_slot = |id: i32, slot: RowSlot| {
        mv(id + 100, slot.label);
        mv(id, slot.field);
    };
    place_slot(ID, detail.id);
    place_slot(PRIORITY, detail.priority);
    mv(ENABLED, detail.enabled);
    if let Some(slot) = detail.timing {
        place_slot(TIMING, slot);
    }
    if let Some(slot) = detail.start {
        place_slot(START, slot);
    }
    if let Some(slot) = detail.end {
        place_slot(END, slot);
    }
    if let Some(slot) = detail.sun_event {
        place_slot(SUN_EVENT, slot);
    }
    if let Some(slot) = detail.sun_offset {
        place_slot(SUN_OFFSET, slot);
    }
    if let Some(slot) = detail.latitude {
        place_slot(LATITUDE, slot);
    }
    if let Some(slot) = detail.longitude {
        place_slot(LONGITUDE, slot);
    }
    mv(WEEKDAYS_LBL, detail.weekdays_label);
    for (idx, pill_rect) in detail.weekday_pills.into_iter().enumerate() {
        mv(WEEKDAY_BASE + idx as i32, pill_rect);
    }
    place_slot(ACTION, detail.action);
    if let Some(slot) = detail.values {
        mv(VALUES + 100, slot.label);
        if mode.action == ActionDetailView::SetBrightness {
            mv(VALUES, slot.field);
        }
    }
    if let Some(fill_rect) = detail.fill_current {
        mv(FILL_CURRENT, fill_rect);
    }
    if let Some(preset_rect) = detail.preset {
        mv(PRESET, preset_rect);
    }

    // Style lists, combos, and edits
    let rules_list = control(h, LIST);
    let action_list = control(h, ACTION_LIST);
    SendMessageW(
        rules_list,
        LB_SETITEMHEIGHT,
        WPARAM(0),
        LPARAM(s(44) as isize),
    );
    SendMessageW(
        action_list,
        LB_SETITEMHEIGHT,
        WPARAM(0),
        LPARAM(s(38) as isize),
    );
    editor_ui::style_listbox(rules_list, p.colors, dpi, true);
    editor_ui::set_listbox_empty_text(
        rules_list,
        t(
            "暂无自动化规则\n点击右上角“新建规则”开始",
            "No rules yet\nClick New rule to start",
        ),
        p.hint.get(),
    );
    editor_ui::style_listbox(action_list, p.colors, dpi, true);
    editor_ui::set_listbox_empty_text(
        action_list,
        t("点击下方“添加”加入动作", "Click Add to add a step"),
        p.hint.get(),
    );
    let field_h = detail.id.field.bottom - detail.id.field.top;
    for combo_id in [TIMING, SUN_EVENT, ACTION, PRESET] {
        let combo = control(h, combo_id);
        editor_ui::style_combo(combo, p.colors);
        editor_ui::set_combo_height(combo, field_h);
    }
    for edit_id in [
        ID, PRIORITY, START, END, SUN_OFFSET, LATITUDE, LONGITUDE, VALUES,
    ] {
        editor_ui::style_edit(control(h, edit_id), p.colors, dpi, p.body.get(), true);
    }

    // Tinted footer strip: left status, right Save + Close
    let btn_h = s(34);
    let save_w = s(108);
    let close_w = s(104);
    let footer_btn_y = footer_y + ((client.bottom - footer_y - btn_h) / 2).max(s(10));
    let right_edge = client.right - pad;
    let close_x = right_edge - close_w;
    let save_x = close_x - s(10) - save_w;
    let status_w = (save_x - s(14) - pad).max(1);
    mv(STATUS, rect(pad, footer_btn_y, status_w, btn_h));
    mv(SAVE, rect(save_x, footer_btn_y, save_w, btn_h));
    mv(CLOSE, rect(close_x, footer_btn_y, close_w, btn_h));

    let _ = RedrawWindow(
        h,
        None,
        None,
        RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(h: HWND) -> Result<(), String> {
    let p =
        state(h).ok_or_else(|| t("自动化规则窗口状态缺失", "Automation window state missing."))?;
    let locale = i18n::current();
    let zero = rect(0, 0, 1, 1);
    let title = add(
        h,
        LBL_TITLE,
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
        LBL_SUBTITLE,
        t(
            "时段规则优先；亮度可在时点间渐变，Windows 外观在触发时直接切换。",
            "Window rules take priority; brightness interpolates while Windows mode switches on trigger.",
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
    add(
        h,
        NEW,
        t("新建规则", "New rule"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;
    let list = add(h, LIST, "", w!("LISTBOX"), LIST_STYLE, zero)?;
    p.list.set(list);
    add(h, ACTION_LIST, "", w!("LISTBOX"), LIST_STYLE, zero)?;
    for (id, caption) in [
        (ACTION_ADD, t("添加", "Add")),
        (ACTION_UP, t("上移", "Up")),
        (ACTION_DOWN, t("下移", "Down")),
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
        (ID, t("规则名称", "Rule name"), text_style),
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
            VALUES,
            t(
                "亮度目标（设备 ID=百分比，分号分隔）",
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
            VALUES => p.values.set(field),
            _ => {}
        }
    }
    add(
        h,
        FILL_CURRENT,
        t("填入当前亮度", "Use current"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;
    add(
        h,
        WEEKDAYS_LBL,
        &weekday_header_text(0, locale),
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    for day in 0..7 {
        add(
            h,
            WEEKDAY_BASE + day as i32,
            weekday_pill_caption(day, locale),
            w!("BUTTON"),
            WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
            zero,
        )?;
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

    let timing_labels = [
        t("时段", "Time window"),
        t("固定时点", "Fixed time"),
        t("日照事件", "Solar event"),
    ];
    let solar_labels: Vec<&str> = SOLAR_EVENT_LIST
        .iter()
        .map(|event| solar_label(*event, locale))
        .collect();
    let action_labels: Vec<&str> = (0..8).map(|idx| action_label(idx, locale)).collect();
    for (id, caption, labels) in [
        (TIMING, t("触发时间", "Trigger mode"), &timing_labels[..]),
        (SUN_EVENT, t("日照事件", "Solar event"), &solar_labels[..]),
        (ACTION, t("当前步骤动作", "Step action"), &action_labels[..]),
    ] {
        add(h, id + 100, caption, w!("STATIC"), STATIC_LITERAL, zero)?;
        let combo = add(h, id, "", w!("COMBOBOX"), COMBO_STYLE, zero)?;
        for label_text in labels {
            let _ = SendMessageW(
                combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(label_text).as_ptr() as isize),
            );
        }
        if id == ACTION {
            p.action.set(combo);
        }
    }
    let preset = add(h, PRESET, "", w!("COMBOBOX"), COMBO_STYLE, zero)?;
    for (id, name) in &p.presets {
        let label_text = format!("{name} ({id})");
        let _ = SendMessageW(
            preset,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&label_text).as_ptr() as isize),
        );
    }
    let status = add(h, STATUS, "", w!("STATIC"), STATIC_STATUS, zero)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );
    p.status.set(status);
    for (id, caption) in [
        (CLONE, t("复制", "Copy")),
        (MOVE_UP, t("上移", "Up")),
        (MOVE_DOWN, t("下移", "Down")),
        (DELETE, t("删除", "Delete")),
        (SAVE, t("保存规则", "Save rule")),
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

#[cfg(test)]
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

#[cfg(test)]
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

fn timing_label(rule: &AutomationRule, locale: Locale) -> String {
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
            let label = solar_label(solar.event, locale);
            if solar.offset_minutes == 0 {
                label.into()
            } else {
                match locale {
                    Locale::Zh => format!("{label} {:+} 分", solar.offset_minutes),
                    Locale::En => format!("{label} {:+}m", solar.offset_minutes),
                }
            }
        }
    }
}

fn rule_row_subtitle(rule: &AutomationRule, locale: Locale) -> String {
    let steps = rule.action.steps().len();
    let step_str = match locale {
        Locale::Zh => format!("{steps} 步"),
        Locale::En if steps == 1 => "1 step".into(),
        Locale::En => format!("{steps} steps"),
    };
    format!(
        "{} · {} · {step_str}",
        timing_label(rule, locale),
        weekday_summary(rule.weekday_mask, locale)
    )
}

fn step_row_subtitle(action: &AutomationAction, p: &Editor, locale: Locale) -> String {
    match action {
        AutomationAction::ApplyPreset(id) => p
            .presets
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(id))
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| id.clone()),
        AutomationAction::SetBrightness(values) => {
            if values.is_empty() {
                tr(locale, "未配置目标", "No targets").into()
            } else {
                values
                    .iter()
                    .map(|(id, pct)| {
                        let name = p
                            .devices
                            .iter()
                            .find(|(online_id, _, _)| online_id.eq_ignore_ascii_case(id))
                            .map(|(_, friendly, _)| friendly.as_str())
                            .unwrap_or_else(|| id.rsplit('\\').next().unwrap_or(id));
                        format!("{name} {pct}%")
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
        }
        _ => String::new(),
    }
}

fn solar_index(event: SolarEvent) -> usize {
    SOLAR_EVENT_LIST
        .iter()
        .position(|choice| *choice == event)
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

unsafe fn set_weekday_pills(h: HWND, mask: u8) {
    let pills = pills_from_weekday_mask(mask);
    for (idx, checked) in pills.into_iter().enumerate() {
        let ctrl = control(h, WEEKDAY_BASE + idx as i32);
        SendMessageW(ctrl, BM_SETCHECK, WPARAM(usize::from(checked)), LPARAM(0));
        let _ = InvalidateRect(ctrl, None, false);
    }
    set_text(
        control(h, WEEKDAYS_LBL),
        &weekday_header_text(mask, i18n::current()),
    );
}

unsafe fn read_weekday_pills(h: HWND) -> u8 {
    let mut pills = [false; 7];
    for (idx, slot) in pills.iter_mut().enumerate() {
        *slot = SendMessageW(
            control(h, WEEKDAY_BASE + idx as i32),
            BM_GETCHECK,
            WPARAM(0),
            LPARAM(0),
        )
        .0 != 0;
    }
    weekday_mask_from_pills(pills)
}

unsafe fn refresh(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let _redraw = WindowRedrawBatch::new(h);
    let index = p.selected.get();
    let (mut titles, selected) = {
        let rules = p.rules.borrow();
        let draft = p.new_rule.borrow();
        let titles: Vec<String> = rules.iter().map(|rule| rule.id.clone()).collect();
        let selected = if index == rules.len() as isize {
            draft.clone()
        } else {
            rules.get(index as usize).cloned()
        };
        (titles, selected)
    };
    if let Some(draft) = p.new_rule.borrow().as_ref() {
        titles.push(draft.id.clone());
    }
    let list = p.list.get();
    let _ = SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for title in titles {
        let _ = SendMessageW(
            list,
            LB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&title).as_ptr() as isize),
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
        set_weekday_pills(h, rule.weekday_mask);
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
            p.values.get(),
        ] {
            set_text(field, "");
        }
        set_weekday_pills(h, 0);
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
    let locale = i18n::current();
    let (labels, action) = {
        let steps = p.steps.borrow();
        let labels: Vec<_> = steps
            .iter()
            .enumerate()
            .map(|(idx, step)| format!("{}. {}", idx + 1, action_label(action_kind(step), locale)))
            .collect();
        (labels, steps.get(selected as usize).cloned())
    };
    let list = control(h, ACTION_LIST);
    SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for label_text in &labels {
        SendMessageW(
            list,
            LB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(label_text).as_ptr() as isize),
        );
    }
    if selected >= 0 {
        SendMessageW(list, LB_SETCURSEL, WPARAM(selected as usize), LPARAM(0));
    }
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
    let has_rule = p.selected.get() >= 0;
    let action = combo_index(h, ACTION);
    let values_label = GetDlgItem(h, VALUES + 100).unwrap_or_default();
    let preset = GetDlgItem(h, PRESET).unwrap_or_default();
    let is_brightness = action == 2;
    let is_preset = action == 3;
    let _ = ShowWindow(
        p.values.get(),
        if is_brightness { SW_SHOW } else { SW_HIDE },
    );
    let _ = ShowWindow(
        control(h, FILL_CURRENT),
        if is_brightness { SW_SHOW } else { SW_HIDE },
    );
    let _ = ShowWindow(preset, if is_preset { SW_SHOW } else { SW_HIDE });
    set_text(
        values_label,
        if is_preset {
            t("亮度预设", "Brightness preset")
        } else {
            t(
                "亮度目标（设备 ID=百分比，分号分隔）",
                "Brightness targets (deviceId=percent; ...)",
            )
        },
    );
    let _ = ShowWindow(
        values_label,
        if is_brightness || is_preset {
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
    let selected_rule = p.selected.get();
    let rule_count = p.rules.borrow().len() as isize;
    let is_saved_rule = selected_rule >= 0 && selected_rule < rule_count;
    let selected_step = p.selected_step.get();
    let step_count = p.steps.borrow().len();
    let can_add = has_rule && step_count < MAX_AUTOMATION_ACTIONS;
    for (id, enabled) in [
        (ID, has_rule),
        (PRIORITY, has_rule),
        (ENABLED, has_rule),
        (TIMING, has_rule),
        (START, has_rule),
        (END, has_rule),
        (SUN_EVENT, has_rule),
        (SUN_OFFSET, has_rule),
        (LATITUDE, has_rule),
        (LONGITUDE, has_rule),
        (VALUES, has_rule && selected_step >= 0),
        (
            FILL_CURRENT,
            has_rule && selected_step >= 0 && !p.devices.is_empty(),
        ),
        (PRESET, has_rule && selected_step >= 0),
        (CLONE, is_saved_rule),
        (MOVE_UP, is_saved_rule && selected_rule > 0),
        (MOVE_DOWN, is_saved_rule && selected_rule + 1 < rule_count),
        (DELETE, has_rule),
        (SAVE, has_rule),
        (ACTION, selected_step >= 0),
        (ACTION_ADD, can_add),
        (ACTION_UP, selected_step > 0),
        (
            ACTION_DOWN,
            selected_step >= 0 && (selected_step as usize + 1) < step_count,
        ),
        (ACTION_DELETE, selected_step >= 0),
    ] {
        let _ = EnableWindow(control(h, id), enabled);
    }
    for day in 0..7 {
        let _ = EnableWindow(control(h, WEEKDAY_BASE + day), has_rule);
    }
    layout(h, p);
}

unsafe fn fill_current_brightness(h: HWND, p: &Editor) {
    if p.devices.is_empty() {
        set_text(
            p.status.get(),
            t("暂无已连接的显示器。", "No connected displays available."),
        );
        return;
    }
    let any_confirmed = p.devices.iter().any(|(_, _, pct)| pct.is_some());
    let joined = p
        .devices
        .iter()
        .map(|(id, _, pct)| format!("{id}={}", pct.unwrap_or(50)))
        .collect::<Vec<_>>()
        .join(";");
    set_text(p.values.get(), &joined);
    let _ = store_current_step(h, p);
    let _ = InvalidateRect(control(h, ACTION_LIST), None, false);
    set_text(
        p.status.get(),
        if any_confirmed {
            t(
                "已填入当前屏幕亮度，点击“保存规则”生效。",
                "Filled current display brightness. Click Save rule to apply.",
            )
        } else {
            t(
                "已填入在线屏幕默认模板（50%），可按需修改。",
                "Filled online displays at 50% (no confirmed readings yet).",
            )
        },
    );
}

unsafe fn read_editor(h: HWND) -> Result<AutomationRule, String> {
    let Some(p) = state(h) else {
        return Err(t("自动化规则窗口状态缺失", "Automation window state missing.").into());
    };
    let id = text(p.id.get()).trim().to_string();
    if id.is_empty() {
        return Err(t("规则名称不能为空。", "Rule name cannot be empty.").into());
    }
    let priority = text(p.priority.get())
        .trim()
        .parse::<i32>()
        .map_err(|_| t("优先级必须是整数。", "Priority must be an integer.").to_string())?;
    let action_index = combo_index(h, ACTION);
    let (timing, start_minute, end_minute) = if contains_physical_step(&p, action_index) {
        let minute = parse_minute(&text(p.start.get()))?;
        (AutomationTiming::Window, minute, minute)
    } else {
        read_timing(h, &p)?
    };
    let weekday_mask = read_weekday_pills(h);
    store_current_step(h, &p)?;
    let action = match p.steps.borrow().as_slice() {
        [] => return Err(t("请先添加至少一个动作。", "Add at least one action step.").into()),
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
            let &event = SOLAR_EVENT_LIST
                .get(combo_index(h, SUN_EVENT))
                .ok_or_else(|| t("请选择日照事件。", "Select a solar event."))?;
            let latitude = text(control(h, LATITUDE)).trim().parse().map_err(|_| {
                t(
                    "纬度须填写十进制度数。",
                    "Latitude must be a decimal degree.",
                )
            })?;
            let longitude = text(control(h, LONGITUDE)).trim().parse().map_err(|_| {
                t(
                    "经度须填写十进制度数。",
                    "Longitude must be a decimal degree.",
                )
            })?;
            let offset_minutes = text(control(h, SUN_OFFSET))
                .trim()
                .parse()
                .map_err(|_| t("日照偏移须填写整数分钟。", "Offset must be whole minutes."))?;
            let solar = SolarTiming {
                event,
                latitude,
                longitude,
                offset_minutes,
            };
            solar.validate()?;
            Ok((AutomationTiming::Solar(solar), 0, 0))
        }
        _ => Err(t("请选择触发时间类型。", "Select a trigger mode.").into()),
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
                    return Err(t(
                        "亮度目标格式应为 设备ID=百分比。",
                        "Brightness targets must use deviceId=percent format.",
                    )
                    .into());
                };
                let value = value.trim().parse::<u32>().map_err(|_| {
                    t("亮度目标百分比无效。", "Invalid brightness percentage.").to_string()
                })?;
                if device_id.trim().is_empty() || value > 100 {
                    return Err(t(
                        "亮度目标百分比必须在 0 到 100 之间。",
                        "Brightness percentage must be between 0 and 100.",
                    )
                    .into());
                }
                if values.insert(device_id.trim().to_string(), value).is_some() {
                    return Err(t(
                        "同一显示器只能设置一个亮度目标。",
                        "Duplicate display target in brightness action.",
                    )
                    .into());
                }
            }
            if values.is_empty() {
                return Err(t(
                    "设置亮度动作至少需要一个设备目标。",
                    "Set brightness requires at least one display target.",
                )
                .into());
            }
            Ok(AutomationAction::SetBrightness(values))
        }
        3 => {
            let preset = GetDlgItem(h, PRESET).unwrap_or_default();
            let index = SendMessageW(preset, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            let id = p
                .presets
                .get(index as usize)
                .ok_or_else(|| t("请选择亮度预设。", "Select a brightness preset."))?;
            Ok(AutomationAction::ApplyPreset(id.0.clone()))
        }
        4 => Ok(AutomationAction::PhysicalOff),
        5 => Ok(AutomationAction::PhysicalOn),
        ACTION_SYSTEM_LIGHT => Ok(AutomationAction::SetSystemTheme(SystemTheme::Light)),
        ACTION_SYSTEM_DARK => Ok(AutomationAction::SetSystemTheme(SystemTheme::Dark)),
        _ => Err(t("请选择动作类型。", "Select an action type.").into()),
    }
}

unsafe fn store_current_step(h: HWND, p: &Editor) -> Result<(), String> {
    let index = p.selected_step.get();
    if index >= 0 {
        let action = read_action(h, p, combo_index(h, ACTION))?;
        if let Some(slot) = p.steps.borrow_mut().get_mut(index as usize) {
            *slot = action;
        }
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

fn default_new_step(
    presets: &[(String, String)],
    devices: &[(String, String, Option<u32>)],
) -> AutomationAction {
    if let Some((preset_id, _)) = presets.first() {
        return AutomationAction::ApplyPreset(preset_id.clone());
    }
    if !devices.is_empty() {
        let values = devices
            .iter()
            .map(|(id, _, pct)| (id.clone(), pct.unwrap_or(50)))
            .collect();
        return AutomationAction::SetBrightness(values);
    }
    AutomationAction::SetSystemTheme(SystemTheme::Dark)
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
                steps.push(default_new_step(&p.presets, &p.devices));
                count as isize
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
    set_text(
        p.status.get(),
        t(
            "动作列表已修改，请点击“保存规则”。",
            "Steps updated. Click Save rule.",
        ),
    );
}

unsafe fn save_current(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(
            p.status.get(),
            t(
                "请先选择或新建自动化规则。",
                "Select or create a rule first.",
            ),
        );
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
        set_text(
            p.status.get(),
            t(
                "规则选择已失效，请重新选择。",
                "Rule selection expired. Select a rule again.",
            ),
        );
        return;
    }
    submit(
        h,
        &p,
        candidate,
        index,
        from_draft,
        t("已保存自动化规则。", "Automation rule saved."),
    );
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
    let default_action = default_new_step(&p.presets, &p.devices);
    p.new_rule.replace(Some(AutomationRule {
        id: id.clone(),
        enabled: true,
        priority: 10,
        timing: AutomationTiming::Window,
        start_minute: 23 * 60,
        end_minute: 7 * 60,
        weekday_mask: 0,
        action: default_action,
    }));
    p.selected.set(index);
    refresh(h);
    let _ = SetFocus(p.id.get());
    SendMessageW(p.id.get(), EM_SETSEL, WPARAM(0), LPARAM(-1));
    let msg = match i18n::current() {
        Locale::Zh => format!("已新建 {id}，调整触发时间与动作后点击“保存规则”。"),
        Locale::En => format!("Created draft {id}. Adjust schedule and click Save rule."),
    };
    set_text(p.status.get(), &msg);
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
            set_text(
                p.status.get(),
                t("请先选择要复制的规则。", "Select a saved rule to copy."),
            );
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
        t("已复制自动化规则。", "Automation rule copied."),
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
                    t("当前规则已经在最上方。", "Rule is already at the top.")
                } else {
                    t("当前规则已经在最下方。", "Rule is already at the bottom.")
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
            t("规则已上移。", "Rule moved up.")
        } else {
            t("规则已下移。", "Rule moved down.")
        },
    );
}

unsafe fn delete_rule(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(
            p.status.get(),
            t("请先选择要删除的规则。", "Select a rule to delete."),
        );
        return;
    }
    let mut candidate = p.rules.borrow().clone();
    if index as usize == candidate.len() && p.new_rule.borrow().is_some() {
        p.new_rule.take();
        p.selected
            .set(selected_after_delete(index, candidate.len()));
        refresh(h);
        set_text(
            p.status.get(),
            t("已丢弃新规则草稿。", "Discarded rule draft."),
        );
    } else if (index as usize) < candidate.len() {
        candidate.remove(index as usize);
        let remaining = candidate.len();
        submit(
            h,
            &p,
            candidate,
            selected_after_delete(index, remaining),
            false,
            t("已删除自动化规则。", "Automation rule deleted."),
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
        FILL_CURRENT,
        ACTION_LIST,
        ACTION_ADD,
        ACTION_UP,
        ACTION_DOWN,
        ACTION_DELETE,
    ] {
        if let Ok(button) = GetDlgItem(h, id) {
            let _ = EnableWindow(button, enabled);
        }
    }
    for day in 0..7 {
        let _ = EnableWindow(control(h, WEEKDAY_BASE + day), enabled);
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
        set_text(
            p.status.get(),
            t(
                "无法等待规则保存，请重试。",
                "Unable to schedule rule save. Please retry.",
            ),
        );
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
        let msg = match i18n::current() {
            Locale::Zh => format!("无法启动规则保存：{error}"),
            Locale::En => format!("Failed to start rule save: {error}"),
        };
        set_text(p.status.get(), &msg);
        return;
    }
    p.pending.replace(Some(PendingSave {
        result,
        selected,
        from_draft,
        message,
    }));
    set_editing(h, p, false);
    set_text(p.status.get(), t("正在保存自动化规则…", "Saving rules…"));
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
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(t("规则保存线程已停止", "Rule save worker thread stopped.").into())
            }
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
        Err(error) => {
            let msg = match i18n::current() {
                Locale::Zh => format!("保存失败：{error}"),
                Locale::En => format!("Save failed: {error}"),
            };
            set_text(p.status.get(), &msg);
        }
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
        WM_GETMINMAXINFO => {
            if lparam.0 != 0 {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let dpi = p.dpi.get();
                let (min_w, min_h) = window_outer_size(
                    scale_px(660, dpi),
                    scale_px(520, dpi),
                    WINDOW_STYLE_FLAGS,
                    WINDOW_EX_FLAGS,
                    dpi,
                );
                info.ptMinTrackSize = POINT { x: min_w, y: min_h };
            }
            LRESULT(0)
        }
        WM_SIZE if wparam.0 != SIZE_MINIMIZED as usize => {
            layout(h, &p);
            LRESULT(0)
        }
        WM_MEASUREITEM => {
            if let Some(mi) = (lparam.0 as *mut MEASUREITEMSTRUCT).as_mut() {
                if mi.CtlID == LIST as u32 {
                    mi.itemHeight = scale_px(44, p.dpi.get()).max(32) as u32;
                    return LRESULT(1);
                }
                if mi.CtlID == ACTION_LIST as u32 {
                    mi.itemHeight = scale_px(38, p.dpi.get()).max(28) as u32;
                    return LRESULT(1);
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_DRAWITEM => {
            if let Some(draw) = (lparam.0 as *const DRAWITEMSTRUCT).as_ref() {
                if draw.itemID != u32::MAX {
                    let index = draw.itemID as usize;
                    let locale = i18n::current();
                    if draw.CtlID == LIST as u32 {
                        let row_data = {
                            let rules = p.rules.borrow();
                            let draft = p.new_rule.borrow();
                            if index < rules.len() {
                                let rule = &rules[index];
                                Some((
                                    rule.id.clone(),
                                    rule_row_subtitle(rule, locale),
                                    if rule.enabled {
                                        (tr(locale, "启用", "On"), true)
                                    } else {
                                        (tr(locale, "停用", "Off"), false)
                                    },
                                ))
                            } else if index == rules.len() {
                                draft.as_ref().map(|rule| {
                                    (
                                        rule.id.clone(),
                                        rule_row_subtitle(rule, locale),
                                        (tr(locale, "草稿", "Draft"), false),
                                    )
                                })
                            } else {
                                None
                            }
                        };
                        if let Some((title, subtitle, badge)) = row_data {
                            let row = ListRow {
                                title: &title,
                                subtitle: &subtitle,
                                badge: Some(badge),
                            };
                            editor_ui::draw_list_item(
                                draw,
                                &row,
                                p.colors,
                                p.dpi.get(),
                                p.body.get(),
                                p.hint.get(),
                            );
                            return LRESULT(1);
                        }
                    } else if draw.CtlID == ACTION_LIST as u32 {
                        let row_data = {
                            let steps = p.steps.borrow();
                            steps.get(index).map(|step| {
                                let title = format!(
                                    "{}. {}",
                                    index + 1,
                                    action_label(action_kind(step), locale)
                                );
                                let subtitle = step_row_subtitle(step, &p, locale);
                                (title, subtitle)
                            })
                        };
                        if let Some((title, subtitle)) = row_data {
                            let row = ListRow {
                                title: &title,
                                subtitle: &subtitle,
                                badge: None,
                            };
                            editor_ui::draw_list_item(
                                draw,
                                &row,
                                p.colors,
                                p.dpi.get(),
                                p.body.get(),
                                p.hint.get(),
                            );
                            return LRESULT(1);
                        }
                    }
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let footer_backdrop = editor_ui::footer_bg(p.colors);
                let style = match id {
                    SAVE => Some((ButtonKind::Primary, false, footer_backdrop)),
                    CLOSE => Some((ButtonKind::Secondary, false, footer_backdrop)),
                    NEW => Some((ButtonKind::Secondary, false, p.colors.bg)),
                    CLONE | MOVE_UP | MOVE_DOWN | ACTION_ADD | ACTION_UP | ACTION_DOWN
                    | FILL_CURRENT => Some((ButtonKind::Secondary, true, p.colors.surface)),
                    DELETE | ACTION_DELETE => Some((ButtonKind::Danger, true, p.colors.surface)),
                    ENABLED => Some((ButtonKind::Checkbox, true, p.colors.surface)),
                    x if (WEEKDAY_BASE..WEEKDAY_BASE + 7).contains(&x) => {
                        Some((ButtonKind::PillToggle, true, p.colors.surface))
                    }
                    _ => None,
                };
                if let Some((kind, on_card, backdrop)) = style {
                    return editor_ui::custom_draw_button_with_backdrop(
                        draw,
                        p.colors,
                        p.dpi.get(),
                        p.body.get(),
                        kind,
                        on_card,
                        backdrop,
                    );
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(h, &mut client);
            let (cards, headers, footer_y) = card_geometry(client, p.dpi.get());
            editor_ui::paint_surface_ex(
                h,
                p.colors,
                p.dpi.get(),
                &cards,
                &headers,
                p.section.get(),
                Some(footer_y),
            );
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.ink);
            SetBkColor(dc, editor_ui::edit_bg(p.colors));
            LRESULT(p.control_brush.0 as isize)
        }
        WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.ink);
            SetBkColor(dc, p.colors.surface);
            LRESULT(p.surface.0 as isize)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let is_disabled_edit = matches!(
                id,
                ID | PRIORITY | START | END | SUN_OFFSET | LATITUDE | LONGITUDE | VALUES
            ) && !IsWindowEnabled(child).as_bool();
            let muted = matches!(id, LBL_SUBTITLE | STATUS);
            SetTextColor(
                dc,
                if is_disabled_edit {
                    p.colors.disabled
                } else if muted {
                    p.colors.secondary
                } else {
                    p.colors.ink
                },
            );
            let (color, brush) = if id == STATUS {
                (editor_ui::footer_bg(p.colors), p.footer_brush)
            } else if matches!(id, LBL_TITLE | LBL_SUBTITLE) {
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
                    LBL_TITLE => p.title.get(),
                    LBL_SUBTITLE | STATUS => p.hint.get(),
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
                ACTION | TIMING if event == CBN_SELCHANGE => {
                    if id == ACTION {
                        if combo_index(h, ACTION) == 3
                            && !p.presets.is_empty()
                            && SendMessageW(control(h, PRESET), CB_GETCURSEL, WPARAM(0), LPARAM(0))
                                .0
                                < 0
                        {
                            set_combo_index(h, PRESET, 0);
                        }
                        let _ = store_current_step(h, &p);
                        let _ = InvalidateRect(control(h, ACTION_LIST), None, false);
                    }
                    show_rule_fields(h, &p);
                }
                VALUES if event == EN_CHANGE => {
                    if store_current_step(h, &p).is_ok() {
                        let _ = InvalidateRect(control(h, ACTION_LIST), None, false);
                    }
                }
                PRESET if event == CBN_SELCHANGE => {
                    let _ = store_current_step(h, &p);
                    let _ = InvalidateRect(control(h, ACTION_LIST), None, false);
                }
                x if (WEEKDAY_BASE..WEEKDAY_BASE + 7).contains(&x) && event == BN_CLICKED => {
                    let mask = read_weekday_pills(h);
                    set_text(
                        control(h, WEEKDAYS_LBL),
                        &weekday_header_text(mask, i18n::current()),
                    );
                    let _ = InvalidateRect(control(h, x), None, false);
                }
                FILL_CURRENT if event == BN_CLICKED => fill_current_brightness(h, &p),
                ACTION_ADD | ACTION_UP | ACTION_DOWN | ACTION_DELETE if event == BN_CLICKED => {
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
        card_geometry, compute_detail_layout, parse_weekdays, pills_from_weekday_mask,
        selected_after_delete, unique_clone_id, unique_rule_id, weekday_label,
        weekday_mask_from_pills, weekday_summary, ActionDetailView, DetailMode, TimingView,
    };
    use crate::win::rect;
    use sog::{
        automation::{AutomationAction, AutomationRule, AutomationTiming},
        i18n::Locale,
    };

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

    #[test]
    fn weekday_pill_bitmask_roundtrips_all_subsets_and_normalizes_daily() {
        assert_eq!(pills_from_weekday_mask(0), [false; 7]);
        assert_eq!(weekday_mask_from_pills([false; 7]), 0);
        assert_eq!(weekday_mask_from_pills([true; 7]), 0);
        for mask in 1..0x7fu8 {
            let pills = pills_from_weekday_mask(mask);
            assert_eq!(weekday_mask_from_pills(pills), mask);
        }
        assert_eq!(weekday_mask_from_pills(pills_from_weekday_mask(0x7f)), 0);
        assert_eq!(weekday_summary(0, Locale::Zh), "每天");
        assert_eq!(weekday_summary(0x1f, Locale::Zh), "工作日");
        assert_eq!(weekday_summary(0x1f, Locale::En), "Weekdays");
        assert_eq!(weekday_summary(0x60, Locale::Zh), "周末");
        assert_eq!(weekday_summary(0x60, Locale::En), "Weekends");
    }

    #[test]
    fn dynamic_detail_layout_has_zero_overlap_and_zero_gaps_across_all_modes() {
        for dpi in [96u32, 144] {
            let s = |v: i32| ((i64::from(v) * i64::from(dpi) + 48) / 96) as i32;
            for (cw, ch) in [(840, 620), (660, 520)] {
                let client = rect(0, 0, s(cw), s(ch));
                let ([_, _, card], _, _) = card_geometry(client, dpi);
                for timing in [
                    TimingView::Window,
                    TimingView::FixedTime,
                    TimingView::Solar,
                    TimingView::Physical,
                ] {
                    for action in [
                        ActionDetailView::None,
                        ActionDetailView::SetBrightness,
                        ActionDetailView::ApplyPreset,
                    ] {
                        let layout =
                            compute_detail_layout(card, dpi, DetailMode { timing, action });
                        assert!(!layout.row_tops.is_empty());
                        for pair in layout.row_tops.windows(2) {
                            assert_eq!(
                                pair[1] - pair[0],
                                layout.row_step,
                                "blank gap detected for {timing:?}/{action:?} at {cw}x{ch}@{dpi}"
                            );
                        }
                        // Verify no field extends past the next row or bottom of card.
                        assert!(layout.id.field.bottom <= layout.priority.label.top);
                        assert!(layout.action.label.bottom <= layout.action.field.top);
                        let last_bottom = layout.values.map(|slot| slot.field.bottom).unwrap_or(
                            layout.action.label.bottom
                                + (layout.id.field.bottom - layout.id.label.bottom),
                        );
                        assert!(
                            last_bottom <= card.bottom,
                            "clipped bottom {last_bottom} > {} for {timing:?}/{action:?} at {cw}x{ch}@{dpi}",
                            card.bottom
                        );
                        // Verify all 7 weekday pills sit side-by-side without overlap inside card.
                        for pair in layout.weekday_pills.windows(2) {
                            assert!(pair[0].right <= pair[1].left);
                        }
                        assert!(layout.weekday_pills[0].left >= card.left);
                        assert!(layout.weekday_pills[6].right <= card.right);
                    }
                }
            }
        }
    }
}
