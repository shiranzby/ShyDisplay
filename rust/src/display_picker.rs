//! Themed display selection. Enumeration is supplied by the caller and is read-only.
use crate::{
    antialias::FluentIcon,
    editor_ui::{self, ButtonKind, SectionHeader},
    theme::Palette,
    win::*,
};
use sog::{
    i18n::{self, tr, Locale},
    native::DisplayInfo,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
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
const SS_CENTER: u32 = 1;
const SS_NOPREFIX: u32 = 0x0080;
const SS_CENTERIMAGE: u32 = 0x0200;
const SS_ENDELLIPSIS: u32 = 0x4000;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_CONTROLPARENT.0);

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
    locale: Locale,
    owner: HWND,
    previous_focus: HWND,
    callback: HWND,
    message: u32,
    activate: bool,
    modal: Cell<bool>,
    closing: Cell<bool>,
    colors: Palette,
    brush: HBRUSH,
    surface: HBRUSH,
    footer_brush: HBRUSH,
    body: Cell<HFONT>,
    title: Cell<HFONT>,
    section: Cell<HFONT>,
    hint: Cell<HFONT>,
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
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.footer_brush);
            let _ = DeleteObject(self.body.get());
            let _ = DeleteObject(self.title.get());
            let _ = DeleteObject(self.section.get());
            let _ = DeleteObject(self.hint.get());
        }
    }
}
impl Picker {
    fn scale(&self, value: i32) -> i32 {
        editor_ui::scale(value, self.dpi.get().max(96))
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
        let restore = enable_owner(&p);
        if IsWindow(h).as_bool() {
            let _ = DestroyWindow(h);
        }
        if restore {
            editor_ui::restore_owner(p.owner, p.previous_focus, p.activate);
        }
    } else if IsWindow(h).as_bool() {
        let _ = DestroyWindow(h);
    }
}

fn surface_geometry(client: RECT, dpi: u32) -> (RECT, RECT, i32) {
    let s = |v: i32| editor_ui::scale(v, dpi);
    let pad = s(20);
    let footer_h = s(58);
    let footer_y = (client.bottom - footer_h).max(s(160));
    let card_top = s(74);
    let card_bottom = (footer_y - s(14)).max(card_top + s(120));
    let card = rect(
        pad,
        card_top,
        (client.right - pad * 2).max(s(220)),
        (card_bottom - card_top).max(s(120)),
    );
    let header = rect(
        card.left + s(16),
        card.top + s(12),
        (card.right - card.left - s(32)).max(1),
        s(22),
    );
    (card, header, footer_y)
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
    let locale = i18n::current();
    let test_area = crate::panel::test_workarea(!activate)?;
    register("SOGRustDisplayPicker", Some(proc), HBRUSH::default())?;
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(owner).max(96);
    let s = |v: i32| editor_ui::scale(v, dpi);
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
    let preferred = (s(560), s(308 + 38 * row_count as i32));
    let minimum = (s(400), s(348));
    let (width, height) = fit_window_size(preferred, minimum, work, STYLE, EX_STYLE, dpi)
        .ok_or_else(|| {
            tr(
                locale,
                "屏幕工作区过小，无法显示选屏窗口",
                "Work area is too small for the display picker.",
            )
            .to_string()
        })?;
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
        let friendly = editor_ui::display_friendly_name(
            &display.name,
            &display.source,
            display.internal,
            None,
            locale,
        );
        rows.push(Row {
            id: display.id,
            label: friendly,
            checked,
        });
    }
    if let Some(ids) = &selected {
        for id in ids {
            if !rows.iter().any(|row| row.id.eq_ignore_ascii_case(id)) {
                let offline = match locale {
                    Locale::Zh => format!("未连接 · {id}"),
                    Locale::En => format!("Offline · {id}"),
                };
                rows.push(Row {
                    id: id.clone(),
                    label: offline,
                    checked: true,
                });
            }
        }
    }
    let picker = Rc::new(Picker {
        scope,
        locale,
        owner,
        previous_focus: GetFocus(),
        callback,
        message,
        activate,
        modal: Cell::new(false),
        closing: Cell::new(false),
        colors,
        brush: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(colors)),
        body: Cell::new(font(s(14), 400)),
        title: Cell::new(font(s(20), 600)),
        section: Cell::new(font(s(14), 600)),
        hint: Cell::new(font(s(12), 400)),
        dpi: Cell::new(dpi),
        all: Cell::new(selected.is_none()),
        page: Cell::new(0),
        page_size: Cell::new(row_count),
        rows: RefCell::new(rows),
        result: RefCell::new(None),
    });
    let caption = wide(tr(locale, "选择控制的屏幕", "Select Target Displays"));
    let h = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustDisplayPicker"),
        PCWSTR(caption.as_ptr()),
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
        let old_body = picker.body.replace(font(picker.scale(14), 400));
        let old_title = picker.title.replace(font(picker.scale(20), 600));
        let old_sec = picker.section.replace(font(picker.scale(14), 600));
        let old_hint = picker.hint.replace(font(picker.scale(12), 400));
        for handle in [old_body, old_title, old_sec, old_hint] {
            let _ = DeleteObject(handle);
        }
    }
    editor_ui::apply_chrome(h, colors);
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
    Ok(child)
}

