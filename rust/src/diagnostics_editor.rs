//! Native read-only dialog for per-display capability diagnostics and JSON export.
use crate::{app, panel, theme::Palette, win::*};
use sog::{
    config::Config,
    diagnostics::{self, DiagnosticsReport},
    engine::Backend,
    i18n::{self, tr, Locale},
    native::{self, Native},
    storage,
};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    rc::Rc,
    sync::mpsc,
    thread,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{
            Com::*,
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        },
        UI::{
            Controls::SetWindowTheme,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            Shell::{
                FileSaveDialog, IFileSaveDialog, FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM,
                FOS_OVERWRITEPROMPT, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::*,
        },
    },
};

const TITLE: i32 = 451;
const SUBTITLE: i32 = 452;
const DETAILS: i32 = 453;
const STATUS: i32 = 454;
const REFRESH: i32 = 455;
const COPY: i32 = 456;
const EXPORT: i32 = 457;
const STATIC_LITERAL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const TIMER_PROBE: usize = 1;
const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut std::ffi::c_void;
    fn GlobalLock(mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn GlobalUnlock(mem: *mut std::ffi::c_void) -> i32;
    fn GlobalFree(mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}

struct Editor {
    owner: HWND,
    focus: HWND,
    dir: PathBuf,
    cfg: Config,
    test_mode: bool,
    locale: Locale,
    colors: Palette,
    background: HBRUSH,
    surface: HBRUSH,
    dpi: Cell<u32>,
    title_font: Cell<HFONT>,
    body_font: Cell<HFONT>,
    report: RefCell<Option<DiagnosticsReport>>,
    pending: RefCell<Option<mpsc::Receiver<Result<DiagnosticsReport, String>>>>,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.title_font.get());
            let _ = DeleteObject(self.body_font.get());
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

fn scale_px(value: i32, dpi: u32) -> i32 {
    (i64::from(value) * i64::from(dpi) / 96) as i32
}

unsafe fn put(
    hwnd: HWND,
    id: i32,
    class: PCWSTR,
    style: WINDOW_STYLE,
    caption: &str,
    font_handle: HFONT,
    dark: bool,
) -> Result<HWND, String> {
    let control = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(caption).as_ptr()),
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
    if dark {
        let _ = SetWindowTheme(control, w!("DarkMode_Explorer"), PCWSTR::null());
    }
    Ok(control)
}

pub(crate) unsafe fn show(
    owner: HWND,
    dir: PathBuf,
    cfg: Config,
    colors: Palette,
    test_mode: bool,
) -> Result<HWND, String> {
    let locale = i18n::current();
    let work = match panel::test_workarea(test_mode)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let s = |v: i32| scale_px(v, dpi);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    let (width, height) = fit_window_size(
        (s(680), s(560)),
        (s(480), s(400)),
        work,
        style,
        ex_style,
        dpi,
    )
    .ok_or_else(|| {
        tr(
            locale,
            "当前工作区域过小，无法显示逐屏能力诊断。",
            "Work area is too small for Display Diagnostics.",
        )
        .to_string()
    })?;
    register("SOGRustDisplayDiagnostics", Some(proc), HBRUSH::default())?;
    let editor = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        dir,
        cfg,
        test_mode,
        locale,
        colors,
        background: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        dpi: Cell::new(dpi),
        title_font: Cell::new(font(s(19), 600)),
        body_font: Cell::new(font(s(14), 400)),
        report: RefCell::new(None),
        pending: RefCell::new(None),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let caption = tr(locale, "逐屏能力诊断", "Display Capability Diagnostics");
    let hwnd = CreateWindowExW(
        ex_style,
        w!("SOGRustDisplayDiagnostics"),
        PCWSTR(wide(caption).as_ptr()),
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
        let old_t = editor
            .title_font
            .replace(font(scale_px(19, actual_dpi), 600));
        let old_b = editor
            .body_font
            .replace(font(scale_px(14, actual_dpi), 400));
        let _ = DeleteObject(old_t);
        let _ = DeleteObject(old_b);
    }
    let dark = BOOL::from(colors.dark);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        std::ptr::from_ref(&dark).cast(),
        size_of::<BOOL>() as u32,
    );
    if let Err(error) = create_controls(hwnd, &editor) {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    layout(hwnd, &editor);
    start_probe(hwnd, &editor);
    if !editor.closing.get() {
        editor.modal.set(true);
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(
            hwnd,
            if test_mode {
                SW_SHOWNOACTIVATE
            } else {
                SW_SHOW
            },
        );
        if !test_mode {
            let _ = SetFocus(child(hwnd, REFRESH));
        }
    }
    if editor.closing.get() {
        Err(tr(locale, "诊断窗口已关闭。", "Diagnostics window closed.").into())
    } else {
        Ok(hwnd)
    }
}

