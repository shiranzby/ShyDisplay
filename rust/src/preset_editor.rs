use crate::{
    app,
    editor_ui::{self, ButtonKind},
    panel,
    theme::Palette,
    win::*,
};
use sog::{
    config::SystemTheme,
    i18n::t,
    preset::{self, BrightnessPreset},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc,
    thread,
    time::{SystemTime, UNIX_EPOCH},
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

const PRESETS: i32 = 371;
const NEW: i32 = 372;
const NAME: i32 = 373;
const ENABLED: i32 = 374;
const DISPLAYS: i32 = 375;
const DEVICE_ID: i32 = 376;
const LEVEL: i32 = 377;
const STATUS: i32 = 378;
const REMOVE: i32 = 379;
const SYSTEM_THEME: i32 = 380;
const LBL_PRESET: i32 = 381;
const LBL_NAME: i32 = 382;
const LBL_THEME: i32 = 383;
const LBL_DISPLAY: i32 = 384;
const LBL_LEVEL: i32 = 385;
const LBL_LEVEL_HINT: i32 = 386;
const LBL_TITLE: i32 = 387;
const LBL_SUBTITLE: i32 = 388;
const LBL_UNIFORM: i32 = 389;
const UNIFORM_LEVEL: i32 = 390;
const LBL_UNIFORM_HINT: i32 = 391;
const ALL_CONTROLS: [i32; 23] = [
    LBL_TITLE,
    LBL_SUBTITLE,
    LBL_PRESET,
    LBL_NAME,
    LBL_THEME,
    LBL_UNIFORM,
    UNIFORM_LEVEL,
    LBL_UNIFORM_HINT,
    LBL_DISPLAY,
    LBL_LEVEL,
    LBL_LEVEL_HINT,
    PRESETS,
    NEW,
    NAME,
    ENABLED,
    SYSTEM_THEME,
    DISPLAYS,
    DEVICE_ID,
    LEVEL,
    STATUS,
    REMOVE,
    IDOK.0,
    IDCANCEL.0,
];
const SYSTEM_THEMES: [Option<SystemTheme>; 3] =
    [None, Some(SystemTheme::Light), Some(SystemTheme::Dark)];
const TIMER_IO: usize = 1;
const COMBO: WINDOW_STYLE = WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0);
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x80); // SS_NOPREFIX
const STATIC_CENTER: WINDOW_STYLE = WINDOW_STYLE(0x280); // SS_CENTERIMAGE | SS_NOPREFIX

#[derive(Clone)]
struct Draft {
    id: String,
    name: String,
    enabled: bool,
    uniform_level: String,
    levels: BTreeMap<String, String>,
    system_theme: Option<SystemTheme>,
}

impl From<&BrightnessPreset> for Draft {
    fn from(preset: &BrightnessPreset) -> Self {
        Self {
            id: preset.id.clone(),
            name: preset.name.clone(),
            enabled: preset.enabled,
            uniform_level: preset
                .uniform_level
                .map(|value| value.to_string())
                .unwrap_or_default(),
            levels: preset
                .values
                .iter()
                .map(|(id, level)| (id.clone(), level.to_string()))
                .collect(),
            system_theme: preset.system_theme,
        }
    }
}

impl Draft {
    fn preset(&self) -> Result<BrightnessPreset, String> {
        let uniform_level = if self.uniform_level.trim().is_empty() {
            None
        } else {
            let value = self
                .uniform_level
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|level| *level <= 100)
                .ok_or_else(|| "全部屏幕亮度须为 0–100。".to_string())?;
            Some(value)
        };
        let mut values = BTreeMap::new();
        for (id, level) in &self.levels {
            if level.trim().is_empty() {
                continue;
            }
            let level = level
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|level| *level <= 100)
                .ok_or_else(|| format!("显示器亮度须为 0–100。请检查 {id}"))?;
            values.insert(id.clone(), level);
        }
        if self.enabled
            && uniform_level.is_none()
            && values.is_empty()
            && self.system_theme.is_none()
        {
            return Err("请设置全部屏幕亮度、逐屏亮度，或选择 Windows 模式。".into());
        }
        Ok(BrightnessPreset {
            id: self.id.clone(),
            name: self.name.trim().into(),
            enabled: self.enabled,
            values,
            uniform_level,
            system_theme: self.system_theme,
        })
    }
}

#[derive(Default)]
struct View {
    saved: Vec<BrightnessPreset>,
    drafts: Vec<Draft>,
    selected: Option<usize>,
    device: Option<String>,
    loaded: bool,
}

enum Edit {
    Load,
    Save(usize),
    Delete(usize),
}