unsafe fn layout_children(h: HWND, p: &Picker) {
    let dpi = p.dpi.get().max(96);
    let s = |v: i32| editor_ui::scale(v, dpi);
    let mut client = RECT::default();
    if GetClientRect(h, &mut client).is_err() {
        return;
    }
    let _redraw = WindowRedrawBatch::new(h);
    let width = client.right;
    let pad = s(20);
    let inner_w = (width - pad * 2).max(s(160));
    let (card, header, footer_y) = surface_geometry(client, dpi);
    let card_x = card.left + s(16);
    let card_w = (card.right - card.left - s(32)).max(s(140));
    let nav_h = s(30);
    let nav_y = card.bottom - s(12) - nav_h;
    let all_y = header.bottom + s(10);
    let all_h = s(32);
    let first_y = all_y + all_h + s(6);
    let row_step = s(36);
    let avail_rows_h = (nav_y - s(10) - first_y).max(row_step);
    let page_size = ((avail_rows_h / row_step).max(1) as usize).min(MAX_ROWS);
    p.page_size.set(page_size);

    let mv = |id: i32, r: RECT| {
        if let Ok(control) = GetDlgItem(h, id) {
            let _ = MoveWindow(
                control,
                r.left,
                r.top,
                (r.right - r.left).max(1),
                (r.bottom - r.top).max(1),
                false,
            );
        }
    };
    mv(TITLE_ID, rect(pad, s(12), inner_w, s(28)));
    mv(DESC_ID, rect(pad, s(42), inner_w, s(22)));
    mv(ALL, rect(card_x, all_y, card_w, all_h));
    for row in 0..MAX_ROWS {
        mv(
            FIRST_DISPLAY + row as i32,
            rect(card_x, first_y + row_step * row as i32, card_w, s(32)),
        );
    }
    let nav_btn_w = s(84);
    mv(PREVIOUS, rect(card_x, nav_y, nav_btn_w, nav_h));
    mv(
        PAGE,
        rect(
            card_x + nav_btn_w + s(8),
            nav_y,
            (card_w - nav_btn_w * 2 - s(16)).max(s(48)),
            nav_h,
        ),
    );
    mv(
        NEXT,
        rect(card.right - s(16) - nav_btn_w, nav_y, nav_btn_w, nav_h),
    );

    let btn_h = s(32);
    let btn_y = footer_y + (client.bottom - footer_y - btn_h) / 2;
    let btn_w = s(88);
    let gap = s(8);
    let cancel_x = width - pad - btn_w;
    let save_x = cancel_x - gap - btn_w;
    let summary_w = (save_x - pad - s(12)).max(s(80));
    mv(SUMMARY, rect(pad, btn_y, summary_w, btn_h));
    mv(SAVE, rect(save_x, btn_y, btn_w, btn_h));
    mv(CANCEL, rect(cancel_x, btn_y, btn_w, btn_h));
}

