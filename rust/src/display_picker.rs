//! Themed display selection. Enumeration is supplied by the caller and is read-only.
use crate::{display_identify::windows_screen_number, theme::Palette, win::*};
use sog::native::DisplayInfo;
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
            Controls::SetWindowTheme,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

pub const ALL: i32 = 3001;
pub const PREVIOUS: i32 = 3002;
pub const NEXT: i32 = 3003;
pub const FIRST_DISPLAY: i32 = 3100;
pub const SAVE: i32 = 1;
pub const CANCEL: i32 = 2;
const TITLE_ID: i32 = 3010;
const DESC_ID: i32 = 3011;
const SUMMARY: i32 = 3004;
const PAGE: i32 = 3005;
const MAX_ROWS: usize = 5;
// winuser.h static-control flags; windows-rs gates these behind SystemServices.
const SS_CENTER: u32 = 1;
const SS_NOPREFIX: u32 = 0x0080;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_COMPOSITED.0);

#[derive(Clone, Copy, Default)]
pub enum DisplayScope {
    #[default]
    Simulated,
    Physical,
    BrightnessKeys,
}

struct Row {
    id: String,
    label: String,
    checked: bool,
}
struct Picker {
    scope: DisplayScope,
    owner: HWND,
    previous_focus: HWND,
    callback: HWND,
    message: u32,
    activate: bool,
    modal: Cell<bool>,
    closing: Cell<bool>,
    colors: Palette,
    brush: HBRUSH,
    body: Cell<HFONT>,
    title: Cell<HFONT>,
    dpi: Cell<u32>,
    all: Cell<bool>,
    page: Cell<usize>,
    page_size: Cell<usize>,
    rows: RefCell<Vec<Row>>,
    result: RefCell<Option<Option<Vec<String>>>>,
}
impl Drop for Picker {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.body.get());
            let _ = DeleteObject(self.title.get());
        }
    }
}
impl Picker {
    fn scale(&self, value: i32) -> i32 {
        (i64::from(value) * i64::from(self.dpi.get().max(96)) / 96) as i32
    }
}
unsafe fn state(h: HWND) -> Option<Rc<Picker>> {
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Picker;
    if ptr.is_null() {
        return None;
    }
    Rc::increment_strong_count(ptr);
    Some(Rc::from_raw(ptr))
}

unsafe fn enable_owner(p: &Picker) -> bool {
    if p.modal.replace(false) && IsWindow(p.owner).as_bool() {
        let _ = EnableWindow(p.owner, true);
        return true;
    }
    false
}