unsafe fn create_controls(hwnd: HWND, editor: &Editor) -> Result<(), String> {
    let locale = editor.locale;
    let body = editor.body_font.get();
    let title = editor.title_font.get();
    let dark = editor.colors.dark;
    put(
        hwnd,
        TITLE,
        w!("STATIC"),
        STATIC_LITERAL,
        tr(
            locale,
            "逐屏能力与恢复状态诊断",
            "Per-Display Capabilities & Recovery",
        ),
        title,
        dark,
    )?;
    put(
        hwnd,
        SUBTITLE,
        w!("STATIC"),
        STATIC_LITERAL,
        tr(
            locale,
            "仅执行只读探测，不修改任何显示器硬件状态。",
            "Read-only probe; never writes to monitor hardware.",
        ),
        body,
        dark,
    )?;
    put(
        hwnd,
        DETAILS,
        w!("EDIT"),
        WS_TABSTOP
            | WS_BORDER
            | WS_VSCROLL
            | WS_HSCROLL
            | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | ES_AUTOHSCROLL) as u32),
        "",
        body,
        dark,
    )?;
    put(
        hwnd,
        STATUS,
        w!("STATIC"),
        STATIC_LITERAL | WINDOW_STYLE(0x4000), // SS_ENDELLIPSIS
        "",
        body,
        dark,
    )?;
    for (id, zh, en) in [
        (REFRESH, "刷新", "Refresh"),
        (COPY, "复制摘要", "Copy"),
        (EXPORT, "导出 JSON", "Export JSON"),
        (IDCANCEL.0, "关闭", "Close"),
    ] {
        put(
            hwnd,
            id,
            w!("BUTTON"),
            WS_TABSTOP,
            tr(locale, zh, en),
            body,
            dark,
        )?;
    }
    Ok(())
}

