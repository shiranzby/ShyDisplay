use crate::{
    antialias::FluentIcon,
    app,
    editor_ui::{self, ButtonKind, ListRow, SectionHeader},
    panel,
    theme::Palette,
    win::*,
};
use sog::{
    config::SystemTheme,
    i18n::{self, t, tr, Locale},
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
            Controls::{
                DRAWITEMSTRUCT, EM_SETLIMITTEXT, MEASUREITEMSTRUCT, NMCUSTOMDRAW, NMHDR,
                NM_CUSTOMDRAW,
            },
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
const LEVEL: i32 = 377;
const STATUS: i32 = 378;
const REMOVE: i32 = 379;
const SYSTEM_THEME: i32 = 380;
const LBL_NAME: i32 = 382;
const LBL_THEME: i32 = 383;
const LBL_DISPLAY: i32 = 384;
const LBL_LEVEL: i32 = 385;
const LBL_LEVEL_HINT: i32 = 386;
const LBL_TITLE: i32 = 387;
const LBL_SUBTITLE: i32 = 388;
const LBL_UNIFORM: i32 = 389;
const UNIFORM_LEVEL: i32 = 390;
const LBL_UNIFORM_PCT: i32 = 391;
const READ_CURRENT: i32 = 392;
const LBL_OVERRIDES: i32 = 393;

const ALL_CONTROLS: [i32; 21] = [
    LBL_TITLE,
    LBL_SUBTITLE,
    LBL_NAME,
    LBL_THEME,
    LBL_UNIFORM,
    UNIFORM_LEVEL,
    LBL_UNIFORM_PCT,
    READ_CURRENT,
    LBL_DISPLAY,
    LBL_LEVEL,
    LBL_LEVEL_HINT,
    LBL_OVERRIDES,
    PRESETS,
    NEW,
    REMOVE,
    NAME,
    ENABLED,
    SYSTEM_THEME,
    DISPLAYS,
    LEVEL,
    STATUS,
];
const SYSTEM_THEMES: [Option<SystemTheme>; 3] =
    [None, Some(SystemTheme::Light), Some(SystemTheme::Dark)];
const TIMER_IO: usize = 1;
const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;
const COMBO: WINDOW_STYLE = WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0);
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x80); // SS_NOPREFIX
const STATIC_CENTER: WINDOW_STYLE = WINDOW_STYLE(0x280); // SS_CENTERIMAGE | SS_NOPREFIX
const STATIC_STATUS: WINDOW_STYLE = WINDOW_STYLE(0x4280); // SS_ENDELLIPSIS | SS_CENTERIMAGE | SS_NOPREFIX
const LIST_STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_TABSTOP.0
        | WS_VSCROLL.0
        | LBS_OWNERDRAWFIXED as u32
        | LBS_HASSTRINGS as u32
        | LBS_NOTIFY as u32
        | LBS_NOINTEGRALHEIGHT as u32,
);
const WINDOW_STYLE_FLAGS: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const WINDOW_EX_FLAGS: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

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
                .ok_or_else(|| {
                    t(
                        "全部屏幕亮度须为 0–100。",
                        "All-display brightness must be between 0 and 100.",
                    )
                    .to_string()
                })?;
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
                .ok_or_else(|| {
                    if i18n::current() == Locale::En {
                        format!("Display brightness must be 0–100. Check {id}.")
                    } else {
                        format!("显示器亮度须为 0–100。请检查 {id}")
                    }
                })?;
            values.insert(id.clone(), level);
        }
        if self.enabled
            && uniform_level.is_none()
            && values.is_empty()
            && self.system_theme.is_none()
        {
            return Err(t(
                "请设置全部屏幕亮度、逐屏亮度，或选择 Windows 外观。",
                "Set an all-display level, a per-display level, or a Windows mode.",
            )
            .into());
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

fn system_theme_choice_label(theme: Option<SystemTheme>, locale: Locale) -> &'static str {
    match theme {
        None => tr(locale, "保持当前", "Keep current"),
        Some(SystemTheme::Light) => tr(locale, "浅色模式", "Light mode"),
        Some(SystemTheme::Dark) => tr(locale, "深色模式", "Dark mode"),
    }
}

