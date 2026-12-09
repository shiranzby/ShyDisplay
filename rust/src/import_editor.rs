//! Settings migration. The window owns the preview and explicit display bindings.
use crate::{
    antialias::FluentIcon,
    app,
    display_identify::windows_screen_number,
    editor_ui::{self, ButtonKind, SectionHeader},
    panel,
    theme::Palette,
    win::*,
};
use sog::{
    i18n::{self, tr, Locale},
    import::{ImportPreview, ImportSource},
    native::DisplayInfo,
};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    fmt::Write,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    rc::Rc,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Com::*,
        UI::{
            Controls::{SetWindowTheme, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            Shell::{
                FileOpenDialog, IFileOpenDialog, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST,
                FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::*,
        },
    },
};

const BROWSE: i32 = 401;
const SOURCE: i32 = 402;
const TARGET: i32 = 403;
const DETAILS: i32 = 404;
const PATH: i32 = 405;
const LOAD: i32 = 406;
const STATUS: i32 = 407;
const FILE_LABEL: i32 = 408;
const SOURCE_LABEL: i32 = 409;
const TARGET_LABEL: i32 = 410;
const NOTE: i32 = 411;
const PICKER_HINT: i32 = 412;
const IDENTIFY: i32 = 413;
const TITLE: i32 = 414;
const SUBTITLE: i32 = 415;
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const STATIC_ELLIPSIS: WINDOW_STYLE = WINDOW_STYLE(0x4080); // SS_ENDELLIPSIS | SS_NOPREFIX
const WINDOW_STYLE_FLAGS: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const WINDOW_EX_FLAGS: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

struct Screen {
    id: String,
    label: String,
}

struct Draft {
    source: ImportSource,
    displays: Vec<Screen>,
    targets: Vec<Option<usize>>,
    preview: Result<ImportPreview, String>,
}

struct Editor {
    owner: HWND,
    focus: HWND,
    locale: Locale,
    colors: Palette,
    background: HBRUSH,
    surface: HBRUSH,
    edit_brush: HBRUSH,
    dpi: Cell<u32>,
    title_font: Cell<HFONT>,
    section_font: Cell<HFONT>,
    font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    targets: Vec<Screen>,
    revision: u64,
    draft: RefCell<Option<Draft>>,
    notice: RefCell<String>,
    loading: Cell<bool>,
    applying: Cell<bool>,
    stale: Cell<bool>,
    activate: bool,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.edit_brush);
            let _ = DeleteObject(self.title_font.get());
            let _ = DeleteObject(self.section_font.get());
            let _ = DeleteObject(self.font.get());
            let _ = DeleteObject(self.hint_font.get());
        }
    }
}

unsafe fn state(hwnd: HWND) -> Option<Rc<Editor>> {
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

unsafe fn child(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id).unwrap_or_default()
}

fn scale(n: i32, dpi: u32) -> i32 {
    editor_ui::scale(n, dpi)
}

fn surface_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [RECT; 2], i32) {
    let s = |n: i32| scale(n, dpi);
    let pad = s(20);
    let footer_h = s(58);
    let footer_y = (client.bottom - footer_h).max(s(280));
    let w = (client.right - pad * 2).max(s(240));
    let top_card_y = s(72);
    let top_card_h = s(194);
    let card1 = rect(pad, top_card_y, w, top_card_h);
    let card2_y = card1.bottom + s(12);
    let card2_h = (footer_y - s(14) - card2_y).max(s(120));
    let card2 = rect(pad, card2_y, w, card2_h);
    let h1 = rect(
        card1.left + s(16),
        card1.top + s(12),
        (w - s(32)).max(1),
        s(22),
    );
    let h2 = rect(
        card2.left + s(16),
        card2.top + s(12),
        (w - s(32)).max(1),
        s(22),
    );
    ([card1, card2], [h1, h2], footer_y)
}

unsafe fn put(
    hwnd: HWND,
    id: i32,
    class: PCWSTR,
    style: WINDOW_STYLE,
    value: &str,
    font_handle: HFONT,
) -> Result<HWND, String> {
    let editor = state(hwnd).ok_or("导入窗口尚未初始化")?;
    let control = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(value).as_ptr()),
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
        control,
        WM_SETFONT,
        WPARAM(font_handle.0 as usize),
        LPARAM(0),
    );
    let theme = if editor.colors.dark {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };
    let _ = SetWindowTheme(control, theme, PCWSTR::null());
    Ok(control)
}