unsafe fn layout(hwnd: HWND, editor: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let dpi = editor.dpi.get();
    let s = |v: i32| scale_px(v, dpi);
    let left = s(20);
    let right = client.right - s(20);
    let width = (right - left).max(1);
    let footer_y = client.bottom - s(52);
    let status_y = footer_y - s(30);
    let details_top = s(76);
    let details_h = (status_y - details_top - s(8)).max(1);
    for (id, x, y, w, h) in [
        (TITLE, left, s(16), width, s(28)),
        (SUBTITLE, left, s(48), width, s(22)),
        (DETAILS, left, details_top, width, details_h),
        (STATUS, left, status_y, width, s(24)),
        (REFRESH, left, footer_y, s(92), s(36)),
        (COPY, left + s(100), footer_y, s(104), s(36)),
        (EXPORT, left + s(212), footer_y, s(118), s(36)),
        (IDCANCEL.0, right - s(92), footer_y, s(92), s(36)),
    ] {
        let _ = MoveWindow(child(hwnd, id), x, y, w.max(1), h.max(1), false);
    }
    let _ = RedrawWindow(hwnd, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
}

unsafe fn render(hwnd: HWND, editor: &Editor, status_message: Option<&str>) {
    let _redraw = WindowRedrawBatch::new(hwnd);
    let busy = editor.pending.borrow().is_some();
    let has_report = editor.report.borrow().is_some();
    if let Some(report) = editor.report.borrow().as_ref() {
        let text = report.format_text(editor.locale).replace('\n', "\r\n");
        set_text(child(hwnd, DETAILS), &text);
    }
    if let Some(msg) = status_message {
        set_text(child(hwnd, STATUS), msg);
    }
    for (id, enabled) in [
        (REFRESH, !busy),
        (COPY, !busy && has_report),
        (EXPORT, !busy && has_report),
        (IDCANCEL.0, true),
    ] {
        let _ = EnableWindow(child(hwnd, id), enabled);
    }
}

unsafe fn start_probe(hwnd: HWND, editor: &Editor) {
    if editor.pending.borrow().is_some() {
        return;
    }
    let locale = editor.locale;
    if editor.test_mode {
        let report = diagnostics::simulated_sample(&editor.cfg, &editor.dir);
        editor.report.replace(Some(report));
        render(
            hwnd,
            editor,
            Some(tr(
                locale,
                "已载入模拟只读诊断（测试模式未访问真实显示器）。",
                "Loaded simulated read-only diagnostics (test mode).",
            )),
        );
        return;
    }
    if SetTimer(hwnd, TIMER_PROBE, 40, None) == 0 {
        render(
            hwnd,
            editor,
            Some(tr(
                locale,
                "无法启动诊断探测。",
                "Unable to start diagnostics probe.",
            )),
        );
        return;
    }
    let dir = editor.dir.clone();
    let cfg = editor.cfg.clone();
    let (tx, rx) = mpsc::channel();
    let spawn = thread::Builder::new()
        .name("display-diagnostics".into())
        .spawn(move || {
            let result = (|| -> Result<DiagnosticsReport, String> {
                let displays = native::displays()?;
                let mut native = Native::new(false);
                native.configure_brightness(&cfg);
                let (inventory, reports) = native.probe()?;
                let os_build = native::os_build_number();
                Ok(diagnostics::build_from_probe(
                    &displays, &inventory, &reports, &cfg, &dir, os_build,
                ))
            })();
            let _ = tx.send(result);
        });
    if let Err(error) = spawn {
        let _ = KillTimer(hwnd, TIMER_PROBE);
        render(
            hwnd,
            editor,
            Some(&format!(
                "{}{error}",
                tr(
                    locale,
                    "无法启动诊断线程：",
                    "Failed to start diagnostics: "
                )
            )),
        );
        return;
    }
    editor.pending.replace(Some(rx));
    render(
        hwnd,
        editor,
        Some(tr(
            locale,
            "正在只读探测显示器能力…",
            "Probing display capabilities…",
        )),
    );
}

unsafe fn poll_probe(hwnd: HWND, editor: &Editor) {
    let result = {
        let pending = editor.pending.borrow();
        let Some(rx) = pending.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(tr(
                editor.locale,
                "诊断探测线程已停止。",
                "Diagnostics probe thread stopped.",
            )
            .into()),
        }
    };
    editor.pending.take();
    let _ = KillTimer(hwnd, TIMER_PROBE);
    match result {
        Ok(report) => {
            let count = report.displays.len();
            editor.report.replace(Some(report));
            let msg = match editor.locale {
                Locale::Zh => format!("已完成只读探测，共 {count} 台显示器。"),
                Locale::En => format!("Read-only probe complete ({count} displays)."),
            };
            render(hwnd, editor, Some(&msg));
        }
        Err(error) => {
            render(
                hwnd,
                editor,
                Some(&format!(
                    "{}{error}",
                    tr(editor.locale, "诊断探测失败：", "Probe failed: ")
                )),
            );
        }
    }
}

unsafe fn copy_to_clipboard(hwnd: HWND, text_utf8: &str) -> Result<(), String> {
    let utf16: Vec<u16> = text_utf8.encode_utf16().chain(Some(0)).collect();
    let bytes = utf16.len() * size_of::<u16>();
    let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if mem.is_null() {
        return Err("GlobalAlloc failed".into());
    }
    let locked = GlobalLock(mem);
    if locked.is_null() {
        let _ = GlobalFree(mem);
        return Err("GlobalLock failed".into());
    }
    std::ptr::copy_nonoverlapping(utf16.as_ptr(), locked.cast::<u16>(), utf16.len());
    let _ = GlobalUnlock(mem);
    if OpenClipboard(hwnd).is_err() {
        let _ = GlobalFree(mem);
        return Err("OpenClipboard failed".into());
    }
    let _ = EmptyClipboard();
    let set = SetClipboardData(CF_UNICODETEXT, HANDLE(mem));
    let _ = CloseClipboard();
    if set.is_err() {
        let _ = GlobalFree(mem);
        return Err("SetClipboardData failed".into());
    }
    Ok(())
}