fn preset_row_summary(draft: &Draft, locale: Locale) -> String {
    let mut parts = Vec::new();
    let uniform = draft.uniform_level.trim();
    let override_count = draft
        .levels
        .values()
        .filter(|value| !value.trim().is_empty())
        .count();
    if !uniform.is_empty() {
        parts.push(match locale {
            Locale::Zh => format!("全部 {uniform}%"),
            Locale::En => format!("All {uniform}%"),
        });
    }
    if override_count > 0 {
        if uniform.is_empty() && override_count == 1 {
            if let Some(level) = draft.levels.values().find(|value| !value.trim().is_empty()) {
                let level = level.trim();
                parts.push(match locale {
                    Locale::Zh => format!("1 屏独立 {level}%"),
                    Locale::En => format!("1 display · {level}%"),
                });
            }
        } else {
            parts.push(match locale {
                Locale::Zh => format!("{override_count} 屏独立"),
                Locale::En => format!("{override_count} custom"),
            });
        }
    }
    if let Some(theme) = draft.system_theme {
        let only = parts.is_empty();
        let label = match (theme, only, locale) {
            (SystemTheme::Light, true, Locale::Zh) => "仅 Windows 浅色",
            (SystemTheme::Dark, true, Locale::Zh) => "仅 Windows 深色",
            (SystemTheme::Light, false, Locale::Zh) => "浅色模式",
            (SystemTheme::Dark, false, Locale::Zh) => "深色模式",
            (SystemTheme::Light, true, Locale::En) => "Windows Light only",
            (SystemTheme::Dark, true, Locale::En) => "Windows Dark only",
            (SystemTheme::Light, false, Locale::En) => "Light mode",
            (SystemTheme::Dark, false, Locale::En) => "Dark mode",
        };
        parts.push(label.to_string());
    }
    if parts.is_empty() {
        tr(locale, "未配置目标", "No targets set").to_string()
    } else {
        parts.join(" · ")
    }
}

fn overrides_summary(
    draft: &Draft,
    devices: &[(String, String, Option<u32>)],
    locale: Locale,
) -> String {
    let mut entries = Vec::new();
    for (id, level) in &draft.levels {
        let level = level.trim();
        if level.is_empty() {
            continue;
        }
        let label = devices
            .iter()
            .find(|(online_id, _, _)| online_id.eq_ignore_ascii_case(id))
            .map(|(_, friendly, _)| friendly.as_str())
            .unwrap_or_else(|| id.rsplit('\\').next().unwrap_or(id));
        entries.push(format!("{label} {level}%"));
    }
    if entries.is_empty() {
        tr(
            locale,
            "未单独覆盖，将使用全部屏幕亮度。",
            "No per-display overrides; using the all-display level.",
        )
        .to_string()
    } else {
        match locale {
            Locale::Zh => format!("已单独配置：{}", entries.join(" · ")),
            Locale::En => format!("Overrides: {}", entries.join(" · ")),
        }
    }
}

fn build_all_presets(drafts: &[Draft]) -> Result<Vec<BrightnessPreset>, (usize, String)> {
    let mut records = Vec::with_capacity(drafts.len());
    for (index, draft) in drafts.iter().enumerate() {
        let record = draft.preset().map_err(|err| (index, err))?;
        records.push(record);
    }
    Ok(records)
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
    devices: Vec<(String, String, Option<u32>)>,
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
    editor_ui::scale(value, dpi)
}

pub(crate) unsafe fn show(
    owner: HWND,
    dir: PathBuf,
    devices: Vec<(String, String, Option<u32>)>,
    palette: Palette,
    test: bool,
) -> Result<HWND, String> {
    let mut ids = BTreeSet::new();
    if devices
        .iter()
        .any(|(id, _, _)| id.is_empty() || !ids.insert(id.to_ascii_lowercase()))
    {
        return Err(t(
            "可调光显示器身份有误，请刷新显示器后重试。",
            "Invalid display identities. Refresh displays and try again.",
        )
        .into());
    }
    let work = match panel::test_workarea(test)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let scale = |value| scale_px(value, dpi);
    let (width, height) = fit_window_size(
        (scale(740), scale(520)),
        (scale(600), scale(460)),
        work,
        WINDOW_STYLE_FLAGS,
        WINDOW_EX_FLAGS,
        dpi,
    )
    .ok_or_else(|| {
        t(
            "当前显示区域过小，无法打开亮度预设。",
            "Display work area is too small to open Brightness Presets.",
        )
    })?;
    register("SOGRustPresetEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        dir,
        devices,
        palette,
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        control_brush: CreateSolidBrush(editor_ui::edit_bg(palette)),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(palette)),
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
        WINDOW_EX_FLAGS,
        w!("SOGRustPresetEditor"),
        PCWSTR(wide(t("管理亮度预设", "Brightness Presets")).as_ptr()),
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
        Err(t(
            "亮度预设窗口已关闭。",
            "Brightness Presets window was closed.",
        )
        .into())
    } else {
        Ok(hwnd)
    }
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [SectionHeader<'static>; 2], i32) {
    let s = |v| scale_px(v, dpi);
    let pad = s(20);
    let top = s(72);
    let footer_y = (client.bottom - s(58)).max(top + s(240));
    let card_h = (footer_y - s(14) - top).max(s(220));
    let avail_w = (client.right - pad * 2).max(s(400));
    let left_w = s(250).min((avail_w * 38 / 100).max(s(200)));
    let gap = s(14);
    let left_card = rect(pad, top, left_w, card_h);
    let right_x = left_card.right + gap;
    let right_w = (client.right - pad - right_x).max(s(240));
    let right_card = rect(right_x, top, right_w, card_h);
    let headers = [
        SectionHeader {
            area: rect(left_card.left + s(14), top + s(12), left_w - s(28), s(22)),
            title: t("预设列表", "Presets"),
            icon: Some(FluentIcon::PictureSliders),
        },
        SectionHeader {
            area: rect(right_card.left + s(16), top + s(12), right_w - s(32), s(22)),
            title: t("预设详情", "Preset details"),
            icon: Some(FluentIcon::Display),
        },
    ];
    ([left_card, right_card], headers, footer_y)
}

