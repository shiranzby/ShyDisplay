//! Settings migration. The window owns the preview and explicit display bindings.
use crate::{app, display_identify::windows_screen_number, panel, theme::Palette, win::*};
use sog::{
    import::{ImportPreview, ImportSource},
    native::DisplayInfo,
};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    fmt::Write,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    rc::Rc,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::Com::*,
        UI::{
            Controls::SetWindowTheme,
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
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX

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
    colors: Palette,
    background: HBRUSH,
    surface: HBRUSH,
    dpi: Cell<u32>,
    font: Cell<HFONT>,
    targets: Vec<Screen>,
    revision: u64,
    draft: RefCell<Option<Draft>>,
    notice: RefCell<String>,
    loading: Cell<bool>,
    applying: Cell<bool>,
    stale: Cell<bool>,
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

unsafe fn put(
    hwnd: HWND,
    id: i32,
    class: PCWSTR,
    style: WINDOW_STYLE,
    value: &str,
) -> Result<(), String> {
    let editor = state(hwnd).ok_or("导入窗口尚未初始化")?;
    let control = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(value).as_ptr()),
        WS_CHILD | WS_VISIBLE | style,
        0,
        0,
        0,
        0,
        hwnd,
        HMENU(id as usize as *mut _),
        instance(),
        None,
    )
    .map_err(|error| error.to_string())?;
    SendMessageW(
        control,
        WM_SETFONT,
        WPARAM(editor.font.get().0 as usize),
        LPARAM(0),
    );
    if editor.colors.dark {
        let _ = SetWindowTheme(control, w!("DarkMode_Explorer"), PCWSTR::null());
    }
    Ok(())
}

pub(crate) unsafe fn show(
    owner: HWND,
    displays: &[DisplayInfo],
    revision: u64,
    colors: Palette,
    test: bool,
) -> Result<HWND, String> {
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
        let number = windows_screen_number(&display.source)
            .map_or_else(|| display.source.clone(), |value| value.to_string());
        targets.push(Screen {
            id,
            label: format!(
                "屏幕 {number} · {} · {}",
                display.name,
                if display.internal { "内置" } else { "外接" }
            ),
        });
    }
    let work = match panel::test_workarea(test)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let s = |n: i32| scale(n, dpi);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    let (width, height) = fit_window_size(
        (s(632), s(485)),
        (s(448), s(370)),
        work,
        style,
        ex_style,
        dpi,
    )
    .ok_or("当前工作区域过小，无法显示导入预览")?;
    register("SOGRustTwinkleImport", Some(proc), HBRUSH::default())?;
    let editor = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        colors,
        targets,
        revision,
        background: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        dpi: Cell::new(dpi),
        font: Cell::new(font(s(15), 400)),
        draft: RefCell::new(None),
        notice: RefCell::new(String::new()),
        loading: Cell::new(false),
        applying: Cell::new(false),
        stale: Cell::new(false),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        ex_style,
        w!("SOGRustTwinkleImport"),
        w!("导入 Twinkle Tray"),
        style,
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
        let old = editor.font.replace(font(scale(15, actual_dpi), 400));
        let _ = DeleteObject(old);
    }
    let dark = BOOL::from(colors.dark);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        std::ptr::from_ref(&dark).cast(),
        size_of::<BOOL>() as u32,
    );
    if let Err(error) = create_controls(hwnd) {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    layout(hwnd, editor.dpi.get());
    reset_combo(
        hwnd,
        TARGET,
        std::iter::once("未绑定").chain(editor.targets.iter().map(|row| row.label.as_str())),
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
        Err("导入窗口已关闭。".into())
    } else {
        Ok(hwnd)
    }
}

unsafe fn create_controls(hwnd: HWND) -> Result<(), String> {
    let edit = |style| WINDOW_STYLE(style as u32) | WS_TABSTOP | WS_BORDER;
    let combo = WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_VSCROLL | WS_TABSTOP;
    put(
        hwnd,
        FILE_LABEL,
        w!("STATIC"),
        STATIC_LITERAL,
        "原版设置文件",
    )?;
    put(hwnd, PATH, w!("EDIT"), edit(ES_AUTOHSCROLL), "")?;
    for (id, label) in [(BROWSE, "浏览…"), (LOAD, "加载预览")] {
        put(hwnd, id, w!("BUTTON"), WS_TABSTOP, label)?;
    }
    put(
        hwnd,
        PICKER_HINT,
        w!("STATIC"),
        STATIC_LITERAL,
        "同目录中的 known-displays.json 会一并读取。",
    )?;
    put(
        hwnd,
        SOURCE_LABEL,
        w!("STATIC"),
        STATIC_LITERAL,
        "原版显示器",
    )?;
    put(
        hwnd,
        TARGET_LABEL,
        w!("STATIC"),
        STATIC_LITERAL,
        "对应的当前显示器",
    )?;
    put(hwnd, SOURCE, w!("COMBOBOX"), combo, "")?;
    put(hwnd, TARGET, w!("COMBOBOX"), combo, "")?;
    put(hwnd, STATUS, w!("STATIC"), STATIC_LITERAL, "")?;
    put(
        hwnd,
        DETAILS,
        w!("EDIT"),
        edit(ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) | WS_VSCROLL,
        "",
    )?;
    put(
        hwnd,
        NOTE,
        w!("STATIC"),
        STATIC_LITERAL,
        "备份已有配置后退出，下次打开时加载。自动化总开关保持原设置。",
    )?;
    put(hwnd, IDENTIFY, w!("BUTTON"), WS_TABSTOP, "识别当前显示器")?;
    put(hwnd, IDOK.0, w!("BUTTON"), WS_TABSTOP, "导入并退出")?;
    put(hwnd, IDCANCEL.0, w!("BUTTON"), WS_TABSTOP, "取消")
}