struct Pending {
    edit: Edit,
    result: mpsc::Receiver<Result<Vec<BrightnessPreset>, String>>,
}

struct Editor {
    owner: HWND,
    focus: HWND,
    dir: PathBuf,
    devices: Vec<(String, String)>,
    palette: Palette,
    background: HBRUSH,
    surface: HBRUSH,
    dpi: Cell<u32>,
    font: Cell<HFONT>,
    title_font: Cell<HFONT>,
    section_font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    view: RefCell<View>,
    pending: RefCell<Option<Pending>>,
    rendering: Cell<bool>,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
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
    // Child controls can synchronously reenter the parent window procedure.
    Rc::increment_strong_count(ptr);
    Some(Rc::from_raw(ptr))
}

pub(crate) unsafe fn saving(hwnd: HWND) -> bool {
    editor(hwnd).is_some_and(|editor| {
        editor
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|pending| !matches!(pending.edit, Edit::Load))
    })
}

unsafe fn control(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id).unwrap_or_default()
}

unsafe fn status(hwnd: HWND, message: &str) {
    set_text(control(hwnd, STATUS), message);
}

fn scale_px(value: i32, dpi: u32) -> i32 {
    (i64::from(value) * i64::from(dpi) / 96) as i32
}

pub(crate) unsafe fn show(
    owner: HWND,
    dir: PathBuf,
    devices: Vec<(String, String)>,
    palette: Palette,
    test: bool,
) -> Result<HWND, String> {
    let mut ids = BTreeSet::new();
    if devices
        .iter()
        .any(|(id, _)| id.is_empty() || !ids.insert(id.to_ascii_lowercase()))
    {
        return Err("可调光显示器身份有误，请刷新显示器后重试。".into());
    }
    let work = match panel::test_workarea(test)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let scale = |value| scale_px(value, dpi);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    // 双卡片 + 底部状态与操作区；最小高度保证卡片、状态栏和按钮不重叠。
    let (width, height) = fit_window_size(
        (scale(640), scale(542)),
        (scale(480), scale(516)),
        work,
        style,
        ex_style,
        dpi,
    )
    .ok_or("当前显示区域过小，无法打开亮度预设。")?;
    register("SOGRustPresetEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        dir,
        devices,
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        dpi: Cell::new(dpi),
        font: Cell::new(font(scale(14), 400)),
        title_font: Cell::new(font(scale(20), 600)),
        section_font: Cell::new(font(scale(14), 600)),
        hint_font: Cell::new(font(scale(13), 400)),
        view: RefCell::new(View::default()),
        pending: RefCell::new(None),
        rendering: Cell::new(false),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        ex_style,
        w!("SOGRustPresetEditor"),
        PCWSTR(wide(t("管理亮度预设", "Brightness Presets")).as_ptr()),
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
        let old = state.font.replace(font(scale_px(14, actual_dpi), 400));
        let old_title = state
            .title_font
            .replace(font(scale_px(20, actual_dpi), 600));
        let old_sec = state
            .section_font
            .replace(font(scale_px(14, actual_dpi), 600));
        let old_hint = state.hint_font.replace(font(scale_px(13, actual_dpi), 400));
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
    start(
        hwnd,
        &state,
        Edit::Load,
        preset::load,
        t("正在读取亮度预设…", "Loading presets…"),
    );
    if !test && !state.closing.get() {
        if IsWindowEnabled(owner).as_bool() {
            state.modal.set(true);
            let _ = EnableWindow(owner, false);
        }
        if !state.closing.get() {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
    }
    if state.closing.get() {
        Err("亮度预设窗口已关闭。".into())
    } else {
        Ok(hwnd)
    }
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [(RECT, &'static str); 2], i32) {
    let s = |v| scale_px(v, dpi);
    let pad = s(20);
    let card_w = (client.right - pad * 2).max(1);
    let card1 = rect(pad, s(74), card_w, s(166));
    let card2 = rect(pad, s(252), card_w, s(184));
    let headers = [
        (
            rect(pad + s(16), card1.top + s(12), card_w - s(32), s(20)),
            t("基本属性", "Preset details"),
        ),
        (
            rect(pad + s(16), card2.top + s(12), card_w - s(32), s(20)),
            t("亮度目标", "Brightness targets"),
        ),
    ];
    let divider_y = (client.bottom - s(88)).max(card2.bottom + s(6));
    ([card1, card2], headers, divider_y)
}

unsafe fn layout(hwnd: HWND, state: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let dpi = state.dpi.get();
    let s = |value| scale_px(value, dpi);
    let pad = s(20);
    let inner_left = pad + s(16);
    let inner_right = client.right - pad - s(16);
    let label_w = s(98);
    let field = inner_left + label_w + s(8);
    let field_w = (inner_right - field).max(1);
    let action_w = s(96);
    let split_w = (field_w - action_w - s(10)).max(1);
    let ([card1, card2], _, divider_y) = card_geometry(client, dpi);
    let footer_btn_y = client.bottom - s(48);
    let btn_h = s(34);
    let btn_w = s(104);
    let right = client.right - pad;
    let row_h = s(28);

    let r1 = card1.top + s(40);
    let r2 = card1.top + s(80);
    let r3 = card1.top + s(120);
    let d0 = card2.top + s(40);
    let d1 = card2.top + s(80);
    let d2 = card2.top + s(114);
    let d3 = card2.top + s(142);

    for (id, area) in [
        (
            LBL_TITLE,
            rect(pad, s(14), (client.right - pad * 2).max(1), s(28)),
        ),
        (
            LBL_SUBTITLE,
            rect(pad, s(44), (client.right - pad * 2).max(1), s(20)),
        ),
        (LBL_PRESET, rect(inner_left, r1, label_w, row_h)),
        (LBL_NAME, rect(inner_left, r2, label_w, row_h)),
        (LBL_THEME, rect(inner_left, r3, label_w, row_h)),
        (LBL_UNIFORM, rect(inner_left, d0, label_w, row_h)),
        (LBL_DISPLAY, rect(inner_left, d1, label_w, row_h)),
        (LBL_LEVEL, rect(inner_left, d3, label_w, row_h)),
        (PRESETS, rect(field, r1, split_w, s(216))),
        (NEW, rect(inner_right - action_w, r1, action_w, row_h)),
        (NAME, rect(field, r2, split_w, row_h)),
        (ENABLED, rect(inner_right - action_w, r2, action_w, row_h)),
        (SYSTEM_THEME, rect(field, r3, field_w, s(144))),
        (UNIFORM_LEVEL, rect(field, d0, s(74), row_h)),
        (
            LBL_UNIFORM_HINT,
            rect(field + s(84), d0, (field_w - s(84)).max(1), row_h),
        ),
        (DISPLAYS, rect(field, d1, field_w, s(192))),
        (DEVICE_ID, rect(field, d2, field_w, s(22))),
        (LEVEL, rect(field, d3, s(74), row_h)),
        (
            LBL_LEVEL_HINT,
            rect(field + s(84), d3, (field_w - s(84)).max(1), row_h),
        ),
        (
            STATUS,
            rect(
                pad,
                divider_y + s(8),
                (client.right - pad * 2).max(1),
                (footer_btn_y - divider_y - s(12)).max(s(18)),
            ),
        ),
        (REMOVE, rect(pad, footer_btn_y, btn_w, btn_h)),
        (
            IDOK.0,
            rect(right - btn_w * 2 - s(10), footer_btn_y, btn_w, btn_h),
        ),
        (IDCANCEL.0, rect(right - btn_w, footer_btn_y, btn_w, btn_h)),
    ] {
        let _ = MoveWindow(
            control(hwnd, id),
            area.left,
            area.top,
            (area.right - area.left).max(1),
            (area.bottom - area.top).max(1),
            false,
        );
    }
    for edit_id in [NAME, UNIFORM_LEVEL, LEVEL] {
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
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(hwnd: HWND, state: &Editor) -> Result<(), String> {
    let zero = rect(0, 0, 1, 1);
    let add = |id, class: PCWSTR, caption, style| {
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(wide(caption).as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            zero.left,
            zero.top,
            zero.right - zero.left,
            zero.bottom - zero.top,
            hwnd,
            HMENU(id as usize as *mut _),
            instance(),
            None,
        )
        .map_err(|error| error.to_string())?;
        SendMessageW(
            window,
            WM_SETFONT,
            WPARAM(state.font.get().0 as usize),
            LPARAM(0),
        );
        let theme_name = if state.palette.dark {
            if class == w!("COMBOBOX") {
                w!("DarkMode_CFD")
            } else {
                w!("DarkMode_Explorer")
            }
        } else {
            w!("Explorer")
        };
        let _ = SetWindowTheme(window, theme_name, PCWSTR::null());
        Ok::<_, String>(window)
    };
    let title = add(
        LBL_TITLE,
        w!("STATIC"),
        t("管理亮度预设", "Brightness Presets"),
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
        t(
            "保存逐屏目标亮度与 Windows 深浅模式，供托盘与规则一键应用。",
            "Save per-display brightness levels and Windows light/dark mode.",
        ),
        STATIC_LITERAL,
    )?;
    SendMessageW(
        subtitle,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    for (id, label) in [
        (LBL_PRESET, t("当前预设", "Preset")),
        (LBL_NAME, t("预设名称", "Name")),
        (LBL_THEME, t("Windows 模式", "Windows mode")),
        (LBL_UNIFORM, t("全部屏幕", "All displays")),
        (LBL_DISPLAY, t("单独指定屏幕", "Override screen")),
        (LBL_LEVEL, t("目标亮度", "Target level")),
    ] {
        add(id, w!("STATIC"), label, STATIC_CENTER)?;
    }
    add(PRESETS, w!("COMBOBOX"), "", COMBO)?;
    add(NEW, w!("BUTTON"), t("新建", "New"), WS_TABSTOP)?;
    let name = add(
        NAME,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
    )?;
    SendMessageW(name, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));
    add(
        ENABLED,
        w!("BUTTON"),
        t("启用", "Enabled"),
        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
    )?;
    let system_theme = add(SYSTEM_THEME, w!("COMBOBOX"), "", COMBO)?;
    fill_combo(
        system_theme,
        SYSTEM_THEMES.into_iter().map(|theme| {
            theme
                .map_or(t("保持当前", "Keep current"), SystemTheme::label)
                .into()
        }),
        Some(0),
    );
    let uniform_level = add(
        UNIFORM_LEVEL,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32),
    )?;
    SendMessageW(uniform_level, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    let uniform_hint = add(
        LBL_UNIFORM_HINT,
        w!("STATIC"),
        t(
            "%，作用于所有未单独指定的屏幕",
            "%, default for all screens",
        ),
        STATIC_CENTER,
    )?;
    SendMessageW(
        uniform_hint,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    add(DISPLAYS, w!("COMBOBOX"), "", COMBO)?;
    let device_id = add(
        DEVICE_ID,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE((ES_READONLY | ES_AUTOHSCROLL) as u32),
    )?;
    SendMessageW(
        device_id,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    let level = add(
        LEVEL,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32),
    )?;
    SendMessageW(level, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    let level_hint = add(
        LBL_LEVEL_HINT,
        w!("STATIC"),
        t("%，留空表示不调整此屏", "%, leave blank to skip"),
        STATIC_CENTER,
    )?;
    SendMessageW(
        level_hint,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    let status = add(STATUS, w!("STATIC"), "", STATIC_LITERAL)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    for (id, caption) in [
        (REMOVE, t("删除预设", "Delete")),
        (IDOK.0, t("保存", "Save")),
        (IDCANCEL.0, t("关闭", "Close")),
    ] {
        add(id, w!("BUTTON"), caption, WS_TABSTOP)?;
    }
    Ok(())
}

/// Use the queue's full identity for online displays and keep offline identities visible.
fn choices(devices: &[(String, String)], draft: &Draft) -> Vec<(String, String, bool)> {
    let mut rows: Vec<_> = devices
        .iter()
        .map(|(id, title)| (id.clone(), title.clone(), true))
        .collect();
    rows.extend(
        draft
            .levels
            .keys()
            .filter(|id| {
                !devices
                    .iter()
                    .any(|(online, _)| online.eq_ignore_ascii_case(id))
            })
            .map(|id| (id.clone(), format!("离线 · {id}"), false)),
    );
    rows
}

unsafe fn combo_selection(hwnd: HWND, id: i32) -> Option<usize> {
    let index = SendMessageW(control(hwnd, id), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    usize::try_from(index).ok()
}

unsafe fn combo_matches(hwnd: HWND, labels: &[String]) -> bool {
    let count = SendMessageW(hwnd, CB_GETCOUNT, WPARAM(0), LPARAM(0)).0;
    if count < 0 || count as usize != labels.len() {
        return false;
    }
    for (index, expected) in labels.iter().enumerate() {
        let len = SendMessageW(hwnd, CB_GETLBTEXTLEN, WPARAM(index), LPARAM(0)).0;
        if len < 0 {
            return false;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = SendMessageW(
            hwnd,
            CB_GETLBTEXT,
            WPARAM(index),
            LPARAM(buf.as_mut_ptr() as isize),
        )
        .0;
        if got < 0 || String::from_utf16_lossy(&buf[..got as usize]) != *expected {
            return false;
        }
    }
    true
}

unsafe fn fill_combo(hwnd: HWND, labels: impl Iterator<Item = String>, selected: Option<usize>) {
    SendMessageW(hwnd, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for label in labels {
        SendMessageW(
            hwnd,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&label).as_ptr() as isize),
        );
    }
    if let Some(index) = selected {
        SendMessageW(hwnd, CB_SETCURSEL, WPARAM(index), LPARAM(0));
    }
}

unsafe fn render(hwnd: HWND, state: &Editor, selection_change: Option<i32>) {
    state.rendering.set(true);
    let _redraw = WindowRedrawBatch::new(hwnd);
    let (
        labels,
        active,
        name,
        enabled,
        uniform_level,
        system_theme,
        devices,
        device,
        level,
        online,
        loaded,
    ) = {
        let mut view = state.view.borrow_mut();
        let labels = view
            .drafts
            .iter()
            .map(|draft| draft.name.clone())
            .collect::<Vec<_>>();
        let active = view.selected;
        let (name, enabled, uniform_level, system_theme, devices, device, level, online) =
            match active.and_then(|index| view.drafts.get(index)) {
                Some(draft) => {
                    let devices = choices(&state.devices, draft);
                    let index = view
                        .device
                        .as_deref()
                        .and_then(|chosen| {
                            devices
                                .iter()
                                .position(|(id, _, _)| id.eq_ignore_ascii_case(chosen))
                        })
                        .or_else(|| (!devices.is_empty()).then_some(0));
                    let row = index.and_then(|index| devices.get(index));
                    let level = row
                        .and_then(|(id, _, _)| {
                            draft
                                .levels
                                .iter()
                                .find(|(key, _)| key.eq_ignore_ascii_case(id))
                                .map(|(_, value)| value.clone())
                        })
                        .unwrap_or_default();
                    let online = row.is_some_and(|(_, _, online)| *online);
                    (
                        draft.name.clone(),
                        draft.enabled,
                        draft.uniform_level.clone(),
                        draft.system_theme,
                        devices,
                        index,
                        level,
                        online,
                    )
                }
                None => (
                    String::new(),
                    false,
                    String::new(),
                    None,
                    Vec::new(),
                    None,
                    String::new(),
                    false,
                ),
            };
        view.device = device.map(|index| devices[index].0.clone());
        (
            labels,
            active,
            name,
            enabled,
            uniform_level,
            system_theme,
            devices,
            device,
            level,
            online,
            view.loaded,
        )
    };
    let busy = state.pending.borrow().is_some();
    let presets_combo = control(hwnd, PRESETS);
    if selection_change.is_none() || !combo_matches(presets_combo, &labels) {
        fill_combo(presets_combo, labels.into_iter(), active);
    }
    if selection_change != Some(DISPLAYS) {
        fill_combo(
            control(hwnd, DISPLAYS),
            devices.iter().map(|(_, name, _)| name.clone()),
            device,
        );
    }
    set_text(control(hwnd, NAME), &name);
    set_text(control(hwnd, UNIFORM_LEVEL), &uniform_level);
    set_text(
        control(hwnd, DEVICE_ID),
        device
            .map(|index| devices[index].0.as_str())
            .unwrap_or_default(),
    );
    set_text(control(hwnd, LEVEL), &level);
    SendMessageW(
        control(hwnd, ENABLED),
        BM_SETCHECK,
        WPARAM(usize::from(enabled)),
        LPARAM(0),
    );
    let theme_index = SYSTEM_THEMES
        .iter()
        .position(|choice| *choice == system_theme)
        .unwrap_or_default();
    SendMessageW(
        control(hwnd, SYSTEM_THEME),
        CB_SETCURSEL,
        WPARAM(theme_index),
        LPARAM(0),
    );
    set_text(
        control(hwnd, NEW),
        if loaded {
            t("新建", "New")
        } else {
            t("重新读取", "Reload")
        },
    );
    for (id, available) in [
        (PRESETS, active.is_some()),
        (NEW, true),
        (NAME, active.is_some()),
        (ENABLED, active.is_some()),
        (SYSTEM_THEME, active.is_some()),
        (UNIFORM_LEVEL, active.is_some()),
        (DISPLAYS, device.is_some()),
        (DEVICE_ID, device.is_some()),
        (LEVEL, online),
        (REMOVE, active.is_some()),
        (IDOK.0, active.is_some()),
        (IDCANCEL.0, true),
    ] {
        let _ = EnableWindow(control(hwnd, id), available && !busy);
    }
    state.rendering.set(false);
}

unsafe fn capture(hwnd: HWND, state: &Editor) {
    let name = text(control(hwnd, NAME));
    let enabled = SendMessageW(control(hwnd, ENABLED), BM_GETCHECK, WPARAM(0), LPARAM(0)).0 != 0;
    let uniform_level = text(control(hwnd, UNIFORM_LEVEL));
    let system_theme = combo_selection(hwnd, SYSTEM_THEME)
        .and_then(|index| SYSTEM_THEMES.get(index))
        .copied()
        .flatten();
    let level = text(control(hwnd, LEVEL));
    let mut view = state.view.borrow_mut();
    let device = view.device.clone().and_then(|id| {
        state
            .devices
            .iter()
            .find(|(online, _)| online.eq_ignore_ascii_case(&id))
            .map(|(online, _)| online.clone())
    });
    if let Some(index) = view.selected {
        let draft = &mut view.drafts[index];
        draft.name = name;
        draft.enabled = enabled;
        draft.uniform_level = uniform_level;
        draft.system_theme = system_theme;
        if let Some(id) = device {
            let stale_keys: Vec<_> = draft
                .levels
                .keys()
                .filter(|key| key.eq_ignore_ascii_case(&id) && *key != &id)
                .cloned()
                .collect();
            for stale in stale_keys {
                draft.levels.remove(&stale);
            }
            draft.levels.insert(id, level);
        }
    }
}

unsafe fn new_preset(hwnd: HWND, state: &Editor) {
    if !state.view.borrow().loaded {
        start(hwnd, state, Edit::Load, preset::load, "正在读取亮度预设…");
        return;
    }
    capture(hwnd, state);
    let mut view = state.view.borrow_mut();
    let index = view.drafts.len();
    if index >= 64 {
        drop(view);
        status(hwnd, "亮度预设最多保存 64 个。");
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let prefix = format!("preset-{}-{now}", std::process::id());
    let id = (0..)
        .map(|suffix| format!("{prefix}-{suffix}"))
        .find(|id| view.drafts.iter().all(|draft| draft.id != *id))
        .expect("at most 64 presets");
    view.drafts.push(Draft {
        id,
        name: format!("新预设 {}", index + 1),
        enabled: true,
        uniform_level: String::new(),
        levels: BTreeMap::new(),
        system_theme: None,
    });
    view.selected = Some(index);
    view.device = None;
    drop(view);
    render(hwnd, state, None);
    status(
        hwnd,
        if state.devices.is_empty() {
            "暂无可调光显示器，可仅设置 Windows 模式。"
        } else {
            "可设置各屏亮度、Windows 模式，或同时设置两项。"
        },
    );
    let _ = SetFocus(control(hwnd, NAME));
}

unsafe fn save_or_delete(hwnd: HWND, state: &Editor, remove: bool) {
    capture(hwnd, state);
    let mut view = state.view.borrow_mut();
    let Some(index) = view.selected else {
        return;
    };
    let draft = &view.drafts[index];
    let expected = view.saved.clone();
    let mut records = expected.clone();
    let original = records.iter().position(|record| record.id == draft.id);
    if remove {
        if let Some(original) = original {
            records.remove(original);
        } else {
            view.drafts.remove(index);
            view.selected = index
                .checked_sub(1)
                .or_else(|| (!view.drafts.is_empty()).then_some(0));
            view.device = None;
            drop(view);
            render(hwnd, state, None);
            status(hwnd, "已丢弃预设草稿。");
            return;
        }
    } else {
        let record = match draft.preset() {
            Ok(record) => record,
            Err(error) => {
                drop(view);
                status(hwnd, &error);
                return;
            }
        };
        if let Some(original) = original {
            records[original] = record;
        } else {
            records.push(record);
        }
    }
    drop(view);
    if remove
        && (MessageBoxW(
            hwnd,
            w!("删除所选预设？引用此预设的定时规则将无法应用它。"),
            w!("删除亮度预设"),
            MB_YESNO | MB_DEFBUTTON2,
        ) != IDYES
            || state.closing.get())
    {
        return;
    }
    if let Err(error) = preset::validate_presets(&records) {
        status(hwnd, &error);
        return;
    }
    let (edit, message) = if remove {
        (Edit::Delete(index), "正在删除亮度预设…")
    } else {
        (Edit::Save(index), "正在保存亮度预设…")
    };
    start(
        hwnd,
        state,
        edit,
        move |dir| {
            if preset::load(dir)? != expected {
                return Err("预设已被其他操作更新。请关闭并重新打开后再编辑。".into());
            }
            preset::save(dir, &records).map(|()| records)
        },
        message,
    );
}

unsafe fn start(
    hwnd: HWND,
    state: &Editor,
    edit: Edit,
    job: impl FnOnce(&Path) -> Result<Vec<BrightnessPreset>, String> + Send + 'static,
    message: &str,
) {
    if SetTimer(hwnd, TIMER_IO, 40, None) == 0 {
        render(hwnd, state, None);
        status(hwnd, "无法等待预设操作，请重试。");
        return;
    }
    let dir = state.dir.clone();
    let (send, result) = mpsc::channel();
    if let Err(error) = thread::Builder::new()
        .name("brightness-presets".into())
        .spawn(move || {
            let _ = send.send(job(&dir));
        })
    {
        let _ = KillTimer(hwnd, TIMER_IO);
        render(hwnd, state, None);
        status(hwnd, &format!("无法启动预设操作：{error}"));
        return;
    }
    state.pending.replace(Some(Pending { edit, result }));
    render(hwnd, state, None);
    status(hwnd, message);
}

unsafe fn complete(hwnd: HWND, state: &Editor) {
    let result = {
        let pending = state.pending.borrow();
        let Some(pending) = pending.as_ref() else {
            return;
        };
        match pending.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("预设操作线程已停止".into()),
        }
    };
    let Some(pending) = state.pending.take() else {
        return;
    };
    let _ = KillTimer(hwnd, TIMER_IO);
    let saved_change = result.is_ok() && !matches!(pending.edit, Edit::Load);
    let message = match result {
        Ok(saved) => {
            let mut view = state.view.borrow_mut();
            view.saved = saved;
            match pending.edit {
                Edit::Load => {
                    view.drafts = view.saved.iter().map(Draft::from).collect();
                    view.selected = (!view.drafts.is_empty()).then_some(0);
                    view.loaded = true;
                    if view.drafts.is_empty() {
                        "暂无亮度预设，可新建一项。"
                    } else {
                        ""
                    }
                }
                Edit::Save(index) => {
                    let id = &view.drafts[index].id;
                    if let Some(record) = view.saved.iter().find(|record| &record.id == id) {
                        view.drafts[index] = Draft::from(record);
                    }
                    "亮度预设已保存。"
                }
                Edit::Delete(index) => {
                    view.drafts.remove(index);
                    view.selected = index
                        .checked_sub(1)
                        .or_else(|| (!view.drafts.is_empty()).then_some(0));
                    view.device = None;
                    "亮度预设已删除。"
                }
            }
            .to_owned()
        }
        Err(error) => format!("预设操作失败：{error}"),
    };
    if saved_change {
        let saved = state.view.borrow().saved.clone();
        app::brightness_presets_saved(hwnd, saved);
    }
    render(hwnd, state, None);
    status(hwnd, &message);
    if state.modal.get() && GetFocus().0.is_null() {
        let _ = SetFocus(control(hwnd, NEW));
    }
    app::finish_exit();
}

unsafe fn close(hwnd: HWND, state: &Editor) {
    if state.pending.borrow().is_some() || state.closing.replace(true) {
        return;
    }
    let restore = state.modal.replace(false);
    if restore && IsWindow(state.owner).as_bool() {
        let _ = EnableWindow(state.owner, true);
    }
    let _ = DestroyWindow(hwnd);
    if restore {
        editor_ui::restore_owner(state.owner, state.focus, true);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        let state = &*create.lpCreateParams.cast::<Rc<Editor>>();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(state.clone()) as isize);
        return LRESULT(1);
    }
    if msg == WM_NCDESTROY {
        let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Editor;
        if !ptr.is_null() {
            let state = Rc::from_raw(ptr);
            state.closing.set(true);
            let _ = KillTimer(hwnd, TIMER_IO);
            app::preset_editor_closed(hwnd);
            if state.modal.replace(false) {
                editor_ui::restore_owner(state.owner, state.focus, true);
            }
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(state) = editor(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_COMMAND
            if !state.closing.get()
                && !state.rendering.get()
                && state.pending.borrow().is_none() =>
        {
            let id = (wparam.0 & 0xffff) as i32;
            let notification = (wparam.0 >> 16) as u32;
            match (id, notification) {
                (PRESETS, CBN_SELCHANGE) => {
                    capture(hwnd, &state);
                    let selected = combo_selection(hwnd, PRESETS);
                    let mut view = state.view.borrow_mut();
                    view.selected = selected.filter(|index| *index < view.drafts.len());
                    view.device = None;
                    drop(view);
                    render(hwnd, &state, Some(PRESETS));
                    status(hwnd, "");
                }
                (DISPLAYS, CBN_SELCHANGE) => {
                    capture(hwnd, &state);
                    let index = combo_selection(hwnd, DISPLAYS);
                    let mut view = state.view.borrow_mut();
                    view.device = view
                        .selected
                        .and_then(|selected| {
                            index.and_then(|index| {
                                choices(&state.devices, &view.drafts[selected])
                                    .into_iter()
                                    .nth(index)
                            })
                        })
                        .map(|(id, _, _)| id);
                    drop(view);
                    render(hwnd, &state, Some(DISPLAYS));
                }
                (NEW, BN_CLICKED) => new_preset(hwnd, &state),
                (REMOVE, BN_CLICKED) => save_or_delete(hwnd, &state, true),
                (id, BN_CLICKED) if id == IDOK.0 => save_or_delete(hwnd, &state, false),
                (id, notification)
                    if id == IDCANCEL.0 && (notification == 0 || notification == BN_CLICKED) =>
                {
                    close(hwnd, &state)
                }
                _ => {}
            }
        }
        WM_TIMER if wparam.0 == TIMER_IO => complete(hwnd, &state),
        WM_DPICHANGED => {
            let dpi = (wparam.0 as u16 as u32).max(96);
            state.dpi.set(dpi);
            let old = state.font.replace(font(scale_px(14, dpi), 400));
            let old_title = state.title_font.replace(font(scale_px(20, dpi), 600));
            let old_sec = state.section_font.replace(font(scale_px(14, dpi), 600));
            let old_hint = state.hint_font.replace(font(scale_px(13, dpi), 400));
            for id in ALL_CONTROLS {
                let handle = match id {
                    LBL_TITLE => state.title_font.get(),
                    LBL_SUBTITLE | DEVICE_ID | LBL_UNIFORM_HINT | LBL_LEVEL_HINT | STATUS => {
                        state.hint_font.get()
                    }
                    _ => state.font.get(),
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
            layout(hwnd, &state);
        }
        WM_CLOSE => close(hwnd, &state),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let style = match id {
                    x if x == IDOK.0 => Some((ButtonKind::Primary, false)),
                    x if x == IDCANCEL.0 => Some((ButtonKind::Secondary, false)),
                    REMOVE => Some((ButtonKind::Danger, false)),
                    NEW => Some((ButtonKind::Secondary, true)),
                    ENABLED => Some((ButtonKind::Checkbox, true)),
                    _ => None,
                };
                if let Some((kind, on_card)) = style {
                    return editor_ui::custom_draw_button(
                        draw,
                        state.palette,
                        state.dpi.get(),
                        state.font.get(),
                        kind,
                        on_card,
                    );
                }
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let (cards, headers, divider_y) = card_geometry(client, state.dpi.get());
            editor_ui::paint_surface(
                hwnd,
                state.palette,
                state.dpi.get(),
                &cards,
                &headers,
                state.section_font.get(),
                Some(divider_y),
            );
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let muted = matches!(
                id,
                LBL_SUBTITLE | DEVICE_ID | LBL_UNIFORM_HINT | LBL_LEVEL_HINT | STATUS
            );
            SetTextColor(
                dc,
                if muted {
                    state.palette.secondary
                } else {
                    state.palette.ink
                },
            );
            let on_bg = msg == WM_CTLCOLORSTATIC && matches!(id, LBL_TITLE | LBL_SUBTITLE | STATUS);
            let (color, brush) = if on_bg {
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
    use super::*;

    #[test]
    fn changing_one_screen_keeps_an_offline_same_model_screen_and_accepts_zero() {
        let saved = BrightnessPreset {
            id: "work".into(),
            name: "工作".into(),
            enabled: true,
            values: BTreeMap::from([("ddc:full-id-1".into(), 60), ("ddc:full-id-2".into(), 42)]),
            uniform_level: None,
            system_theme: Some(SystemTheme::Light),
        };
        let mut draft = Draft::from(&saved);
        let devices = vec![("ddc:full-id-1".into(), "屏幕 1 · 同型号".into())];
        let rows = choices(&devices, &draft);
        assert_eq!((rows[0].0.as_str(), rows[0].2), ("ddc:full-id-1", true));
        assert_eq!((rows[1].0.as_str(), rows[1].2), ("ddc:full-id-2", false));
        draft.levels.insert(rows[0].0.clone(), "0".into());
        let changed = draft.preset().unwrap();
        assert_eq!(changed.id, saved.id);
        assert_eq!(changed.system_theme, saved.system_theme);
        assert_eq!(changed.values["ddc:full-id-1"], 0);
        assert_eq!(changed.values["ddc:full-id-2"], 42);
        draft.levels.insert(rows[0].0.clone(), String::new());
        assert_eq!(
            draft.preset().unwrap().values,
            BTreeMap::from([("ddc:full-id-2".into(), 42)])
        );
        draft.levels.insert(rows[0].0.clone(), "101".into());
        assert!(draft.preset().is_err());
    }

    #[test]
    fn preset_can_keep_all_brightness_unchanged_and_set_only_windows_mode() {
        let mut draft = Draft {
            id: "theme".into(),
            name: "主题".into(),
            enabled: true,
            uniform_level: String::new(),
            levels: BTreeMap::new(),
            system_theme: None,
        };
        assert!(draft.preset().is_err());
        draft.system_theme = Some(SystemTheme::Dark);
        let preset = draft.preset().unwrap();
        assert!(preset.is_available());
        assert!(preset.command().is_none());
        assert_eq!(preset.system_theme, Some(SystemTheme::Dark));
    }
}