unsafe fn layout(hwnd: HWND, state: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
        return;
    }
    let dpi = state.dpi.get();
    let s = |value| scale_px(value, dpi);
    let pad = s(20);
    let ([left_card, right_card], _, footer_y) = card_geometry(client, dpi);

    // Left card: owner-drawn presets list + bottom New/Delete toolbar
    let l_inner = s(12);
    let l_x = left_card.left + l_inner;
    let l_w = (left_card.right - left_card.left - l_inner * 2).max(1);
    let tool_h = s(32);
    let tool_y = left_card.bottom - s(12) - tool_h;
    let list_top = left_card.top + s(40);
    let list_h = (tool_y - s(10) - list_top).max(s(64));
    let btn_gap = s(8);
    let half_w = (l_w - btn_gap) / 2;

    // Right card: 5 tidy form rows + overrides summary
    let r_left = right_card.left + s(16);
    let r_right = right_card.right - s(16);
    let label_w = s(96).min(((r_right - r_left) * 28 / 100).max(s(82)));
    let field_x = r_left + label_w + s(10);
    let field_w = (r_right - field_x).max(s(140));
    let row_h = s(32);
    let row_step = s(44);
    let y0 = right_card.top + s(44);
    let r1 = y0;
    let r2 = y0 + row_step;
    let r3 = y0 + row_step * 2;
    let r4 = y0 + row_step * 3;
    let r5 = y0 + row_step * 4;
    let r6 = r5 + row_h + s(12);

    let check_w = s(72);
    let name_w = (field_w - check_w - s(10)).max(s(80));
    let num_w = s(64);
    let pct_w = s(20);
    let read_x = field_x + num_w + pct_w + s(8);
    let read_w = (r_right - read_x).clamp(s(92), s(148));
    let level_hint_x = field_x + num_w + s(8);
    let level_hint_w = (r_right - level_hint_x).max(1);
    let overrides_h = (right_card.bottom - s(12) - r6).max(s(32));

    // Tinted footer bar: status on left, Save + Close on right
    let btn_h = s(34);
    let btn_w = s(104);
    let footer_btn_y = footer_y + ((client.bottom - footer_y - btn_h) / 2).max(s(10));
    let right_edge = client.right - pad;
    let close_x = right_edge - btn_w;
    let save_x = close_x - s(10) - btn_w;
    let status_w = (save_x - s(14) - pad).max(1);

    for (id, area) in [
        (
            LBL_TITLE,
            rect(pad, s(12), (client.right - pad * 2).max(1), s(28)),
        ),
        (
            LBL_SUBTITLE,
            rect(pad, s(42), (client.right - pad * 2).max(1), s(20)),
        ),
        (PRESETS, rect(l_x, list_top, l_w, list_h)),
        (NEW, rect(l_x, tool_y, half_w.max(1), tool_h)),
        (
            REMOVE,
            rect(
                l_x + half_w + btn_gap,
                tool_y,
                (l_w - half_w - btn_gap).max(1),
                tool_h,
            ),
        ),
        (LBL_NAME, rect(r_left, r1, label_w, row_h)),
        (NAME, rect(field_x, r1, name_w, row_h)),
        (ENABLED, rect(r_right - check_w, r1, check_w, row_h)),
        (LBL_THEME, rect(r_left, r2, label_w, row_h)),
        (SYSTEM_THEME, rect(field_x, r2, field_w, s(160))),
        (LBL_UNIFORM, rect(r_left, r3, label_w, row_h)),
        (UNIFORM_LEVEL, rect(field_x, r3, num_w, row_h)),
        (
            LBL_UNIFORM_PCT,
            rect(field_x + num_w + s(4), r3, pct_w, row_h),
        ),
        (READ_CURRENT, rect(read_x, r3, read_w, row_h)),
        (LBL_DISPLAY, rect(r_left, r4, label_w, row_h)),
        (DISPLAYS, rect(field_x, r4, field_w, s(200))),
        (LBL_LEVEL, rect(r_left, r5, label_w, row_h)),
        (LEVEL, rect(field_x, r5, num_w, row_h)),
        (LBL_LEVEL_HINT, rect(level_hint_x, r5, level_hint_w, row_h)),
        (
            LBL_OVERRIDES,
            rect(r_left, r6, (r_right - r_left).max(1), overrides_h),
        ),
        (STATUS, rect(pad, footer_btn_y, status_w, btn_h)),
        (IDOK.0, rect(save_x, footer_btn_y, btn_w, btn_h)),
        (IDCANCEL.0, rect(close_x, footer_btn_y, btn_w, btn_h)),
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

    let list = control(hwnd, PRESETS);
    SendMessageW(list, LB_SETITEMHEIGHT, WPARAM(0), LPARAM(s(46) as isize));
    editor_ui::style_listbox(list, state.palette, dpi, true);
    editor_ui::set_listbox_empty_text(
        list,
        t(
            "暂无预设\n点击下方“新建”添加",
            "No presets yet\nClick New below to add one",
        ),
        state.hint_font.get(),
    );
    for combo_id in [SYSTEM_THEME, DISPLAYS] {
        let combo = control(hwnd, combo_id);
        editor_ui::style_combo(combo, state.palette);
        editor_ui::set_combo_height(combo, row_h);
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
        RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(hwnd: HWND, state: &Editor) -> Result<(), String> {
    let zero = rect(0, 0, 1, 1);
    let locale = i18n::current();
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
            "保存逐屏目标亮度与 Windows 外观，供托盘菜单与自动化规则一键应用。",
            "Save per-display brightness targets and Windows appearance for quick switching.",
        ),
        STATIC_LITERAL,
    )?;
    SendMessageW(
        subtitle,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    add(PRESETS, w!("LISTBOX"), "", LIST_STYLE)?;
    add(NEW, w!("BUTTON"), t("新建", "New"), WS_TABSTOP)?;
    add(REMOVE, w!("BUTTON"), t("删除", "Delete"), WS_TABSTOP)?;

    for (id, label_text) in [
        (LBL_NAME, t("预设名称", "Preset name")),
        (LBL_THEME, t("Windows 外观", "Windows mode")),
        (LBL_UNIFORM, t("全部屏幕亮度", "All displays")),
        (LBL_DISPLAY, t("单独指定屏幕", "Per-display")),
        (LBL_LEVEL, t("此屏目标亮度", "Display level")),
    ] {
        add(id, w!("STATIC"), label_text, STATIC_CENTER)?;
    }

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
        t("启用", "On"),
        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
    )?;
    let system_theme = add(SYSTEM_THEME, w!("COMBOBOX"), "", COMBO)?;
    fill_combo(
        system_theme,
        SYSTEM_THEMES
            .into_iter()
            .map(|theme| system_theme_choice_label(theme, locale).into()),
        Some(0),
    );
    let uniform_level = add(
        UNIFORM_LEVEL,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32),
    )?;
    SendMessageW(uniform_level, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    let uniform_pct = add(LBL_UNIFORM_PCT, w!("STATIC"), "%", STATIC_CENTER)?;
    SendMessageW(
        uniform_pct,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    add(
        READ_CURRENT,
        w!("BUTTON"),
        t("读取当前亮度", "Read current"),
        WS_TABSTOP,
    )?;
    add(DISPLAYS, w!("COMBOBOX"), "", COMBO)?;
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
        t("%，留空跟随全部屏幕", "%, blank uses all-display"),
        STATIC_CENTER,
    )?;
    SendMessageW(
        level_hint,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    let overrides = add(LBL_OVERRIDES, w!("STATIC"), "", STATIC_LITERAL)?;
    SendMessageW(
        overrides,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    let status = add(STATUS, w!("STATIC"), "", STATIC_STATUS)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(state.hint_font.get().0 as usize),
        LPARAM(0),
    );
    add(
        IDOK.0,
        w!("BUTTON"),
        t("保存", "Save"),
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
    )?;
    add(IDCANCEL.0, w!("BUTTON"), t("关闭", "Close"), WS_TABSTOP)?;
    Ok(())
}

/// Use friendly labels for online displays and keep offline identities selectable.
fn choices(
    devices: &[(String, String, Option<u32>)],
    draft: &Draft,
) -> Vec<(String, String, bool)> {
    let offline_prefix = t("离线", "Offline");
    let mut rows: Vec<_> = devices
        .iter()
        .map(|(id, title, _)| (id.clone(), title.clone(), true))
        .collect();
    rows.extend(
        draft
            .levels
            .keys()
            .filter(|id| {
                !devices
                    .iter()
                    .any(|(online, _, _)| online.eq_ignore_ascii_case(id))
            })
            .map(|id| {
                let short = id.rsplit('\\').next().unwrap_or(id);
                (id.clone(), format!("{offline_prefix} · {short}"), false)
            }),
    );
    rows
}

unsafe fn combo_selection(hwnd: HWND, id: i32) -> Option<usize> {
    let index = SendMessageW(control(hwnd, id), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    usize::try_from(index).ok()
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

unsafe fn sync_listbox(list: HWND, count: usize, selected: Option<usize>, titles: &[String]) {
    let cur_count = SendMessageW(list, LB_GETCOUNT, WPARAM(0), LPARAM(0)).0;
    if cur_count < 0 || cur_count as usize != count {
        SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for title in titles {
            SendMessageW(
                list,
                LB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(title).as_ptr() as isize),
            );
        }
    }
    match selected {
        Some(index) => {
            SendMessageW(list, LB_SETCURSEL, WPARAM(index), LPARAM(0));
        }
        None => {
            SendMessageW(list, LB_SETCURSEL, WPARAM(usize::MAX), LPARAM(0));
        }
    }
    let _ = InvalidateRect(list, None, false);
}

unsafe fn render(hwnd: HWND, state: &Editor, selection_change: Option<i32>) {
    state.rendering.set(true);
    let _redraw = WindowRedrawBatch::new(hwnd);
    let locale = i18n::current();
    let (
        titles,
        active,
        name,
        enabled,
        uniform_level,
        system_theme,
        devices,
        device,
        level,
        online,
        overrides_text,
        loaded,
    ) = {
        let mut view = state.view.borrow_mut();
        let titles: Vec<String> = view
            .drafts
            .iter()
            .map(|draft| {
                if draft.name.trim().is_empty() {
                    tr(locale, "未命名预设", "Untitled").into()
                } else {
                    draft.name.clone()
                }
            })
            .collect();
        let active = view.selected;
        let (name, enabled, uniform_level, system_theme, devices, device, level, online, overrides) =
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
                    let overrides = overrides_summary(draft, &state.devices, locale);
                    (
                        draft.name.clone(),
                        draft.enabled,
                        draft.uniform_level.clone(),
                        draft.system_theme,
                        devices,
                        index,
                        level,
                        online,
                        overrides,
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
                    String::new(),
                ),
            };
        view.device = device.map(|index| devices[index].0.clone());
        (
            titles,
            active,
            name,
            enabled,
            uniform_level,
            system_theme,
            devices,
            device,
            level,
            online,
            overrides,
            view.loaded,
        )
    };
    let busy = state.pending.borrow().is_some();
    let list = control(hwnd, PRESETS);
    if selection_change != Some(PRESETS) {
        sync_listbox(list, titles.len(), active, &titles);
    } else {
        let _ = InvalidateRect(list, None, false);
    }
    if selection_change != Some(DISPLAYS) {
        fill_combo(
            control(hwnd, DISPLAYS),
            devices.iter().map(|(_, label, _)| label.clone()),
            device,
        );
    }
    set_text(control(hwnd, NAME), &name);
    set_text(control(hwnd, UNIFORM_LEVEL), &uniform_level);
    set_text(control(hwnd, LEVEL), &level);
    set_text(control(hwnd, LBL_OVERRIDES), &overrides_text);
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
    let has_live_reading = state.devices.iter().any(|(_, _, pct)| pct.is_some());
    for (id, available) in [
        (PRESETS, loaded),
        (NEW, true),
        (NAME, active.is_some()),
        (ENABLED, active.is_some()),
        (SYSTEM_THEME, active.is_some()),
        (UNIFORM_LEVEL, active.is_some()),
        (READ_CURRENT, active.is_some() && has_live_reading),
        (DISPLAYS, device.is_some()),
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
            .find(|(online, _, _)| online.eq_ignore_ascii_case(&id))
            .map(|(online, _, _)| online.clone())
    });
    if let Some(index) = view.selected {
        if let Some(draft) = view.drafts.get_mut(index) {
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
                if level.trim().is_empty() {
                    draft.levels.remove(&id);
                } else {
                    draft.levels.insert(id, level);
                }
            }
        }
    }
}

