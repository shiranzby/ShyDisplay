//! Native secondary editor for monitor VCP controls.
//!
//! Application contract:
//! after `show`, store its handle and call `refresh`. Dispatch requests to the
//! worker and deliver each result to `complete` using its original ticket.

use crate::{app, editor_ui, panel, theme::Palette, win::*};
use sog::{
    config::{valid_display_id, Config},
    native::DisplayInfo,
    vcp::{is_custom_vcp_code, VcpProperty, VcpReading, VcpReport},
};
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};
use windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::{SetWindowTheme, EM_SETLIMITTEXT},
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
const INPUT_LABEL: i32 = 357;
const INPUT_PICKER: i32 = 358;
const INPUT_SWITCH: i32 = 359;
const CUSTOM_LABEL: i32 = 363;
const CUSTOM_PICKER: i32 = 360;
const CUSTOM_VALUE: i32 = 361;
const CUSTOM_APPLY: i32 = 362;
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_CONTROLPARENT.0);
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
    title: Cell<HFONT>,
    font: Cell<HFONT>,
    dpi: Cell<u32>,
    displays: Vec<(String, String)>,
    current: Cell<usize>,
    custom_code: Cell<Option<u8>>,
    request: Cell<Option<u64>>,
    update: RefCell<Option<Update>>,
    closing: Cell<bool>,
    modal: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.title.get());
            let _ = DeleteObject(self.font.get());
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

unsafe fn add(
    hwnd: HWND,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: WINDOW_STYLE,
    area: RECT,
) -> Result<HWND, String> {
    let state = editor(hwnd).ok_or("高级显示属性窗口尚未初始化")?;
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
    if state.palette.dark {
        let _ = SetWindowTheme(child, w!("DarkMode_Explorer"), PCWSTR::null());
    }
    Ok(child)
}

pub(crate) unsafe fn show(
    owner: HWND,
    displays: &[DisplayInfo],
    cfg: &Config,
    palette: Palette,
    test: bool,
) -> Result<HWND, String> {
    let mut rows = Vec::<(String, String)>::new();
    for display in displays {
        if display.internal || !valid_display_id(&display.id) {
            continue;
        }
        if rows
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&display.id))
        {
            return Err("显示器身份重复，请刷新显示器后重试".into());
        }
        let name = cfg
            .display_preference_for(&display.id)
            .map(|preference| preference.name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or(&display.name);
        let index = display
            .source
            .rsplit("DISPLAY")
            .next()
            .unwrap_or(&display.source);
        rows.push((display.id.clone(), format!("屏幕 {index} · {name}")));
    }
    if rows.is_empty() {
        return Err("高级显示属性需要已连接的外接显示器".into());
    }

    let work = if let Some(area) = panel::test_workarea(test)? {
        area
    } else {
        window_work_area(owner)?
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let scale = |value: i32| (i64::from(value) * i64::from(dpi) / 96) as i32;
    let (width, height) = fit_window_size(
        (scale(576), scale(500)),
        (scale(432), scale(460)),
        work,
        STYLE,
        EX_STYLE,
        dpi,
    )
    .ok_or("当前显示区域过小，无法打开高级显示属性")?;

    register("SOGRustVcpEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        title: Cell::new(font(scale(22), 600)),
        font: Cell::new(font(scale(15), 400)),
        dpi: Cell::new(dpi),
        displays: rows,
        current: Cell::new(0),
        custom_code: Cell::new(None),
        request: Cell::new(None),
        update: RefCell::new(None),
        closing: Cell::new(false),
        modal: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustVcpEditor"),
        w!("高级显示属性"),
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
        let old_title = state
            .title
            .replace(font((22i64 * i64::from(actual_dpi) / 96) as i32, 600));
        let old_font = state
            .font
            .replace(font((15i64 * i64::from(actual_dpi) / 96) as i32, 400));
        let _ = DeleteObject(old_title);
        let _ = DeleteObject(old_font);
    }
    if let Err(error) = children(hwnd, &state) {
        close(hwnd, &state);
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
            let _ = SetFocus(control(hwnd, DISPLAY));
        }
    }
    if state.closing.get() {
        return Err("高级显示属性窗口已关闭".into());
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
    let x = s(24);
    let width = (client.right - 2 * x).max(s(240));
    let bottom = client.bottom - s(54);
    let mv = |id: i32, r: RECT| {
        let h = control(hwnd, id);
        if !h.0.is_null() {
            let _ = MoveWindow(h, r.left, r.top, r.right - r.left, r.bottom - r.top, true);
        }
    };
    mv(HEADING, rect(x, s(20), width, s(34)));
    mv(DISPLAY, rect(x, s(63), width, s(216)));
    mv(IDENTITY, rect(x, s(99), width, s(24)));
    for (index, row) in ROWS.iter().enumerate() {
        let y = s(138 + 43 * index as i32);
        mv(
            row.label,
            rect(x, y + s(8), (width - s(176)).max(s(60)), s(24)),
        );
        mv(row.edit, rect(x + width - s(168), y, s(72), s(34)));
        mv(row.apply, rect(x + width - s(84), y, s(84), s(34)));
    }
    mv(
        INPUT_LABEL,
        rect(x, s(232), (width - s(206)).max(s(60)), s(24)),
    );
    mv(
        INPUT_PICKER,
        rect(x + width - s(197), s(224), s(101), s(164)),
    );
    mv(INPUT_SWITCH, rect(x + width - s(84), s(224), s(84), s(34)));
    mv(
        CUSTOM_LABEL,
        rect(x, s(275), (width - s(276)).max(s(60)), s(24)),
    );
    mv(
        CUSTOM_PICKER,
        rect(x + width - s(270), s(267), s(90), s(164)),
    );
    mv(CUSTOM_VALUE, rect(x + width - s(168), s(267), s(72), s(34)));
    mv(CUSTOM_APPLY, rect(x + width - s(84), s(267), s(84), s(34)));
    mv(DETAILS, rect(x, s(314), width, s(58)));
    mv(STATUS, rect(x, s(381), width, (bottom - s(386)).max(s(24))));
    mv(REFRESH, rect(x, bottom, s(96), s(34)));
    mv(RECOVER, rect(x + s(110), bottom, s(96), s(34)));
    mv(
        IDCANCEL.0,
        rect(client.right - x - s(96), bottom, s(96), s(34)),
    );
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
            false,
        );
    }
}