/// None means no saved result; Some(None) means all current and future displays.
pub unsafe fn selection(h: HWND) -> Option<Option<Vec<String>>> {
    state(h).and_then(|p| p.result.borrow().clone())
}
pub unsafe fn close(h: HWND) {
    if let Some(p) = state(h) {
        if p.closing.replace(true) {
            return;
        }
        let restore_focus = enable_owner(&p);
        if IsWindow(h).as_bool() {
            let _ = DestroyWindow(h);
        }
        if p.activate && restore_focus && IsWindowVisible(p.owner).as_bool() {
            let _ = SetForegroundWindow(p.owner);
            if IsWindow(p.previous_focus).as_bool() {
                let _ = SetFocus(p.previous_focus);
            }
        }
    } else if IsWindow(h).as_bool() {
        let _ = DestroyWindow(h);
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn show(
    owner: HWND,
    callback: HWND,
    message: u32,
    displays: Vec<DisplayInfo>,
    selected: Option<Vec<String>>,
    scope: DisplayScope,
    colors: Palette,
    activate: bool,
) -> Result<HWND, String> {
    let test_area = crate::panel::test_workarea(!activate)?;
    register("SOGRustDisplayPicker", Some(proc), HBRUSH::default())?;
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(owner).max(96);
    let s = |v: i32| (i64::from(v) * i64::from(dpi) / 96) as i32;
    let mut area = if let Some(area) = test_area {
        area
    } else {
        window_work_area(owner)?
    };
    let work = area;
    if test_area.is_none() && IsWindowVisible(owner).as_bool() {
        let _ = GetWindowRect(owner, &mut area);
    }
    let disconnected = selected.as_ref().map_or(0, |ids| {
        ids.iter()
            .filter(|id| !displays.iter().any(|d| d.id.eq_ignore_ascii_case(id)))
            .count()
    });
    let row_count = (displays.len() + disconnected).clamp(1, MAX_ROWS);
    let preferred = (s(576), s(300 + 46 * row_count as i32));
    let minimum = (s(390), s(346));
    let (width, height) = fit_window_size(preferred, minimum, work, STYLE, EX_STYLE, dpi)
        .ok_or("屏幕工作区过小，无法显示选屏窗口")?;
    let x = (area.left + (area.right - area.left - width) / 2)
        .clamp(work.left, (work.right - width).max(work.left));
    let y = (area.top + (area.bottom - area.top - height) / 2)
        .clamp(work.top, (work.bottom - height).max(work.top));
    let mut rows = Vec::<Row>::new();
    for display in displays {
        if rows
            .iter()
            .any(|row| row.id.eq_ignore_ascii_case(&display.id))
        {
            continue;
        }
        let checked = selected
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| id.eq_ignore_ascii_case(&display.id)));
        rows.push(Row {
            id: display.id,
            label: format!(
                "屏幕 {} · {} · {}",
                windows_screen_number(&display.source)
                    .map_or_else(|| display.source.clone(), |number| number.to_string()),
                if display.name.is_empty() {
                    "未命名显示器"
                } else {
                    &display.name
                },
                if display.internal {
                    "内置屏"
                } else {
                    "外接屏"
                }
            ),
            checked,
        });
    }
    if let Some(ids) = &selected {
        for id in ids {
            if !rows.iter().any(|row| row.id.eq_ignore_ascii_case(id)) {
                rows.push(Row {
                    id: id.clone(),
                    label: format!("未连接 · {id}"),
                    checked: true,
                });
            }
        }
    }
    let picker = Rc::new(Picker {
        scope,
        owner,
        previous_focus: GetFocus(),
        callback,
        message,
        activate,
        modal: Cell::new(false),
        closing: Cell::new(false),
        colors,
        brush: CreateSolidBrush(colors.bg),
        body: Cell::new(font(s(15), 400)),
        title: Cell::new(font(s(20), 600)),
        dpi: Cell::new(dpi),
        all: Cell::new(selected.is_none()),
        page: Cell::new(0),
        page_size: Cell::new(row_count),
        rows: RefCell::new(rows),
        result: RefCell::new(None),
    });
    let h = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustDisplayPicker"),
        w!("选择控制的屏幕"),
        STYLE,
        x,
        y,
        width,
        height,
        owner,
        None,
        instance(),
        Some(std::ptr::from_ref(&picker).cast()),
    )
    .map_err(|error| error.to_string())?;
    let actual_dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(h).max(96);
    if actual_dpi != dpi {
        picker.dpi.set(actual_dpi);
        let old_body = picker.body.replace(font(picker.scale(15), 400));
        let old_title = picker.title.replace(font(picker.scale(20), 600));
        let _ = DeleteObject(old_body);
        let _ = DeleteObject(old_title);
    }
    let dark = BOOL::from(colors.dark);
    let _ = DwmSetWindowAttribute(
        h,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const BOOL).cast(),
        size_of::<BOOL>() as u32,
    );
    if let Err(error) = children(h) {
        close(h);
        return Err(error);
    }
    picker.modal.set(IsWindowEnabled(owner).as_bool());
    let _ = EnableWindow(owner, false);
    let _ = ShowWindow(h, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
    if activate {
        let _ = SetForegroundWindow(h);
        if let Ok(all) = GetDlgItem(h, ALL) {
            let _ = SetFocus(all);
        }
    }
    Ok(h)
}

unsafe fn add(
    h: HWND,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: u32,
    r: RECT,
) -> Result<HWND, String> {
    let p = state(h).ok_or("选屏窗口状态缺失")?;
    let child = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(caption).as_ptr()),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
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
    if [ALL, PREVIOUS, NEXT, SAVE, CANCEL].contains(&id) || id >= FIRST_DISPLAY {
        let _ = SetWindowTheme(
            child,
            if p.colors.dark {
                w!("DarkMode_Explorer")
            } else {
                w!("Explorer")
            },
            PCWSTR::null(),
        );
        if !SetWindowSubclass(child, Some(control_proc), 1, h.0 as usize).as_bool() {
            return Err("无法初始化选屏控件".into());
        }
    }
    Ok(child)
}