unsafe fn sync_live_row(hwnd: HWND, state: &Editor) {
    capture(hwnd, state);
    let summary = {
        let view = state.view.borrow();
        view.selected
            .and_then(|index| view.drafts.get(index))
            .map(|draft| overrides_summary(draft, &state.devices, i18n::current()))
            .unwrap_or_default()
    };
    set_text(control(hwnd, LBL_OVERRIDES), &summary);
    let _ = InvalidateRect(control(hwnd, PRESETS), None, false);
}

unsafe fn read_current_brightness(hwnd: HWND, state: &Editor) {
    capture(hwnd, state);
    let mut applied = 0usize;
    {
        let mut view = state.view.borrow_mut();
        let Some(index) = view.selected else {
            return;
        };
        let Some(draft) = view.drafts.get_mut(index) else {
            return;
        };
        for (id, _, pct) in &state.devices {
            if let Some(percent) = pct {
                let stale: Vec<_> = draft
                    .levels
                    .keys()
                    .filter(|key| key.eq_ignore_ascii_case(id) && *key != id)
                    .cloned()
                    .collect();
                for key in stale {
                    draft.levels.remove(&key);
                }
                draft.levels.insert(id.clone(), percent.to_string());
                applied += 1;
            }
        }
    }
    if applied == 0 {
        status(
            hwnd,
            t(
                "暂无已确认的当前亮度，请先刷新显示器亮度。",
                "No confirmed brightness readings yet. Refresh displays first.",
            ),
        );
        return;
    }
    render(hwnd, state, None);
    let msg = match i18n::current() {
        Locale::Zh => format!("已读取 {applied} 块屏幕的当前亮度，点击“保存”应用。"),
        Locale::En => format!("Captured current brightness for {applied} display(s). Click Save."),
    };
    status(hwnd, &msg);
}