unsafe fn children(hwnd: HWND, state: &Editor) -> Result<(), String> {
    let empty = rect(0, 0, 10, 10);
    let heading = add(
        hwnd,
        HEADING,
        "高级显示属性",
        w!("STATIC"),
        STATIC_LITERAL,
        empty,
    )?;
    SendMessageW(
        heading,
        WM_SETFONT,
        WPARAM(state.title.get().0 as usize),
        LPARAM(0),
    );
    let picker = add(
        hwnd,
        DISPLAY,
        "",
        w!("COMBOBOX"),
        WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        empty,
    )?;
    for (_, label) in &state.displays {
        if SendMessageW(
            picker,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(label).as_ptr() as isize),
        )
        .0 < 0
        {
            return Err("无法填充外接显示器列表".into());
        }
    }
    SendMessageW(picker, CB_SETCURSEL, WPARAM(0), LPARAM(0));
    add(
        hwnd,
        IDENTITY,
        &state.displays[0].0,
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE((ES_READONLY | ES_AUTOHSCROLL) as u32),
        empty,
    )?;
    for row in &ROWS {
        add(
            hwnd,
            row.label,
            VcpProperty::from_code(row.code).label(),
            w!("STATIC"),
            STATIC_LITERAL,
            empty,
        )?;
        let edit = add(
            hwnd,
            row.edit,
            "",
            w!("EDIT"),
            WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            empty,
        )?;
        SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(10), LPARAM(0));
        add(hwnd, row.apply, "应用", w!("BUTTON"), WS_TABSTOP, empty)?;
    }
    add(
        hwnd,
        INPUT_LABEL,
        "输入源",
        w!("STATIC"),
        STATIC_LITERAL,
        empty,
    )?;
    add(
        hwnd,
        INPUT_PICKER,
        "",
        w!("COMBOBOX"),
        WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        empty,
    )?;
    add(hwnd, INPUT_SWITCH, "切换", w!("BUTTON"), WS_TABSTOP, empty)?;
    add(
        hwnd,
        CUSTOM_LABEL,
        "自定义 VCP",
        w!("STATIC"),
        STATIC_LITERAL,
        empty,
    )?;
    add(
        hwnd,
        CUSTOM_PICKER,
        "",
        w!("COMBOBOX"),
        WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        empty,
    )?;
    let edit = add(
        hwnd,
        CUSTOM_VALUE,
        "",
        w!("EDIT"),
        WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
        empty,
    )?;
    SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(5), LPARAM(0));
    add(hwnd, CUSTOM_APPLY, "应用", w!("BUTTON"), WS_TABSTOP, empty)?;
    add(
        hwnd,
        DETAILS,
        "",
        w!("EDIT"),
        WS_TABSTOP
            | WS_VSCROLL
            | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
        empty,
    )?;
    add(hwnd, STATUS, "", w!("STATIC"), STATIC_LITERAL, empty)?;
    for (id, label) in [
        (REFRESH, "刷新读数"),
        (RECOVER, "恢复原值"),
        (IDCANCEL.0, "关闭"),
    ] {
        add(hwnd, id, label, w!("BUTTON"), WS_TABSTOP, empty)?;
    }
    layout(hwnd, state);
    render(hwnd, state, true);
    Ok(())
}