pub(crate) unsafe fn show(
    owner: HWND,
    displays: &[DisplayInfo],
    revision: u64,
    colors: Palette,
    test: bool,
) -> Result<HWND, String> {
    let locale = i18n::current();
    let mut rows: Vec<_> = displays.iter().collect();
    rows.sort_by_key(|display| windows_screen_number(&display.source).unwrap_or(u32::MAX));
    let mut targets: Vec<Screen> = Vec::new();
    for display in rows {
        let Some(id) = app::display_brightness_id(display) else {
            continue;
        };
        if targets.iter().any(|row| row.id == id) {
            continue;
        }
        let label = editor_ui::display_friendly_name(
            &display.name,
            &display.source,
            display.internal,
            None,
            locale,
        );
        targets.push(Screen { id, label });
    }
    let work = match panel::test_workarea(test)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let s = |n: i32| scale(n, dpi);
    let (width, height) = fit_window_size(
        (s(680), s(560)),
        (s(520), s(440)),
        work,
        WINDOW_STYLE_FLAGS,
        WINDOW_EX_FLAGS,
        dpi,
    )
    .ok_or_else(|| {
        tr(
            locale,
            "当前工作区域过小，无法显示导入预览",
            "Work area is too small for Import Preview.",
        )
        .to_string()
    })?;
    register("SOGRustTwinkleImport", Some(proc), HBRUSH::default())?;
    let editor = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        locale,
        colors,
        targets,
        revision,
        background: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        edit_brush: CreateSolidBrush(editor_ui::edit_bg(colors)),
        dpi: Cell::new(dpi),
        title_font: Cell::new(font(s(20), 600)),
        section_font: Cell::new(font(s(14), 600)),
        font: Cell::new(font(s(14), 400)),
        hint_font: Cell::new(font(s(12), 400)),
        draft: RefCell::new(None),
        notice: RefCell::new(String::new()),
        loading: Cell::new(false),
        applying: Cell::new(false),
        stale: Cell::new(false),
        activate: !test,
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let caption = wide(tr(locale, "导入 Twinkle Tray", "Import Twinkle Tray"));
    let hwnd = CreateWindowExW(
        WINDOW_EX_FLAGS,
        w!("SOGRustTwinkleImport"),
        PCWSTR(caption.as_ptr()),
        WINDOW_STYLE_FLAGS,
        work.left + (work.right - work.left - width) / 2,
        work.top + (work.bottom - work.top - height) / 2,
        width,
        height,
        owner,
        None,
        instance(),
        Some(std::ptr::from_ref(&editor).cast()),
    )
    .map_err(|error| error.to_string())?;
    let actual_dpi = GetDpiForWindow(hwnd).max(96);
    if actual_dpi != dpi {
        editor.dpi.set(actual_dpi);
        let old_t = editor.title_font.replace(font(scale(20, actual_dpi), 600));
        let old_s = editor
            .section_font
            .replace(font(scale(14, actual_dpi), 600));
        let old_b = editor.font.replace(font(scale(14, actual_dpi), 400));
        let old_h = editor.hint_font.replace(font(scale(12, actual_dpi), 400));
        for handle in [old_t, old_s, old_b, old_h] {
            let _ = DeleteObject(handle);
        }
    }
    editor_ui::apply_chrome(hwnd, colors);
    if let Err(error) = create_controls(hwnd, &editor) {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    layout(hwnd, &editor);
    reset_combo(
        hwnd,
        TARGET,
        std::iter::once(tr(locale, "未绑定", "Unbound"))
            .chain(editor.targets.iter().map(|row| row.label.as_str())),
    );
    render(hwnd);
    if !editor.closing.get() {
        editor.modal.set(true);
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(hwnd, if test { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !test {
            let _ = SetFocus(child(hwnd, PATH));
        }
    }
    if editor.closing.get() {
        Err(tr(locale, "导入窗口已关闭。", "Import dialog closed.").into())
    } else {
        Ok(hwnd)
    }
}

unsafe fn create_controls(hwnd: HWND, editor: &Editor) -> Result<(), String> {
    let locale = editor.locale;
    let body = editor.font.get();
    let title = editor.title_font.get();
    let hint = editor.hint_font.get();
    let edit = |style| WINDOW_STYLE(style as u32) | WS_TABSTOP;
    let combo = WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_VSCROLL | WS_TABSTOP;
    put(
        hwnd,
        TITLE,
        w!("STATIC"),
        STATIC_LITERAL,
        tr(
            locale,
            "导入 Twinkle Tray 配置",
            "Import Twinkle Tray Settings",
        ),
        title,
    )?;
    put(
        hwnd,
        SUBTITLE,
        w!("STATIC"),
        STATIC_ELLIPSIS,
        tr(
            locale,
            "预览原版配置并逐屏确认映射，导入前会自动备份当前配置。",
            "Preview settings and confirm display mappings; current config is backed up first.",
        ),
        hint,
    )?;
    put(
        hwnd,
        FILE_LABEL,
        w!("STATIC"),
        STATIC_LITERAL,
        tr(locale, "原版设置文件", "Twinkle Tray settings.json"),
        body,
    )?;
    put(hwnd, PATH, w!("EDIT"), edit(ES_AUTOHSCROLL), "", body)?;
    for (id, zh, en) in [(BROWSE, "浏览…", "Browse…"), (LOAD, "加载预览", "Load")] {
        put(hwnd, id, w!("BUTTON"), WS_TABSTOP, tr(locale, zh, en), body)?;
    }
    put(
        hwnd,
        PICKER_HINT,
        w!("STATIC"),
        STATIC_ELLIPSIS,
        tr(
            locale,
            "同目录中的 known-displays.json 会一并读取。",
            "known-displays.json in the same folder is read automatically.",
        ),
        hint,
    )?;
    put(
        hwnd,
        SOURCE_LABEL,
        w!("STATIC"),
        STATIC_LITERAL,
        tr(locale, "原版显示器", "Source display"),
        body,
    )?;
    put(
        hwnd,
        TARGET_LABEL,
        w!("STATIC"),
        STATIC_LITERAL,
        tr(locale, "对应的当前显示器", "Mapped current display"),
        body,
    )?;
    put(hwnd, SOURCE, w!("COMBOBOX"), combo, "", body)?;
    put(hwnd, TARGET, w!("COMBOBOX"), combo, "", body)?;
    put(hwnd, STATUS, w!("STATIC"), STATIC_ELLIPSIS, "", hint)?;
    put(
        hwnd,
        DETAILS,
        w!("EDIT"),
        edit(ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) | WS_VSCROLL,
        "",
        body,
    )?;
    put(
        hwnd,
        NOTE,
        w!("STATIC"),
        STATIC_ELLIPSIS,
        tr(
            locale,
            "备份已有配置后退出，下次打开时加载。自动化总开关保持原设置。",
            "Backs up current config and exits; loads on next launch. Automation toggle is preserved.",
        ),
        hint,
    )?;
    put(
        hwnd,
        IDENTIFY,
        w!("BUTTON"),
        WS_TABSTOP,
        tr(locale, "识别当前显示器", "Identify displays"),
        body,
    )?;
    put(
        hwnd,
        IDOK.0,
        w!("BUTTON"),
        WS_TABSTOP,
        tr(locale, "导入并退出", "Import & Exit"),
        body,
    )?;
    put(
        hwnd,
        IDCANCEL.0,
        w!("BUTTON"),
        WS_TABSTOP,
        tr(locale, "取消", "Cancel"),
        body,
    )?;
    Ok(())
}

unsafe fn layout(hwnd: HWND, editor: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let _redraw = WindowRedrawBatch::new(hwnd);
    let dpi = editor.dpi.get();
    let s = |n: i32| scale(n, dpi);
    let pad = s(20);
    let full_w = (client.right - pad * 2).max(s(200));
    let ([card1, card2], [h1, h2], footer_y) = surface_geometry(client, dpi);
    let cx = card1.left + s(16);
    let cw = (card1.right - card1.left - s(32)).max(s(160));
    let field_h = s(30);
    let gap = s(8);
    let browse_w = s(78);
    let load_w = s(88);
    let path_w = (cw - browse_w - load_w - gap * 2).max(s(100));
    let file_lbl_y = h1.bottom + s(8);
    let path_y = file_lbl_y + s(21);
    let hint_y = path_y + field_h + s(5);
    let map_lbl_y = hint_y + s(22);
    let map_combo_y = map_lbl_y + s(21);
    let half_w = ((cw - s(12)) / 2).max(s(80));
    let col2_x = cx + half_w + s(12);

    let status_y = h2.bottom + s(6);
    let note_h = s(20);
    let note_y = card2.bottom - s(10) - note_h;
    let details_y = status_y + s(22);
    let details_h = (note_y - s(6) - details_y).max(s(48));

    let btn_h = s(32);
    let btn_y = footer_y + (client.bottom - footer_y - btn_h) / 2;
    let id_w = s(142);
    let cancel_w = s(86);
    let ok_w = s(112);
    let cancel_x = client.right - pad - cancel_w;
    let ok_x = cancel_x - gap - ok_w;

    for (id, x, y, width, height) in [
        (TITLE, pad, s(12), full_w, s(28)),
        (SUBTITLE, pad, s(42), full_w, s(20)),
        (FILE_LABEL, cx, file_lbl_y, cw, s(18)),
        (PATH, cx, path_y, path_w, field_h),
        (BROWSE, cx + path_w + gap, path_y, browse_w, field_h),
        (
            LOAD,
            cx + path_w + gap + browse_w + gap,
            path_y,
            load_w,
            field_h,
        ),
        (PICKER_HINT, cx, hint_y, cw, s(18)),
        (SOURCE_LABEL, cx, map_lbl_y, half_w, s(18)),
        (
            TARGET_LABEL,
            col2_x,
            map_lbl_y,
            (cw - half_w - s(12)).max(s(80)),
            s(18),
        ),
        (SOURCE, cx, map_combo_y, half_w, s(200)),
        (
            TARGET,
            col2_x,
            map_combo_y,
            (cw - half_w - s(12)).max(s(80)),
            s(200),
        ),
        (STATUS, cx, status_y, cw, s(18)),
        (DETAILS, cx, details_y, cw, details_h),
        (NOTE, cx, note_y, cw, note_h),
        (IDENTIFY, pad, btn_y, id_w, btn_h),
        (IDOK.0, ok_x, btn_y, ok_w, btn_h),
        (IDCANCEL.0, cancel_x, btn_y, cancel_w, btn_h),
    ] {
        let _ = MoveWindow(child(hwnd, id), x, y, width.max(1), height.max(1), false);
    }
    editor_ui::style_edit(
        child(hwnd, PATH),
        editor.colors,
        dpi,
        editor.font.get(),
        true,
    );
    for combo_id in [SOURCE, TARGET] {
        let c = child(hwnd, combo_id);
        editor_ui::style_combo(c, editor.colors);
        editor_ui::set_combo_height(c, field_h);
    }
}

unsafe fn reset_combo<'a>(hwnd: HWND, id: i32, values: impl Iterator<Item = &'a str>) {
    let combo = child(hwnd, id);
    SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for value in values {
        SendMessageW(
            combo,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(value).as_ptr() as isize),
        );
    }
    SendMessageW(combo, CB_SETCURSEL, WPARAM(0), LPARAM(0));
}

unsafe fn selection(hwnd: HWND, id: i32) -> Option<usize> {
    usize::try_from(SendMessageW(child(hwnd, id), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0).ok()
}

fn describe(preview: &ImportPreview, draft: &Draft) -> String {
    let mut output = String::new();
    if let Some(path) = &preview.known_displays_path {
        let _ = writeln!(output, "显示器记录：{path}\n");
    }
    for (screen, row) in preview.displays.iter().zip(&draft.displays) {
        let _ = writeln!(output, "{}\n  原版身份：{}", row.label, screen.source_id);
        if let Some(id) = &screen.mapped_device_id {
            let _ = writeln!(output, "  当前身份：{id}");
        } else {
            let _ = writeln!(output, "  未绑定");
        }
        if let Some(name) = &screen.custom_name {
            let _ = writeln!(output, "  名称：{name}");
        }
        if let Some(order) = screen.order {
            let _ = writeln!(output, "  顺序：{order}");
        }
        if let Some(visible) = screen.tray_visibility() {
            let _ = writeln!(
                output,
                "  托盘滑块：{}",
                if visible { "显示" } else { "隐藏" }
            );
        }
        if let Some(calibration) = &screen.calibration {
            let points = calibration
                .configured_points()
                .iter()
                .map(|point| format!("{}→{}", point.input, point.output))
                .collect::<Vec<_>>()
                .join("、");
            let _ = writeln!(output, "  校准曲线：{points}");
        }
        if screen.skip_auto_reapply {
            let _ = writeln!(output, "  跳过唤醒、重连时的亮度重应用和空闲压暗");
        }
        if let Some(enabled) = screen.sdr_as_main_slider {
            let _ = writeln!(
                output,
                "  HDR 时使用 SDR 白级作为主亮度：{}",
                if enabled { "开启" } else { "关闭" }
            );
        }
    }
    for profile in &preview.profiles {
        let _ = writeln!(output, "预设与应用规则：{}", profile.name);
        for (id, value) in profile.presets.iter().flat_map(|preset| &preset.values) {
            let _ = writeln!(output, "  {id} · {value}%");
        }
    }
    for hotkey in &preview.hotkeys {
        let property = hotkey
            .target_property
            .map_or("亮度", |property| property.label());
        let _ = writeln!(
            output,
            "{property}热键：{} · {}",
            hotkey.accelerator, hotkey.action
        );
    }
    if !preview.adjustment_times.is_empty() {
        let _ = writeln!(output, "定时调光：{} 项", preview.adjustment_times.len());
    }
    let automation = &preview.automation;
    for (label, value) in [
        ("空闲压暗", automation.idle_enabled),
        ("全屏期间暂停压暗", automation.idle_pause_fullscreen),
        ("媒体播放时暂停压暗", automation.idle_pause_media),
        ("渐变定时亮度", automation.automation_interpolation_enabled),
        ("启动时恢复亮度", automation.restore_brightness_at_startup),
        ("唤醒时恢复亮度", automation.restore_brightness_on_resume),
        ("重连时恢复亮度", automation.restore_brightness_on_reconnect),
    ] {
        if let Some(enabled) = value {
            let _ = writeln!(output, "{label}：{}", if enabled { "开启" } else { "关闭" });
        }
    }
    if let Some(secs) = automation.idle_after_seconds {
        let _ = writeln!(output, "空闲压暗等待：{secs} 秒");
    }
    if let Some(ms) = automation.automation_transition_ms {
        let _ = writeln!(output, "亮度过渡时间：{ms} 毫秒");
    }
    for entry in &automation.notes {
        let _ = writeln!(output, "\n{entry}");
    }
    for entry in &preview.skipped {
        let _ = writeln!(output, "\n需处理：{entry}");
    }
    output
}

unsafe fn render(hwnd: HWND) {
    let Some(editor) = state(hwnd) else { return };
    let locale = editor.locale;
    let _redraw = WindowRedrawBatch::new(hwnd);
    let loading = editor.loading.get();
    let applying = editor.applying.get();
    let stale = editor.stale.get();
    let inactive = loading || applying || stale;
    let (status, mut details, has_displays, can_import) = {
        let draft = editor.draft.borrow();
        if stale {
            (
                tr(locale, "显示器连接已变化", "Display topology changed"),
                tr(
                    locale,
                    "请关闭此窗口，重新打开导入确认。",
                    "Close and reopen this dialog to refresh displays.",
                )
                .into(),
                false,
                false,
            )
        } else if loading {
            (
                tr(locale, "正在读取原版配置…", "Loading settings…"),
                String::new(),
                false,
                false,
            )
        } else if let Some(draft) = draft.as_ref() {
            let has_displays = !draft.displays.is_empty();
            match &draft.preview {
                Ok(preview) => {
                    let can_import = preview.safe_to_apply && preview.has_changes();
                    let status = if !preview.safe_to_apply {
                        tr(
                            locale,
                            "请处理未绑定或暂不能迁移的项目",
                            "Resolve unbound or unsupported items before importing",
                        )
                    } else if !preview.has_changes() {
                        tr(
                            locale,
                            "文件中没有需要迁移的设置",
                            "No migratable settings found in this file",
                        )
                    } else {
                        tr(locale, "已准备好导入", "Ready to import")
                    };
                    (status, describe(preview, draft), has_displays, can_import)
                }
                Err(error) => (
                    tr(locale, "请检查显示器绑定", "Check display mapping"),
                    error.clone(),
                    has_displays,
                    false,
                ),
            }
        } else {
            (
                tr(
                    locale,
                    "选择 Twinkle Tray 的 settings.json",
                    "Choose Twinkle Tray's settings.json",
                ),
                String::new(),
                false,
                false,
            )
        }
    };
    let notice = editor.notice.borrow().clone();
    if !notice.is_empty() {
        details = format!("{notice}\n\n{details}");
    }
    set_text(
        child(hwnd, STATUS),
        if applying {
            tr(
                locale,
                "正在完成恢复、备份并保存…",
                "Backing up and applying import…",
            )
        } else {
            status
        },
    );
    set_text(child(hwnd, DETAILS), &details.replace('\n', "\r\n"));
    for (id, enabled) in [
        (PATH, !inactive),
        (BROWSE, !inactive),
        (LOAD, !inactive),
        (SOURCE, !inactive && has_displays),
        (
            TARGET,
            !inactive && has_displays && !editor.targets.is_empty(),
        ),
        (IDENTIFY, !inactive && !editor.targets.is_empty()),
        (IDOK.0, !inactive && can_import),
        (IDCANCEL.0, !applying),
    ] {
        let _ = EnableWindow(child(hwnd, id), enabled);
    }
}

unsafe fn choose_file(owner: HWND, locale: Locale) -> windows::core::Result<Option<OsString>> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    let _apartment = if hr.is_ok() {
        Some(Apartment)
    } else if hr == RPC_E_CHANGED_MODE {
        None
    } else {
        hr.ok()?;
        None
    };
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    let title = wide(tr(
        locale,
        "选择 Twinkle Tray 设置文件",
        "Select Twinkle Tray Settings",
    ));
    dialog.SetTitle(PCWSTR(title.as_ptr()))?;
    dialog.SetDefaultExtension(w!("json"))?;
    dialog.SetOptions(
        dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_DONTADDTORECENT,
    )?;
    if let Err(error) = dialog.Show(owner) {
        return if error.code() == windows::core::HRESULT::from_win32(ERROR_CANCELLED.0) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let owned = OsString::from_wide(path.as_wide());
    CoTaskMemFree(Some(path.0.cast()));
    Ok(Some(owned))
}

fn trim_wide_whitespace(mut units: &[u16]) -> &[u16] {
    while let Some(&first) = units.first() {
        if char::from_u32(u32::from(first)).is_some_and(char::is_whitespace) {
            units = &units[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = units.last() {
        if char::from_u32(u32::from(last)).is_some_and(char::is_whitespace) {
            units = &units[..units.len() - 1];
        } else {
            break;
        }
    }
    units
}

unsafe fn load(hwnd: HWND, editor: &Editor) {
    let control = child(hwnd, PATH);
    let mut value = vec![0; GetWindowTextLengthW(control).max(0) as usize + 1];
    let count = GetWindowTextW(control, &mut value).max(0) as usize;
    let value = trim_wide_whitespace(&value[..count]);
    let value = value
        .strip_prefix(&[34])
        .and_then(|path| path.strip_suffix(&[34]))
        .map(trim_wide_whitespace)
        .unwrap_or(value);
    let path = PathBuf::from(OsString::from_wide(value));
    if editor.draft.borrow_mut().take().is_some() {
        reset_combo(hwnd, SOURCE, std::iter::empty());
    }
    editor.notice.borrow_mut().clear();
    if path.is_absolute() {
        match app::load_twinkle_import(hwnd, path) {
            Ok(()) => editor.loading.set(true),
            Err(error) => *editor.notice.borrow_mut() = error,
        }
    } else {
        *editor.notice.borrow_mut() = tr(
            editor.locale,
            "请选择原版设置文件，或粘贴该文件的完整路径。",
            "Select the settings file or paste its full path.",
        )
        .into();
    }
    render(hwnd);
}

pub(crate) unsafe fn loaded(hwnd: HWND, result: Result<(ImportSource, ImportPreview), String>) {
    let Some(editor) = state(hwnd) else { return };
    editor.loading.set(false);
    match result {
        Ok((source, preview)) => {
            let displays: Vec<_> = preview
                .displays
                .iter()
                .enumerate()
                .map(|(index, display)| {
                    let name = display
                        .custom_name
                        .as_deref()
                        .or(display.name.as_deref())
                        .filter(|name| !name.is_empty())
                        .unwrap_or(&display.source_id);
                    Screen {
                        id: display.source_id.clone(),
                        label: format!("{} · {name}", index + 1),
                    }
                })
                .collect();
            reset_combo(hwnd, SOURCE, displays.iter().map(|row| row.label.as_str()));
            SendMessageW(child(hwnd, TARGET), CB_SETCURSEL, WPARAM(0), LPARAM(0));
            *editor.draft.borrow_mut() = Some(Draft {
                source,
                targets: vec![None; displays.len()],
                displays,
                preview: Ok(preview),
            });
        }
        Err(error) => *editor.notice.borrow_mut() = error,
    }
    render(hwnd);
}

pub(crate) unsafe fn failed(hwnd: HWND, error: String) {
    if let Some(editor) = state(hwnd) {
        editor.applying.set(false);
        *editor.notice.borrow_mut() = error;
        render(hwnd);
    }
}

pub(crate) unsafe fn invalidate(hwnd: HWND) {
    if let Some(editor) = state(hwnd) {
        editor.stale.set(true);
        render(hwnd);
    }
}

unsafe fn select_target(hwnd: HWND, editor: &Editor) {
    let Some(index) = selection(hwnd, SOURCE) else {
        return;
    };
    let target = selection(hwnd, TARGET).and_then(|index| index.checked_sub(1));
    if let Some(draft) = editor.draft.borrow_mut().as_mut() {
        let Some(assigned) = draft.targets.get_mut(index) else {
            return;
        };
        *assigned = target.filter(|index| *index < editor.targets.len());
        let bindings: Vec<_> = draft
            .displays
            .iter()
            .zip(&draft.targets)
            .filter_map(|(screen, target)| {
                let target = editor.targets.get((*target)?)?;
                Some((screen.id.clone(), target.id.clone()))
            })
            .collect();
        draft.preview = draft.source.preview(&bindings);
    }
    editor.notice.borrow_mut().clear();
    render(hwnd);
}

unsafe fn close(hwnd: HWND, editor: &Editor) {
    if editor.applying.get() || editor.closing.replace(true) {
        return;
    }
    let restore = editor.modal.replace(false);
    if restore && IsWindow(editor.owner).as_bool() {
        let _ = EnableWindow(editor.owner, true);
    }
    let _ = DestroyWindow(hwnd);
    if restore {
        editor_ui::restore_owner(editor.owner, editor.focus, editor.activate);
    }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        let editor = &*create.lpCreateParams.cast::<Rc<Editor>>();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(editor.clone()) as isize);
        return LRESULT(1);
    }
    if message == WM_NCDESTROY {
        let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Editor;
        if !ptr.is_null() {
            let editor = Rc::from_raw(ptr);
            editor.closing.set(true);
            app::twinkle_import_closed(hwnd);
            if editor.modal.replace(false) {
                editor_ui::restore_owner(editor.owner, editor.focus, editor.activate);
            }
        }
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let Some(editor) = state(hwnd) else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_ERASEBKGND => return LRESULT(1),
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = editor.dpi.get();
            let (min_w, min_h) = window_outer_size(
                scale(520, dpi),
                scale(440, dpi),
                WINDOW_STYLE_FLAGS,
                WINDOW_EX_FLAGS,
                dpi,
            );
            info.ptMinTrackSize.x = min_w;
            info.ptMinTrackSize.y = min_h;
        }
        WM_SIZE => layout(hwnd, &editor),
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let dpi = editor.dpi.get();
            let (cards, header_rects, footer_y) = surface_geometry(client, dpi);
            let headers = [
                SectionHeader {
                    area: header_rects[0],
                    title: tr(
                        editor.locale,
                        "配置来源与屏幕映射",
                        "Source & Display Mapping",
                    ),
                    icon: Some(FluentIcon::Display),
                },
                SectionHeader {
                    area: header_rects[1],
                    title: tr(editor.locale, "迁移预览", "Migration Preview"),
                    icon: Some(FluentIcon::Settings),
                },
            ];
            editor_ui::paint_surface_ex(
                hwnd,
                editor.colors,
                dpi,
                &cards,
                &headers,
                editor.section_font.get(),
                Some(footer_y),
            );
        }
        WM_NOTIFY => {
            if lparam.0 != 0 {
                let hdr = &*(lparam.0 as *const NMHDR);
                if hdr.code == NM_CUSTOMDRAW {
                    let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                    let id = hdr.idFrom as i32;
                    let (kind, on_card, backdrop) = match id {
                        BROWSE | LOAD => (ButtonKind::Secondary, true, editor.colors.surface),
                        IDENTIFY => (
                            ButtonKind::Secondary,
                            false,
                            editor_ui::footer_bg(editor.colors),
                        ),
                        x if x == IDOK.0 => (
                            ButtonKind::Primary,
                            false,
                            editor_ui::footer_bg(editor.colors),
                        ),
                        x if x == IDCANCEL.0 => (
                            ButtonKind::Secondary,
                            false,
                            editor_ui::footer_bg(editor.colors),
                        ),
                        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
                    };
                    return editor_ui::custom_draw_button_with_backdrop(
                        draw,
                        editor.colors,
                        editor.dpi.get(),
                        editor.font.get(),
                        kind,
                        on_card,
                        backdrop,
                    );
                }
            }
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            let id = GetDlgCtrlID(HWND(lparam.0 as *mut _));
            SetTextColor(dc, editor.colors.ink);
            if id == PATH {
                let bg = editor_ui::edit_bg(editor.colors);
                SetBkColor(dc, bg);
                return LRESULT(editor.edit_brush.0 as isize);
            }
            SetBkColor(dc, editor.colors.surface);
            return LRESULT(editor.surface.0 as isize);
        }
        WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, editor.colors.ink);
            SetBkColor(dc, editor.colors.surface);
            return LRESULT(editor.surface.0 as isize);
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            let id = GetDlgCtrlID(HWND(lparam.0 as *mut _));
            if matches!(id, TITLE | SUBTITLE) {
                SetTextColor(
                    dc,
                    if id == SUBTITLE {
                        editor.colors.secondary
                    } else {
                        editor.colors.ink
                    },
                );
                SetBkColor(dc, editor.colors.bg);
                return LRESULT(editor.background.0 as isize);
            }
            let muted = matches!(id, PICKER_HINT | STATUS | NOTE);
            SetTextColor(
                dc,
                if muted {
                    editor.colors.secondary
                } else {
                    editor.colors.ink
                },
            );
            SetBkColor(dc, editor.colors.surface);
            return LRESULT(editor.surface.0 as isize);
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 as u16 as u32).max(96);
            editor.dpi.set(dpi);
            let old_t = editor.title_font.replace(font(scale(20, dpi), 600));
            let old_s = editor.section_font.replace(font(scale(14, dpi), 600));
            let old_b = editor.font.replace(font(scale(14, dpi), 400));
            let old_h = editor.hint_font.replace(font(scale(12, dpi), 400));
            for id in [
                TITLE,
                SUBTITLE,
                FILE_LABEL,
                PATH,
                BROWSE,
                LOAD,
                PICKER_HINT,
                SOURCE_LABEL,
                TARGET_LABEL,
                SOURCE,
                TARGET,
                STATUS,
                DETAILS,
                NOTE,
                IDENTIFY,
                IDOK.0,
                IDCANCEL.0,
            ] {
                let f = match id {
                    TITLE => editor.title_font.get(),
                    SUBTITLE | PICKER_HINT | STATUS | NOTE => editor.hint_font.get(),
                    _ => editor.font.get(),
                };
                SendMessageW(child(hwnd, id), WM_SETFONT, WPARAM(f.0 as usize), LPARAM(0));
            }
            for handle in [old_t, old_s, old_b, old_h] {
                let _ = DeleteObject(handle);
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
            layout(hwnd, &editor);
        }
        WM_COMMAND => {
            let id = wparam.0 as u16 as i32;
            let event = (wparam.0 >> 16) as u32;
            if editor.applying.get() || (editor.loading.get() && id != IDCANCEL.0) {
                return LRESULT(0);
            }
            match (id, event) {
                (BROWSE, BN_CLICKED) => match choose_file(hwnd, editor.locale) {
                    Ok(Some(path)) if IsWindow(hwnd).as_bool() => {
                        let path: Vec<_> = path.encode_wide().chain(Some(0)).collect();
                        let _ = SetWindowTextW(child(hwnd, PATH), PCWSTR(path.as_ptr()));
                        if let Some(editor) = state(hwnd) {
                            load(hwnd, &editor);
                        }
                    }
                    Err(error) => failed(hwnd, error.to_string()),
                    _ => {}
                },
                (LOAD, BN_CLICKED) => load(hwnd, &editor),
                (IDENTIFY, BN_CLICKED) => app::show_display_ids(),
                (PATH, EN_CHANGE) => {
                    if editor.draft.borrow_mut().take().is_some() {
                        reset_combo(hwnd, SOURCE, std::iter::empty());
                    }
                    editor.notice.borrow_mut().clear();
                    render(hwnd);
                }
                (SOURCE, CBN_SELCHANGE) => {
                    let selected = selection(hwnd, SOURCE).and_then(|index| {
                        editor
                            .draft
                            .borrow()
                            .as_ref()?
                            .targets
                            .get(index)
                            .copied()
                            .flatten()
                    });
                    SendMessageW(
                        child(hwnd, TARGET),
                        CB_SETCURSEL,
                        WPARAM(selected.map_or(0, |index| index + 1)),
                        LPARAM(0),
                    );
                }
                (TARGET, CBN_SELCHANGE) => select_target(hwnd, &editor),
                (id, BN_CLICKED) if id == IDOK.0 => {
                    let preview = editor.draft.borrow().as_ref().and_then(|draft| {
                        let preview = draft.preview.as_ref().ok()?;
                        (preview.safe_to_apply && preview.has_changes()).then(|| preview.clone())
                    });
                    if let Some(preview) = preview {
                        editor.applying.set(true);
                        render(hwnd);
                        if let Err(error) =
                            app::submit_twinkle_import(hwnd, editor.revision, preview)
                        {
                            failed(hwnd, error);
                        }
                    }
                }
                (id, BN_CLICKED) if id == IDCANCEL.0 => close(hwnd, &editor),
                _ => {}
            }
        }
        WM_CLOSE => close(hwnd, &editor),
        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
    }
    LRESULT(0)
}