unsafe fn layout_children(h: HWND, p: &Picker) {
    let s = |v| p.scale(v);
    let mut client = RECT::default();
    if GetClientRect(h, &mut client).is_err() {
        return;
    }
    let width = client.right;
    let page_size = (((client.bottom - s(296)) / s(46)).max(1) as usize).min(MAX_ROWS);
    p.page_size.set(page_size);
    let inner_w = (width - s(48)).max(s(120));
    let mv = |id: i32, r: RECT| {
        if let Ok(control) = GetDlgItem(h, id) {
            let _ = MoveWindow(
                control,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                true,
            );
        }
    };
    mv(TITLE_ID, rect(s(24), s(18), inner_w, s(32)));
    mv(DESC_ID, rect(s(24), s(56), inner_w, s(46)));
    mv(ALL, rect(s(24), s(104), inner_w, s(40)));
    for row in 0..MAX_ROWS {
        mv(
            FIRST_DISPLAY + row as i32,
            rect(s(24), s(152) + s(46) * row as i32, inner_w, s(42)),
        );
    }
    let nav_y = s(154) + s(46) * page_size as i32;
    mv(PREVIOUS, rect(s(24), nav_y, s(88), s(36)));
    mv(
        PAGE,
        rect(s(120), nav_y + s(7), (width - s(240)).max(s(60)), s(24)),
    );
    mv(NEXT, rect(width - s(112), nav_y, s(88), s(36)));
    mv(SUMMARY, rect(s(24), client.bottom - s(94), inner_w, s(32)));
    mv(
        CANCEL,
        rect(width - s(232), client.bottom - s(52), s(96), s(36)),
    );
    mv(
        SAVE,
        rect(width - s(120), client.bottom - s(52), s(96), s(36)),
    );
}