fn row_reading(update: Option<&Update>, row: Row) -> (String, Option<u32>) {
    let name = VcpProperty::from_code(row.code).label();
    let Some(report) = update.and_then(|update| update.report.as_ref().ok()) else {
        return (name.into(), None);
    };
    if !report.advertised.iter().any(|entry| entry.code == row.code) {
        return (format!("{name} · 未声明"), None);
    }
    match report.readbacks.iter().find(|entry| entry.code == row.code) {
        Some(result) => match &result.value {
            Ok(reading) => match reading.maximum {
                Some(maximum) if maximum > 0 && reading.current <= maximum => (
                    format!("{name} · {} / {maximum}", reading.current),
                    Some(reading.current),
                ),
                _ => (format!("{name} · {}（范围未知）", reading.current), None),
            },
            Err(_) => (format!("{name} · 读取失败"), None),
        },
        None => (format!("{name} · 未读取"), None),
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

fn details(update: Option<&Update>) -> String {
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
        let label = format!("自定义 VCP 0x{:02X}", entry.code);
        lines.push(match &entry.value {
            Ok(reading) => match reading.maximum {
                Some(maximum) => format!("{label} · 当前 {} · 范围 0–{maximum}", reading.current),
                None => format!("{label} · 无有效连续量程"),
            },
            Err(error) => format!("{label} · {error}"),
        });
    }
    for readback in &report.readbacks {
        let property = VcpProperty::from_code(readback.code);
        match &readback.value {
            _ if is_custom_vcp_code(readback.code) => {}
            Err(error) => lines.push(format!("{} · {error}", property.label())),
            Ok(reading) if readback.code == 0xD6 => {
                let values = report
                    .advertised
                    .iter()
                    .find(|entry| entry.code == readback.code)
                    .and_then(|entry| entry.values.as_deref());
                let current = format!("{} · 0x{:02X}（只读）", property.label(), reading.current);
                lines.push(match values {
                    Some(values) if !values.is_empty() => format!(
                        "{current} · 档位 {}",
                        values
                            .iter()
                            .map(|value| format!("{value:02X}"))
                            .collect::<Vec<_>>()
                            .join("、")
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
        lines.push(format!("其他已声明代码 · {}", other.join("、")));
    }
    lines.join("\r\n")
}

unsafe fn render(hwnd: HWND, state: &Editor, reset_fields: bool) {
    // Extract all values and release the state borrow before sending Win32 messages.
    let selected = state.custom_code.get();
    let (rows, input, custom, details, pending, message) = {
        let update = state.update.borrow();
        let update = update.as_ref();
        let rows = ROWS.map(|row| {
            let (label, value) = row_reading(update, row);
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
                ("", Some(error)) => format!("读取失败。{error}"),
                (message, Some(error)) if !message.contains(error) => {
                    format!("{message} 读数不可用。{error}")
                }
                (message, _) => message.to_string(),
            }
        });
        (
            rows,
            (input_current, input_values.to_vec(), input_enabled),
            (custom_codes, custom_value, custom_enabled),
            details(update),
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
        || "输入源 · 暂无读数".into(),
        |value| format!("输入源 · 当前 0x{value:02X}"),
    );
    set_text(control(hwnd, INPUT_LABEL), &input_label);
    let picker = control(hwnd, INPUT_PICKER);
    if reset_fields {
        SendMessageW(picker, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for value in &input_values {
            SendMessageW(
                picker,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(&format!("0x{value:02X}")).as_ptr() as isize),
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
            "无可用代码"
        } else {
            "选择代码"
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
    set_text(control(hwnd, DETAILS), &details);
    let message = if busy {
        "正在等待显示器响应…".into()
    } else if pending {
        format!("有待恢复的原值。{message}")
    } else {
        message
    };
    set_text(control(hwnd, STATUS), &message);
}

unsafe fn confirm_input(hwnd: HWND, state: &Editor) {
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
        set_text(control(hwnd, STATUS), "所选输入源已在使用。");
        return;
    }
    let display = &state.displays[state.current.get()].1;
    let message = wide(&format!(
        "{display}\n当前输入源 0x{current:02X}，切换到 0x{target:02X}？\n\n切换后显示器可能暂时离线。可用显示器按键切回，再恢复原值。"
    ));
    if MessageBoxW(
        hwnd,
        PCWSTR(message.as_ptr()),
        w!("确认切换输入源"),
        MB_YESNO | MB_DEFBUTTON2,
    ) == IDYES
    {
        submit(
            hwnd,
            state,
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
        set_text(control(hwnd, STATUS), "请输入非负整数。");
        return;
    };
    if value > maximum {
        set_text(
            control(hwnd, STATUS),
            &format!("请输入 0–{maximum} 范围内的值。"),
        );
        return;
    }
    if value == current {
        set_text(control(hwnd, STATUS), "该属性已经使用这个值。");
        return;
    }
    let display = &state.displays[state.current.get()].1;
    let message = wide(&format!(
        "{display}\n将 VCP 0x{code:02X} 从 {current} 改为 {value}（范围 0–{maximum}）？\n\n请先核对显示器文档中的代码用途。"
    ));
    if MessageBoxW(
        hwnd,
        PCWSTR(message.as_ptr()),
        w!("确认写入厂商属性"),
        MB_YESNO | MB_DEFBUTTON2,
    ) == IDYES
    {
        submit(
            hwnd,
            state,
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
    if state.closing.get() || state.request.get().is_some() {
        return;
    }
    let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
    let device_id = state.displays[state.current.get()].0.clone();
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

pub(crate) unsafe fn refresh(hwnd: HWND) {
    if let Some(state) = editor(hwnd) {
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
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
            state.dpi.set(new_dpi);
            let new_title = font((22i64 * i64::from(new_dpi) / 96) as i32, 600);
            let new_font = font((15i64 * i64::from(new_dpi) / 96) as i32, 400);
            let old_title = state.title.replace(new_title);
            let old_font = state.font.replace(new_font);
            let heading = control(hwnd, HEADING);
            if !heading.0.is_null() {
                SendMessageW(heading, WM_SETFONT, WPARAM(new_title.0 as usize), LPARAM(0));
            }
            for id in [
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
                    SendMessageW(h, WM_SETFONT, WPARAM(new_font.0 as usize), LPARAM(0));
                }
            }
            let _ = DeleteObject(old_title);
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
            let id = (wparam.0 & 0xffff) as i32;
            let notification = (wparam.0 >> 16) as u32;
            if state.closing.get() {
                return LRESULT(0);
            }
            if (id, notification) == (IDCANCEL.0, BN_CLICKED) {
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
                    state.update.replace(None);
                    set_text(control(hwnd, IDENTITY), &state.displays[index as usize].0);
                    render(hwnd, &state, true);
                    submit(hwnd, &state, Request::Refresh);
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
                            Err(_) => set_text(control(hwnd, STATUS), "请输入非负整数。"),
                        }
                    }
                }
            }
        }
        WM_CLOSE => close(hwnd, &state),
        WM_DESTROY => state.closing.set(true),
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let text = if id == IDENTITY {
                state.palette.secondary
            } else {
                state.palette.ink
            };
            SetTextColor(dc, text);
            let (color, brush) = if msg == WM_CTLCOLORSTATIC && id != DETAILS {
                (state.palette.bg, state.background)
            } else {
                (state.palette.surface, state.surface)
            };
            SetBkColor(dc, color);
            return LRESULT(brush.0 as isize);
        }
        WM_ERASEBKGND => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            FillRect(HDC(wparam.0 as *mut _), &client, state.background);
            return LRESULT(1);
        }
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}