fn scale(n: i32, dpi: u32) -> i32 {
    (i64::from(n) * i64::from(dpi) / 96) as i32
}

unsafe fn layout(hwnd: HWND, dpi: u32) {
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let s = |n| scale(n, dpi);
    let right = client.right - s(18);
    let bottom = client.bottom;
    let left = s(18);
    let middle = (client.right + s(12)) / 2;
    for (id, x, y, width, height) in [
        (FILE_LABEL, left, s(14), right - left, s(23)),
        (PATH, left, s(40), right - s(184) - left, s(30)),
        (BROWSE, right - s(176), s(40), s(80), s(30)),
        (LOAD, right - s(88), s(40), s(88), s(30)),
        (PICKER_HINT, left, s(76), right - left, s(22)),
        (SOURCE_LABEL, left, s(108), middle - left - s(12), s(22)),
        (TARGET_LABEL, middle, s(108), right - middle, s(22)),
        (SOURCE, left, s(134), middle - left - s(12), s(210)),
        (TARGET, middle, s(134), right - middle, s(210)),
        (STATUS, left, s(171), right - left, s(23)),
        (DETAILS, left, s(199), right - left, bottom - s(294)),
        (NOTE, left, bottom - s(86), right - left, s(38)),
        (IDENTIFY, left, bottom - s(44), s(156), s(32)),
        (IDOK.0, right - s(220), bottom - s(44), s(124), s(32)),
        (IDCANCEL.0, right - s(88), bottom - s(44), s(88), s(32)),
    ] {
        let _ = MoveWindow(child(hwnd, id), x, y, width, height.max(1), false);
    }
    let _ = RedrawWindow(hwnd, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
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
    let _redraw = WindowRedrawBatch::new(hwnd);
    let loading = editor.loading.get();
    let applying = editor.applying.get();
    let stale = editor.stale.get();
    let inactive = loading || applying || stale;
    let (status, mut details, has_displays, can_import) = {
        let draft = editor.draft.borrow();
        if stale {
            (
                "显示器连接已变化",
                "请关闭此窗口，重新打开导入确认。".into(),
                false,
                false,
            )
        } else if loading {
            ("正在读取原版配置…", String::new(), false, false)
        } else if let Some(draft) = draft.as_ref() {
            let has_displays = !draft.displays.is_empty();
            match &draft.preview {
                Ok(preview) => {
                    let can_import = preview.safe_to_apply && preview.has_changes();
                    let status = if !preview.safe_to_apply {
                        "请处理未绑定或暂不能迁移的项目"
                    } else if !preview.has_changes() {
                        "文件中没有需要迁移的设置"
                    } else {
                        "已准备好导入"
                    };
                    (status, describe(preview, draft), has_displays, can_import)
                }
                Err(error) => ("请检查显示器绑定", error.clone(), has_displays, false),
            }
        } else {
            (
                "选择 Twinkle Tray 的 settings.json",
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
            "正在完成恢复、备份并保存…"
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

unsafe fn choose_file(owner: HWND) -> windows::core::Result<Option<OsString>> {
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
    dialog.SetTitle(w!("选择 Twinkle Tray 设置文件"))?;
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
        *editor.notice.borrow_mut() = "请选择原版设置文件，或粘贴该文件的完整路径。".into();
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
    if restore && IsWindow(editor.focus).as_bool() {
        let _ = SetFocus(editor.focus);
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
            if editor.modal.replace(false) && IsWindow(editor.owner).as_bool() {
                let _ = EnableWindow(editor.owner, true);
                if IsWindow(editor.focus).as_bool() {
                    let _ = SetFocus(editor.focus);
                }
            }
        }
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let Some(editor) = state(hwnd) else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            FillRect(dc, &paint.rcPaint, editor.background);
            let _ = EndPaint(hwnd, &paint);
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            let surface =
                message != WM_CTLCOLORSTATIC || lparam.0 == child(hwnd, DETAILS).0 as isize;
            SetTextColor(dc, editor.colors.ink);
            SetBkColor(
                dc,
                if surface {
                    editor.colors.surface
                } else {
                    editor.colors.bg
                },
            );
            return LRESULT(
                if surface {
                    editor.surface
                } else {
                    editor.background
                }
                .0 as isize,
            );
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 as u16 as u32).max(96);
            editor.dpi.set(dpi);
            let old = editor.font.replace(font(scale(15, dpi), 400));
            for id in [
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
                SendMessageW(
                    child(hwnd, id),
                    WM_SETFONT,
                    WPARAM(editor.font.get().0 as usize),
                    LPARAM(1),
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
            layout(hwnd, dpi);
        }
        WM_COMMAND => {
            let id = wparam.0 as u16 as i32;
            let event = (wparam.0 >> 16) as u32;
            if editor.applying.get() || (editor.loading.get() && id != IDCANCEL.0) {
                return LRESULT(0);
            }
            match (id, event) {
                (BROWSE, BN_CLICKED) => match choose_file(hwnd) {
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