unsafe fn children(h: HWND) -> Result<(), String> {
    let p = state(h).ok_or("选屏窗口状态缺失")?;
    let (title_text, description) = match p.scope {
        DisplayScope::Simulated => (
            "选择模拟熄屏范围",
            "模拟熄屏仅控制所选屏幕，恢复时写回原亮度。",
        ),
        DisplayScope::Physical => (
            "选择物理熄屏范围",
            "此范围供 DDC/CI 路径使用。Windows 系统休眠作用于全部屏幕。",
        ),
        DisplayScope::BrightnessKeys => (
            "选择调光快捷键范围",
            "固定亮度、增减亮度与循环快捷键均控制所选屏幕。",
        ),
    };
    let empty = rect(0, 0, 10, 10);
    let title = add(h, TITLE_ID, title_text, w!("STATIC"), SS_NOPREFIX, empty)?;
    SendMessageW(
        title,
        WM_SETFONT,
        WPARAM(p.title.get().0 as usize),
        LPARAM(0),
    );
    add(h, DESC_ID, description, w!("STATIC"), SS_NOPREFIX, empty)?;
    add(
        h,
        ALL,
        "全部屏幕（包含以后连接的屏幕）",
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
        empty,
    )?;
    for row in 0..MAX_ROWS {
        add(
            h,
            FIRST_DISPLAY + row as i32,
            "",
            w!("BUTTON"),
            WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
            empty,
        )?;
    }
    add(
        h,
        PREVIOUS,
        "上一页",
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        empty,
    )?;
    add(h, PAGE, "", w!("STATIC"), SS_CENTER | SS_NOPREFIX, empty)?;
    add(
        h,
        NEXT,
        "下一页",
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        empty,
    )?;
    add(h, SUMMARY, "", w!("STATIC"), SS_NOPREFIX, empty)?;
    add(
        h,
        CANCEL,
        "取消",
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        empty,
    )?;
    add(
        h,
        SAVE,
        "保存",
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
        empty,
    )?;
    layout_children(h, &p);
    refresh(h);
    Ok(())
}
unsafe fn refresh(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let all = p.all.get();
    let page_size = p.page_size.get().max(1);
    let count = p.rows.borrow().len();
    let pages = count.div_ceil(page_size).max(1);
    let page = p.page.get().min(pages - 1);
    p.page.set(page);
    let (labels, selected) = {
        let rows = p.rows.borrow();
        let labels = rows
            .iter()
            .skip(page * page_size)
            .take(page_size)
            .map(|row| (row.label.clone(), row.checked))
            .collect::<Vec<_>>();
        (labels, rows.iter().filter(|row| row.checked).count())
    };
    if let Ok(control) = GetDlgItem(h, ALL) {
        SendMessageW(control, BM_SETCHECK, WPARAM(usize::from(all)), LPARAM(0));
        let _ = InvalidateRect(control, None, false);
    }
    for index in 0..MAX_ROWS {
        if let Ok(control) = GetDlgItem(h, FIRST_DISPLAY + index as i32) {
            let visible = index < page_size && index < labels.len();
            if let Some((caption, checked)) = labels.get(index) {
                set_text(control, caption);
                SendMessageW(
                    control,
                    BM_SETCHECK,
                    WPARAM(usize::from(*checked)),
                    LPARAM(0),
                );
            }
            let _ = EnableWindow(control, !all && visible);
            let _ = ShowWindow(control, if visible { SW_SHOWNA } else { SW_HIDE });
            let _ = InvalidateRect(control, None, false);
        }
    }
    for (id, enabled) in [(PREVIOUS, page > 0), (NEXT, page + 1 < pages)] {
        if let Ok(control) = GetDlgItem(h, id) {
            let _ = EnableWindow(control, enabled);
        }
    }
    if let Ok(control) = GetDlgItem(h, PAGE) {
        set_text(control, &format!("{} / {}", page + 1, pages));
    }
    if let Ok(control) = GetDlgItem(h, SUMMARY) {
        set_text(
            control,
            if count == 0 {
                "当前未发现可选择的屏幕，请取消后重试。"
            } else if all {
                "已选择全部屏幕"
            } else if selected == 0 {
                "请至少选择一块屏幕。"
            } else {
                "未连接的已选屏幕会保留，重连后继续生效。"
            },
        );
    }
    if let Ok(control) = GetDlgItem(h, SAVE) {
        let _ = EnableWindow(control, count > 0 && (all || selected > 0));
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_NCCREATE {
        let create = &*(l.0 as *const CREATESTRUCTW);
        let picker = &*create.lpCreateParams.cast::<Rc<Picker>>();
        SetWindowLongPtrW(h, GWLP_USERDATA, Rc::into_raw(Rc::clone(picker)) as isize);
        return LRESULT(1);
    }
    if m == WM_NCDESTROY {
        let ptr = SetWindowLongPtrW(h, GWLP_USERDATA, 0) as *const Picker;
        if !ptr.is_null() {
            let p = Rc::from_raw(ptr);
            p.closing.set(true);
            let _ = enable_owner(&p);
            let _ = PostMessageW(p.callback, p.message, WPARAM(1), LPARAM(h.0 as isize));
        }
        return DefWindowProcW(h, m, wparam, l);
    }
    let Some(p) = state(h) else {
        return DefWindowProcW(h, m, wparam, l);
    };
    match m {
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
            p.dpi.set(new_dpi);
            let new_body = font(p.scale(15), 400);
            let new_title = font(p.scale(20), 600);
            let old_body = p.body.replace(new_body);
            let old_title = p.title.replace(new_title);
            if let Ok(control) = GetDlgItem(h, TITLE_ID) {
                SendMessageW(control, WM_SETFONT, WPARAM(new_title.0 as usize), LPARAM(0));
            }
            for id in [DESC_ID, ALL, PREVIOUS, PAGE, NEXT, SUMMARY, CANCEL, SAVE]
                .into_iter()
                .chain((0..MAX_ROWS).map(|row| FIRST_DISPLAY + row as i32))
            {
                if let Ok(control) = GetDlgItem(h, id) {
                    SendMessageW(control, WM_SETFONT, WPARAM(new_body.0 as usize), LPARAM(0));
                }
            }
            let _ = DeleteObject(old_body);
            let _ = DeleteObject(old_title);
            if l.0 != 0 {
                let suggested = *(l.0 as *const RECT);
                let _ = SetWindowPos(
                    h,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            layout_children(h, &p);
            refresh(h);
            let _ = RedrawWindow(h, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut area = RECT::default();
            let _ = GetClientRect(h, &mut area);
            FillRect(dc, &area, p.brush);
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.secondary);
            SetBkColor(dc, p.colors.bg);
            LRESULT(p.brush.0 as isize)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let page_size = p.page_size.get().max(1);
            if id == CANCEL {
                close(h);
            } else if id == ALL {
                if let Ok(control) = GetDlgItem(h, ALL) {
                    p.all
                        .set(SendMessageW(control, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 != 0);
                }
                refresh(h);
            } else if (FIRST_DISPLAY..FIRST_DISPLAY + page_size as i32).contains(&id) {
                let index = p.page.get() * page_size + (id - FIRST_DISPLAY) as usize;
                if let Ok(control) = GetDlgItem(h, id) {
                    let checked = SendMessageW(control, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 != 0;
                    if let Some(row) = p.rows.borrow_mut().get_mut(index) {
                        row.checked = checked;
                    }
                }
                refresh(h);
            } else if id == PREVIOUS || id == NEXT {
                let pages = p.rows.borrow().len().div_ceil(page_size).max(1);
                p.page.set(if id == PREVIOUS {
                    p.page.get().saturating_sub(1)
                } else {
                    (p.page.get() + 1).min(pages - 1)
                });
                refresh(h);
            } else if id == SAVE {
                let ids = p
                    .rows
                    .borrow()
                    .iter()
                    .filter(|row| row.checked)
                    .map(|row| row.id.clone())
                    .collect::<Vec<_>>();
                if !p.rows.borrow().is_empty() && (p.all.get() || !ids.is_empty()) {
                    *p.result.borrow_mut() = Some(if p.all.get() { None } else { Some(ids) });
                    if PostMessageW(p.callback, p.message, WPARAM(0), LPARAM(h.0 as isize)).is_err()
                    {
                        *p.result.borrow_mut() = None;
                        if let Ok(control) = GetDlgItem(h, SUMMARY) {
                            set_text(control, "无法保存选择，请重试。");
                        }
                    }
                } else {
                    refresh(h);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close(h);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wparam, l),
    }
}

unsafe extern "system" fn control_proc(
    h: HWND,
    m: u32,
    wparam: WPARAM,
    l: LPARAM,
    subclass_id: usize,
    root: usize,
) -> LRESULT {
    if m == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(h, Some(control_proc), subclass_id);
        return DefSubclassProc(h, m, wparam, l);
    }
    if m == WM_PAINT {
        if let Some(p) = state(HWND(root as *mut _)) {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            FillRect(dc, &r, p.brush);
            let id = GetDlgCtrlID(h);
            let enabled = IsWindowEnabled(h).as_bool();
            let focused = GetFocus() == h;
            let ink = if enabled {
                p.colors.ink
            } else {
                p.colors.disabled
            };
            let body_font = p.body.get();
            if id == ALL || id >= FIRST_DISPLAY {
                let checked = SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 != 0;
                let edge = p.scale(20);
                let square = rect(p.scale(2), (r.bottom - edge) / 2, edge, edge);
                let _ = crate::antialias::shape(
                    dc,
                    square,
                    4.0 * p.dpi.get() as f32 / 96.0,
                    Some(if checked {
                        p.colors.primary
                    } else {
                        p.colors.surface
                    }),
                    Some(if focused {
                        p.colors.accent
                    } else {
                        p.colors.border
                    }),
                    false,
                );
                if checked {
                    label(
                        dc,
                        square,
                        "✓",
                        body_font,
                        p.colors.primary_ink,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }
                let mut text_rect = r;
                text_rect.left += p.scale(34);
                label(
                    dc,
                    text_rect,
                    &text(h),
                    body_font,
                    ink,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
                if focused {
                    let inset = p.scale(2);
                    let mut focus_rect = r;
                    let _ = InflateRect(&mut focus_rect, -inset, -inset);
                    let _ = DrawFocusRect(dc, &focus_rect);
                }
            } else {
                let pressed = SendMessageW(h, BM_GETSTATE, WPARAM(0), LPARAM(0)).0 & 4 != 0;
                let primary = id == SAVE;
                let fill = if !enabled {
                    p.colors.bg
                } else if primary {
                    if pressed {
                        p.colors.primary_pressed
                    } else {
                        p.colors.primary
                    }
                } else if pressed {
                    p.colors.pressed
                } else {
                    p.colors.surface
                };
                let _ = crate::antialias::shape(
                    dc,
                    r,
                    6.0 * p.dpi.get() as f32 / 96.0,
                    Some(fill),
                    Some(if focused {
                        p.colors.accent
                    } else {
                        p.colors.border
                    }),
                    false,
                );
                label(
                    dc,
                    r,
                    &text(h),
                    body_font,
                    if primary && enabled {
                        p.colors.primary_ink
                    } else {
                        ink
                    },
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                if focused {
                    let inset = p.scale(4);
                    let mut focus_rect = r;
                    let _ = InflateRect(&mut focus_rect, -inset, -inset);
                    let _ = DrawFocusRect(dc, &focus_rect);
                }
            }
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
    }
    let result = DefSubclassProc(h, m, wparam, l);
    if matches!(
        m,
        WM_SETFOCUS
            | WM_KILLFOCUS
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_KEYDOWN
            | WM_KEYUP
            | BM_SETSTATE
            | BM_SETCHECK
            | WM_ENABLE
    ) {
        let _ = InvalidateRect(h, None, false);
    }
    result
}