unsafe fn children(h: HWND) -> Result<(), String> {
    let p = state(h).ok_or("选屏窗口状态缺失")?;
    let locale = p.locale;
    let (title_text, description) = match p.scope {
        DisplayScope::Simulated => (
            tr(locale, "选择模拟熄屏范围", "Simulated Screen-Off Scope"),
            tr(
                locale,
                "模拟熄屏仅控制所选屏幕，恢复时写回原亮度。",
                "Simulated screen-off controls only the selected displays and restores their levels.",
            ),
        ),
        DisplayScope::Physical => (
            tr(locale, "选择物理熄屏范围", "Physical Monitor Power Scope"),
            tr(
                locale,
                "此范围供 DDC/CI 路径使用。Windows 系统休眠作用于全部屏幕。",
                "Used by DDC/CI power control. Windows display sleep applies to all screens.",
            ),
        ),
        DisplayScope::BrightnessKeys => (
            tr(locale, "选择调光快捷键范围", "Brightness Hotkey Scope"),
            tr(
                locale,
                "固定亮度、增减亮度与循环快捷键均控制所选屏幕。",
                "Fixed, step, and cycle brightness hotkeys apply to the selected displays.",
            ),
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
    let desc = add(
        h,
        DESC_ID,
        description,
        w!("STATIC"),
        SS_NOPREFIX | SS_ENDELLIPSIS,
        empty,
    )?;
    SendMessageW(desc, WM_SETFONT, WPARAM(p.hint.get().0 as usize), LPARAM(0));
    add(
        h,
        ALL,
        tr(
            locale,
            "全部屏幕（包含以后连接的屏幕）",
            "All displays (including future displays)",
        ),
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
        tr(locale, "上一页", "Previous"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        empty,
    )?;
    let page = add(
        h,
        PAGE,
        "",
        w!("STATIC"),
        SS_CENTER | SS_CENTERIMAGE | SS_NOPREFIX,
        empty,
    )?;
    SendMessageW(page, WM_SETFONT, WPARAM(p.hint.get().0 as usize), LPARAM(0));
    add(
        h,
        NEXT,
        tr(locale, "下一页", "Next"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        empty,
    )?;
    let summary = add(
        h,
        SUMMARY,
        "",
        w!("STATIC"),
        SS_NOPREFIX | SS_CENTERIMAGE | SS_ENDELLIPSIS,
        empty,
    )?;
    SendMessageW(
        summary,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );
    add(
        h,
        SAVE,
        tr(locale, "保存", "Save"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
        empty,
    )?;
    add(
        h,
        CANCEL,
        tr(locale, "取消", "Cancel"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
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
    let locale = p.locale;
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
        let summary_text = if count == 0 {
            tr(
                locale,
                "当前未发现可选择的屏幕，请取消后重试。",
                "No selectable displays found.",
            )
            .to_string()
        } else if all {
            tr(locale, "已选择全部屏幕", "All displays selected").to_string()
        } else if selected == 0 {
            tr(
                locale,
                "请至少选择一块屏幕。",
                "Select at least one display.",
            )
            .to_string()
        } else {
            match locale {
                Locale::Zh => format!("已选择 {selected} 块屏幕；未连接屏幕重连后继续生效。"),
                Locale::En => {
                    format!("{selected} display(s) selected; offline ones persist on reconnect.")
                }
            }
        };
        set_text(control, &summary_text);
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
            if p.modal.replace(false) {
                editor_ui::restore_owner(p.owner, p.previous_focus, p.activate);
            }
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
            let new_body = font(p.scale(14), 400);
            let new_title = font(p.scale(20), 600);
            let new_sec = font(p.scale(14), 600);
            let new_hint = font(p.scale(12), 400);
            let old_body = p.body.replace(new_body);
            let old_title = p.title.replace(new_title);
            let old_sec = p.section.replace(new_sec);
            let old_hint = p.hint.replace(new_hint);
            for (id, f) in [
                (TITLE_ID, new_title),
                (DESC_ID, new_hint),
                (PAGE, new_hint),
                (SUMMARY, new_hint),
            ] {
                if let Ok(control) = GetDlgItem(h, id) {
                    SendMessageW(control, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(0));
                }
            }
            for id in [ALL, PREVIOUS, NEXT, CANCEL, SAVE]
                .into_iter()
                .chain((0..MAX_ROWS).map(|row| FIRST_DISPLAY + row as i32))
            {
                if let Ok(control) = GetDlgItem(h, id) {
                    SendMessageW(control, WM_SETFONT, WPARAM(new_body.0 as usize), LPARAM(0));
                }
            }
            for handle in [old_body, old_title, old_sec, old_hint] {
                let _ = DeleteObject(handle);
            }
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
            let mut client = RECT::default();
            let _ = GetClientRect(h, &mut client);
            let dpi = p.dpi.get().max(96);
            let (card, header, footer_y) = surface_geometry(client, dpi);
            let headers = [SectionHeader {
                area: header,
                title: tr(p.locale, "可用显示器", "Available Displays"),
                icon: Some(FluentIcon::Display),
            }];
            editor_ui::paint_surface_ex(
                h,
                p.colors,
                dpi,
                &[card],
                &headers,
                p.section.get(),
                Some(footer_y),
            );
            LRESULT(0)
        }
        WM_NOTIFY => {
            if l.0 != 0 {
                let hdr = &*(l.0 as *const NMHDR);
                if hdr.code == NM_CUSTOMDRAW {
                    let draw = &*(l.0 as *const NMCUSTOMDRAW);
                    let id = hdr.idFrom as i32;
                    let (kind, on_card, backdrop) = if id == ALL || id >= FIRST_DISPLAY {
                        (ButtonKind::Checkbox, true, p.colors.surface)
                    } else if id == PREVIOUS || id == NEXT {
                        (ButtonKind::Secondary, true, p.colors.surface)
                    } else if id == SAVE {
                        (ButtonKind::Primary, false, editor_ui::footer_bg(p.colors))
                    } else if id == CANCEL {
                        (ButtonKind::Secondary, false, editor_ui::footer_bg(p.colors))
                    } else {
                        return DefWindowProcW(h, m, wparam, l);
                    };
                    return editor_ui::custom_draw_button_with_backdrop(
                        draw,
                        p.colors,
                        p.dpi.get().max(96),
                        p.body.get(),
                        kind,
                        on_card,
                        backdrop,
                    );
                }
            }
            DefWindowProcW(h, m, wparam, l)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            let id = GetDlgCtrlID(HWND(l.0 as *mut _));
            if id == PAGE {
                SetTextColor(dc, p.colors.secondary);
                SetBkColor(dc, p.colors.surface);
                return LRESULT(p.surface.0 as isize);
            }
            if id == SUMMARY {
                SetTextColor(dc, p.colors.secondary);
                SetBkColor(dc, editor_ui::footer_bg(p.colors));
                return LRESULT(p.footer_brush.0 as isize);
            }
            SetTextColor(
                dc,
                if id == TITLE_ID {
                    p.colors.ink
                } else {
                    p.colors.secondary
                },
            );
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
                            set_text(
                                control,
                                tr(
                                    p.locale,
                                    "无法保存选择，请重试。",
                                    "Failed to save selection. Please retry.",
                                ),
                            );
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