unsafe fn new_preset(hwnd: HWND, state: &Editor) {
    if !state.view.borrow().loaded {
        start(
            hwnd,
            state,
            Edit::Load,
            preset::load,
            t("正在读取亮度预设…", "Loading presets…"),
        );
        return;
    }
    capture(hwnd, state);
    let mut view = state.view.borrow_mut();
    let index = view.drafts.len();
    if index >= 64 {
        drop(view);
        status(
            hwnd,
            t(
                "亮度预设最多保存 64 个。",
                "At most 64 brightness presets can be saved.",
            ),
        );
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
    let default_name = match i18n::current() {
        Locale::Zh => format!("新预设 {}", index + 1),
        Locale::En => format!("Preset {}", index + 1),
    };
    view.drafts.push(Draft {
        id,
        name: default_name,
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
            t(
                "暂无可调光显示器，可仅设置 Windows 外观。",
                "No dimmable displays detected. You can still set Windows mode.",
            )
        } else {
            t(
                "已新建预设草稿，请设置目标亮度或外观后点击“保存”。",
                "Created preset draft. Set brightness or Windows mode, then click Save.",
            )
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
    let expected = view.saved.clone();
    let records = if remove {
        let draft_id = view.drafts[index].id.clone();
        let mut records = expected.clone();
        if let Some(original) = records.iter().position(|record| record.id == draft_id) {
            records.remove(original);
            records
        } else {
            view.drafts.remove(index);
            view.selected = index
                .checked_sub(1)
                .or_else(|| (!view.drafts.is_empty()).then_some(0));
            view.device = None;
            drop(view);
            render(hwnd, state, None);
            status(hwnd, t("已丢弃预设草稿。", "Discarded preset draft."));
            return;
        }
    } else {
        match build_all_presets(&view.drafts) {
            Ok(records) => records,
            Err((bad_index, error)) => {
                let failing_name = view.drafts[bad_index].name.trim().to_string();
                view.selected = Some(bad_index);
                view.device = None;
                drop(view);
                render(hwnd, state, None);
                let msg = if bad_index != index && !failing_name.is_empty() {
                    format!("{failing_name}：{error}")
                } else {
                    error
                };
                status(hwnd, &msg);
                return;
            }
        }
    };
    drop(view);
    if remove {
        let prompt = wide(t(
            "删除所选预设？引用此预设的定时规则将无法应用它。",
            "Delete the selected preset? Rules referencing it will no longer apply it.",
        ));
        let caption = wide(t("删除亮度预设", "Delete preset"));
        if MessageBoxW(
            hwnd,
            PCWSTR(prompt.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_YESNO | MB_DEFBUTTON2,
        ) != IDYES
            || state.closing.get()
        {
            return;
        }
    }
    if let Err(error) = preset::validate_presets(&records) {
        status(hwnd, &error);
        return;
    }
    let (edit, message) = if remove {
        (
            Edit::Delete(index),
            t("正在删除亮度预设…", "Deleting preset…"),
        )
    } else {
        (Edit::Save(index), t("正在保存亮度预设…", "Saving presets…"))
    };
    let conflict_msg = t(
        "预设已被其他操作更新。请关闭并重新打开后再编辑。",
        "Presets were modified externally. Reopen this dialog to edit.",
    )
    .to_string();
    start(
        hwnd,
        state,
        edit,
        move |dir| {
            if preset::load(dir)? != expected {
                return Err(conflict_msg);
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
        status(
            hwnd,
            t(
                "无法等待预设操作，请重试。",
                "Unable to schedule preset operation. Please retry.",
            ),
        );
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
        let msg = match i18n::current() {
            Locale::Zh => format!("无法启动预设操作：{error}"),
            Locale::En => format!("Failed to start preset task: {error}"),
        };
        status(hwnd, &msg);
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
            Err(mpsc::TryRecvError::Disconnected) => Err(t(
                "预设操作线程已停止",
                "Preset worker thread stopped unexpectedly.",
            )
            .into()),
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
                        t(
                            "暂无亮度预设，可点击“新建”创建。",
                            "No presets yet. Click New to create one.",
                        )
                    } else {
                        ""
                    }
                }
                Edit::Save(index) => {
                    view.drafts = view.saved.iter().map(Draft::from).collect();
                    view.selected = if view.drafts.is_empty() {
                        None
                    } else {
                        Some(index.min(view.drafts.len() - 1))
                    };
                    t("亮度预设已保存。", "Brightness presets saved.")
                }
                Edit::Delete(index) => {
                    if index < view.drafts.len() {
                        view.drafts.remove(index);
                    }
                    view.selected = index
                        .checked_sub(1)
                        .or_else(|| (!view.drafts.is_empty()).then_some(0));
                    view.device = None;
                    t("亮度预设已删除。", "Brightness preset deleted.")
                }
            }
            .to_owned()
        }
        Err(error) => match i18n::current() {
            Locale::Zh => format!("预设操作失败：{error}"),
            Locale::En => format!("Preset operation failed: {error}"),
        },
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
        WM_GETMINMAXINFO => {
            if lparam.0 != 0 {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let dpi = state.dpi.get();
                let (min_w, min_h) = window_outer_size(
                    scale_px(600, dpi),
                    scale_px(460, dpi),
                    WINDOW_STYLE_FLAGS,
                    WINDOW_EX_FLAGS,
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
        WM_MEASUREITEM => {
            if let Some(mi) = (lparam.0 as *mut MEASUREITEMSTRUCT).as_mut() {
                if mi.CtlID == PRESETS as u32 {
                    mi.itemHeight = scale_px(46, state.dpi.get()).max(34) as u32;
                    return LRESULT(1);
                }
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_DRAWITEM => {
            if let Some(draw) = (lparam.0 as *const DRAWITEMSTRUCT).as_ref() {
                if draw.CtlID == PRESETS as u32 && draw.itemID != u32::MAX {
                    let index = draw.itemID as usize;
                    let locale = i18n::current();
                    let row_data = {
                        let view = state.view.borrow();
                        view.drafts.get(index).map(|draft| {
                            let title = if draft.name.trim().is_empty() {
                                tr(locale, "未命名预设", "Untitled").to_string()
                            } else {
                                draft.name.clone()
                            };
                            let subtitle = preset_row_summary(draft, locale);
                            let badge = if draft.enabled {
                                (tr(locale, "启用", "On"), true)
                            } else {
                                (tr(locale, "停用", "Off"), false)
                            };
                            (title, subtitle, badge)
                        })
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
                            state.palette,
                            state.dpi.get(),
                            state.font.get(),
                            state.hint_font.get(),
                        );
                        return LRESULT(1);
                    }
                }
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        DM_GETDEFID => return LRESULT(((DC_HASDEFID << 16) | IDOK.0 as usize) as isize),
        WM_COMMAND
            if !state.closing.get()
                && !state.rendering.get()
                && state.pending.borrow().is_none() =>
        {
            let id = (wparam.0 & 0xffff) as i32;
            let notification = (wparam.0 >> 16) as u32;
            match (id, notification) {
                (PRESETS, LBN_SELCHANGE) => {
                    capture(hwnd, &state);
                    let sel =
                        SendMessageW(control(hwnd, PRESETS), LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    let selected = usize::try_from(sel).ok();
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
                (NAME | UNIFORM_LEVEL | LEVEL, EN_CHANGE)
                | (ENABLED, BN_CLICKED)
                | (SYSTEM_THEME, CBN_SELCHANGE) => {
                    sync_live_row(hwnd, &state);
                }
                (READ_CURRENT, BN_CLICKED) => read_current_brightness(hwnd, &state),
                (NEW, BN_CLICKED) => new_preset(hwnd, &state),
                (REMOVE, BN_CLICKED) => save_or_delete(hwnd, &state, true),
                (id, notification)
                    if id == IDOK.0 && (notification == 0 || notification == BN_CLICKED) =>
                {
                    save_or_delete(hwnd, &state, false)
                }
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
            for id in ALL_CONTROLS.into_iter().chain([IDOK.0, IDCANCEL.0]) {
                let handle = match id {
                    LBL_TITLE => state.title_font.get(),
                    LBL_SUBTITLE | LBL_UNIFORM_PCT | LBL_LEVEL_HINT | LBL_OVERRIDES | STATUS => {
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
                let footer_backdrop = editor_ui::footer_bg(state.palette);
                let style = match id {
                    x if x == IDOK.0 => Some((ButtonKind::Primary, false, footer_backdrop)),
                    x if x == IDCANCEL.0 => Some((ButtonKind::Secondary, false, footer_backdrop)),
                    REMOVE => Some((ButtonKind::Danger, true, state.palette.surface)),
                    NEW | READ_CURRENT => {
                        Some((ButtonKind::Secondary, true, state.palette.surface))
                    }
                    ENABLED => Some((ButtonKind::Checkbox, true, state.palette.surface)),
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
            let is_disabled_edit =
                matches!(id, NAME | UNIFORM_LEVEL | LEVEL) && !IsWindowEnabled(child).as_bool();
            let muted = matches!(
                id,
                LBL_SUBTITLE | LBL_UNIFORM_PCT | LBL_LEVEL_HINT | LBL_OVERRIDES | STATUS
            );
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
        let devices = vec![("ddc:full-id-1".into(), "屏幕 1 · 同型号".into(), Some(60))];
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

    #[test]
    fn preset_row_summary_and_save_all_drafts_preserve_multiple_edits() {
        let d1 = Draft {
            id: "night".into(),
            name: "夜间".into(),
            enabled: true,
            uniform_level: "20".into(),
            levels: BTreeMap::new(),
            system_theme: Some(SystemTheme::Dark),
        };
        let d2 = Draft {
            id: "work".into(),
            name: "工作".into(),
            enabled: true,
            uniform_level: String::new(),
            levels: BTreeMap::from([("wmi:1".into(), "45".into()), ("ddc:2".into(), "70".into())]),
            system_theme: None,
        };
        let d3 = Draft {
            id: "light".into(),
            name: "浅色".into(),
            enabled: true,
            uniform_level: String::new(),
            levels: BTreeMap::new(),
            system_theme: Some(SystemTheme::Light),
        };
        assert_eq!(preset_row_summary(&d1, Locale::Zh), "全部 20% · 深色模式");
        assert_eq!(preset_row_summary(&d2, Locale::Zh), "2 屏独立");
        assert_eq!(preset_row_summary(&d3, Locale::Zh), "仅 Windows 浅色");
        assert_eq!(preset_row_summary(&d3, Locale::En), "Windows Light only");

        let built = build_all_presets(&[d1, d2, d3]).unwrap();
        assert_eq!(built.len(), 3);
        assert_eq!(built[0].uniform_level, Some(20));
        assert_eq!(built[1].values["wmi:1"], 45);
        assert_eq!(built[2].system_theme, Some(SystemTheme::Light));
    }
}