unsafe fn choose_save_path(owner: HWND, locale: Locale) -> windows::core::Result<Option<OsString>> {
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
    let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
    let title = wide(tr(locale, "导出诊断报告 JSON", "Export Diagnostics JSON"));
    dialog.SetTitle(PCWSTR(title.as_ptr()))?;
    dialog.SetDefaultExtension(w!("json"))?;
    dialog.SetFileName(w!("display-diagnostics.json"))?;
    dialog.SetOptions(
        dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_DONTADDTORECENT,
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

unsafe fn export_json(hwnd: HWND, editor: &Editor) {
    let Some(report) = editor.report.borrow().clone() else {
        return;
    };
    let target = if editor.test_mode {
        editor.dir.join("display-diagnostics.json")
    } else {
        match choose_save_path(hwnd, editor.locale) {
            Ok(Some(path)) => PathBuf::from(path),
            Ok(None) => return,
            Err(error) => {
                set_text(
                    child(hwnd, STATUS),
                    &format!(
                        "{}{error}",
                        tr(editor.locale, "无法打开保存对话框：", "Save dialog error: ")
                    ),
                );
                return;
            }
        }
    };
    match storage::atomic_json(&target, &report) {
        Ok(()) => set_text(
            child(hwnd, STATUS),
            &format!(
                "{}{}",
                tr(editor.locale, "已导出至：", "Exported to: "),
                target.display()
            ),
        ),
        Err(error) => set_text(
            child(hwnd, STATUS),
            &format!(
                "{}{error}",
                tr(editor.locale, "导出失败：", "Export failed: ")
            ),
        ),
    }
}

unsafe fn close(hwnd: HWND, editor: &Editor) {
    if editor.closing.replace(true) {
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
            let _ = KillTimer(hwnd, TIMER_PROBE);
            app::diagnostics_editor_closed(hwnd);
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
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            let is_details = lparam.0 == child(hwnd, DETAILS).0 as isize;
            SetTextColor(dc, editor.colors.ink);
            SetBkColor(
                dc,
                if is_details {
                    editor.colors.surface
                } else {
                    editor.colors.bg
                },
            );
            return LRESULT(
                if is_details {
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
            let old_t = editor.title_font.replace(font(scale_px(19, dpi), 600));
            let old_b = editor.body_font.replace(font(scale_px(14, dpi), 400));
            for id in [
                TITLE, SUBTITLE, DETAILS, STATUS, REFRESH, COPY, EXPORT, IDCANCEL.0,
            ] {
                let f = if id == TITLE {
                    editor.title_font.get()
                } else {
                    editor.body_font.get()
                };
                SendMessageW(child(hwnd, id), WM_SETFONT, WPARAM(f.0 as usize), LPARAM(0));
            }
            let _ = DeleteObject(old_t);
            let _ = DeleteObject(old_b);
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
        WM_TIMER if wparam.0 == TIMER_PROBE => poll_probe(hwnd, &editor),
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let event = (wparam.0 >> 16) as u32;
            match (id, event) {
                (REFRESH, BN_CLICKED) => start_probe(hwnd, &editor),
                (COPY, BN_CLICKED) => {
                    if let Some(report) = editor.report.borrow().as_ref() {
                        let summary = report.format_text(editor.locale);
                        match copy_to_clipboard(hwnd, &summary) {
                            Ok(()) => set_text(
                                child(hwnd, STATUS),
                                tr(
                                    editor.locale,
                                    "已复制诊断摘要到剪贴板。",
                                    "Copied diagnostics summary to clipboard.",
                                ),
                            ),
                            Err(error) => set_text(
                                child(hwnd, STATUS),
                                &format!(
                                    "{}{error}",
                                    tr(editor.locale, "复制失败：", "Copy failed: ")
                                ),
                            ),
                        }
                    }
                }
                (EXPORT, BN_CLICKED) => export_json(hwnd, &editor),
                (id, BN_CLICKED) if id == IDCANCEL.0 => close(hwnd, &editor),
                _ => {}
            }
        }
        WM_CLOSE => close(hwnd, &editor),
        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
    }
    LRESULT(0)
}
