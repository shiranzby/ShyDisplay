use crate::{app, editor_ui, panel, theme::Palette, win::*};
use sog::{
    config::{valid_display_id, Config},
    native::DisplayInfo,
    sdr_white::{Action, Update},
};
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};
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

const DISPLAY_LABEL: i32 = 370;
const DISPLAY: i32 = 371;
const READING: i32 = 372;
const TARGET_LABEL: i32 = 377;
const TARGET: i32 = 373;
const STATUS: i32 = 374;
const REFRESH: i32 = 375;
const RESTORE: i32 = 376;
const LABEL: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_CONTROLPARENT.0);
static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

struct Editor {
    owner: HWND,
    owner_focus: HWND,
    palette: Palette,
    font: Cell<HFONT>,
    dpi: Cell<u32>,
    background: HBRUSH,
    surface: HBRUSH,
    displays: Vec<(String, String)>,
    selected: Cell<usize>,
    request: Cell<Option<(u64, Action)>>,
    update: RefCell<Option<Update>>,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.font.get());
            let _ = DeleteObject(self.background);
            let _ = DeleteObject(self.surface);
        }
    }
}

unsafe fn editor(hwnd: HWND) -> Option<Rc<Editor>> {
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Editor;
    if state.is_null() {
        return None;
    }
    // Native messages can synchronously close the window while a handler runs.
    Rc::increment_strong_count(state);
    Some(Rc::from_raw(state))
}

unsafe fn control(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id).unwrap_or_default()
}

pub(crate) unsafe fn show(
    owner: HWND,
    displays: &[DisplayInfo],
    cfg: &Config,
    palette: Palette,
    test: bool,
) -> Result<HWND, String> {
    let mut rows = Vec::<(String, String)>::new();
    for display in displays
        .iter()
        .filter(|display| valid_display_id(&display.id))
    {
        let device_id = format!("hdr:{}", display.id);
        if rows
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&device_id))
        {
            return Err("显示器身份重复，请刷新显示器后重试".into());
        }
        let name = cfg
            .display_preference_for(&display.id)
            .map(|preference| preference.name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or(&display.name);
        let source = display
            .source
            .rsplit("DISPLAY")
            .next()
            .unwrap_or(&display.source);
        let kind = if display.internal { "内置" } else { "外接" };
        rows.push((device_id, format!("屏幕 {source} · {kind} · {name}")));
    }
    if rows.is_empty() {
        return Err("当前没有可识别的显示器".into());
    }

    let work = if let Some(area) = panel::test_workarea(test)? {
        area
    } else {
        window_work_area(owner)?
    };
    let dpi = GetDpiForWindow(owner).max(96);
    let scale = |value: i32| (i64::from(value) * i64::from(dpi) / 96) as i32;
    let (width, height) = fit_window_size(
        (scale(504), scale(332)),
        (scale(384), scale(316)),
        work,
        STYLE,
        EX_STYLE,
        dpi,
    )
    .ok_or("当前显示区域过小，无法打开 SDR 白级设置")?;

    register("SOGRustSdrEditor", Some(proc), HBRUSH::default())?;
    let state = Rc::new(Editor {
        owner,
        owner_focus: GetFocus(),
        palette,
        font: Cell::new(font(scale(15), 400)),
        dpi: Cell::new(dpi),
        background: CreateSolidBrush(palette.bg),
        surface: CreateSolidBrush(palette.surface),
        displays: rows,
        selected: Cell::new(0),
        request: Cell::new(None),
        update: RefCell::new(None),
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustSdrEditor"),
        w!("SDR 白级"),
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
        let old_font = state
            .font
            .replace(font((15i64 * i64::from(actual_dpi) / 96) as i32, 400));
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
        return Err("SDR 白级设置窗口已关闭".into());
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
    let right = client.right - x;
    let width = (right - x).max(s(120));
    let bottom = client.bottom - s(64);
    let mv = |id: i32, r: RECT| {
        let h = control(hwnd, id);
        if !h.0.is_null() {
            let _ = MoveWindow(h, r.left, r.top, r.right - r.left, r.bottom - r.top, true);
        }
    };
    mv(DISPLAY_LABEL, rect(x, s(18), width, s(24)));
    mv(DISPLAY, rect(x, s(44), width, s(188)));
    mv(READING, rect(x, s(94), width, s(24)));
    mv(TARGET_LABEL, rect(x, s(126), width, s(24)));
    mv(TARGET, rect(x, s(154), s(100), s(44)));
    mv(IDOK.0, rect(x + s(112), s(154), s(88), s(44)));
    mv(STATUS, rect(x, s(208), width, (bottom - s(214)).max(s(24))));
    mv(REFRESH, rect(x, bottom, s(96), s(44)));
    mv(RESTORE, rect(x + s(108), bottom, s(96), s(44)));
    mv(IDCANCEL.0, rect(right - s(96), bottom, s(96), s(44)));
    editor_ui::style_edit(
        control(hwnd, TARGET),
        state.palette,
        dpi,
        state.font.get(),
        false,
    );
}

unsafe fn children(hwnd: HWND, state: &Editor) -> Result<(), String> {
    let empty = rect(0, 0, 10, 10);
    let add = |id: i32, class, caption: &str, style, area: RECT| {
        if state.closing.get() {
            return Err("SDR 白级设置窗口已关闭".to_owned());
        }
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
    };
    add(DISPLAY_LABEL, w!("STATIC"), "显示器", LABEL, empty)?;
    let picker = add(
        DISPLAY,
        w!("COMBOBOX"),
        "",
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
            return Err("无法填充 SDR 白级的显示器列表".into());
        }
    }
    SendMessageW(picker, CB_SETCURSEL, WPARAM(0), LPARAM(0));
    add(READING, w!("STATIC"), "", LABEL, empty)?;
    add(
        TARGET_LABEL,
        w!("STATIC"),
        "目标白级（80–480 nit，每步 4 nit）",
        LABEL,
        empty,
    )?;
    let edit = add(
        TARGET,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
        empty,
    )?;
    SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    add(
        IDOK.0,
        w!("BUTTON"),
        "应用",
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
        empty,
    )?;
    add(STATUS, w!("STATIC"), "", LABEL, empty)?;
    for (id, name) in [
        (REFRESH, "刷新读数"),
        (RESTORE, "恢复原值"),
        (IDCANCEL.0, "关闭"),
    ] {
        add(id, w!("BUTTON"), name, WS_TABSTOP, empty)?;
    }
    layout(hwnd, state);
    render(hwnd, state, true);
    Ok(())
}

fn target_nits(input: &str) -> Option<u32> {
    input
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|nits| (80..=480).contains(nits) && nits.is_multiple_of(4))
}

fn nearest_step_nits(raw: u32) -> u32 {
    (((u64::from(raw) + 25) / 50) * 4).clamp(80, 480) as u32
}

unsafe fn render(hwnd: HWND, state: &Editor, reset_input: bool) {
    let _batch = WindowRedrawBatch::new(hwnd);
    let pending = state.request.get().map(|(_, action)| action);
    let (raw, writable, restore, message) = {
        let update = state.update.borrow();
        (
            update.as_ref().and_then(|update| update.raw),
            update
                .as_ref()
                .is_some_and(|update| update.writable && !update.pending),
            update.as_ref().is_some_and(|update| update.pending),
            match pending {
                Some(Action::Refresh) => "正在读取 SDR 白级…".into(),
                Some(Action::Set { .. }) => "正在应用并核对 SDR 白级…".into(),
                Some(Action::SetNits(_)) | Some(Action::OffsetNits(_)) => {
                    "正在应用并核对 SDR 白级…".into()
                }
                Some(Action::Restore) => "正在恢复并核对 SDR 白级…".into(),
                None => update
                    .as_ref()
                    .map_or_else(String::new, |update| update.message.clone()),
            },
        )
    };
    let reading = raw.map_or_else(
        || "当前白级未读取".into(),
        |raw| format!("当前白级  {:.2} nit", f64::from(raw) * 80.0 / 1000.0),
    );
    set_text(control(hwnd, READING), &reading);
    set_text(control(hwnd, STATUS), &message);
    if reset_input {
        let value = raw
            .map(|raw| nearest_step_nits(raw).to_string())
            .unwrap_or_default();
        set_text(control(hwnd, TARGET), &value);
    }
    let idle = pending.is_none();
    for (id, enabled) in [
        (DISPLAY, idle),
        (REFRESH, idle),
        (TARGET, idle && writable && raw.is_some()),
        (IDOK.0, idle && writable && raw.is_some()),
        (RESTORE, idle && restore),
    ] {
        if state.closing.get() {
            break;
        }
        let _ = EnableWindow(control(hwnd, id), enabled);
    }
}

unsafe fn submit(hwnd: HWND, state: &Editor, action: Action) {
    if state.closing.get() || state.request.get().is_some() {
        return;
    }
    let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
    let device_id = state.displays[state.selected.get()].0.clone();
    state.request.set(Some((ticket, action)));
    render(hwnd, state, false);
    if state.closing.get() {
        return;
    }
    if let Err(error) = app::submit_sdr_editor(hwnd, ticket, device_id, action) {
        state.request.set(None);
        render(hwnd, state, false);
        if !state.closing.get() {
            set_text(control(hwnd, STATUS), &error);
        }
    }
}

pub(crate) unsafe fn still_connected(hwnd: HWND, displays: &[DisplayInfo]) -> bool {
    editor(hwnd).is_some_and(|state| {
        let Some((selected_id, _)) = state.displays.get(state.selected.get()) else {
            return false;
        };
        displays
            .iter()
            .any(|display| selected_id.eq_ignore_ascii_case(&format!("hdr:{}", display.id)))
    })
}

pub(crate) unsafe fn refresh(hwnd: HWND) {
    if let Some(state) = editor(hwnd) {
        submit(hwnd, &state, Action::Refresh);
    }
}

pub(crate) unsafe fn invalidate(hwnd: HWND) {
    if let Some(state) = editor(hwnd) {
        close(hwnd, &state);
    }
}

pub(crate) unsafe fn complete(hwnd: HWND, ticket: u64, update: Update) {
    let Some(state) = editor(hwnd).filter(|state| {
        !state.closing.get()
            && state
                .request
                .get()
                .is_some_and(|(active, _)| active == ticket)
    }) else {
        return;
    };
    let reset_input = true;
    state.request.set(None);
    state.update.replace(Some(update));
    render(hwnd, &state, reset_input);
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
    let activate = GetForegroundWindow() == hwnd;
    let restore = enable_owner(state);
    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == std::ptr::from_ref(state) as isize {
        let _ = DestroyWindow(hwnd);
    }
    if restore {
        editor_ui::restore_owner(state.owner, state.owner_focus, activate);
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
            app::sdr_editor_closed(hwnd);
            if state.modal.replace(false) {
                editor_ui::restore_owner(state.owner, state.owner_focus, false);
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
            let new_font = font((15i64 * i64::from(new_dpi) / 96) as i32, 400);
            let old_font = state.font.replace(new_font);
            for id in [
                DISPLAY_LABEL,
                DISPLAY,
                READING,
                TARGET_LABEL,
                TARGET,
                IDOK.0,
                STATUS,
                REFRESH,
                RESTORE,
                IDCANCEL.0,
            ] {
                let h = control(hwnd, id);
                if !h.0.is_null() {
                    SendMessageW(h, WM_SETFONT, WPARAM(new_font.0 as usize), LPARAM(0));
                }
            }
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
            if (id, notification) == (IDCANCEL.0, BN_CLICKED) {
                close(hwnd, &state);
                return LRESULT(0);
            }
            if state.closing.get() || state.request.get().is_some() {
                return LRESULT(0);
            }
            match (id, notification) {
                (DISPLAY, CBN_SELCHANGE) => {
                    let index =
                        SendMessageW(control(hwnd, DISPLAY), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    if (0..state.displays.len() as isize).contains(&index)
                        && state.selected.get() != index as usize
                    {
                        state.selected.set(index as usize);
                        state.update.replace(None);
                        set_text(control(hwnd, TARGET), "");
                        submit(hwnd, &state, Action::Refresh);
                    }
                }
                (REFRESH, BN_CLICKED) => submit(hwnd, &state, Action::Refresh),
                (RESTORE, BN_CLICKED) if IsWindowEnabled(control(hwnd, RESTORE)).as_bool() => {
                    submit(hwnd, &state, Action::Restore);
                }
                (id, BN_CLICKED)
                    if id == IDOK.0 && IsWindowEnabled(control(hwnd, id)).as_bool() =>
                {
                    let expected_raw = state
                        .update
                        .borrow()
                        .as_ref()
                        .filter(|update| update.writable && !update.pending)
                        .and_then(|update| update.raw);
                    if let Some(expected_raw) = expected_raw {
                        let edit = control(hwnd, TARGET);
                        if let Some(nits) = target_nits(&text(edit)) {
                            submit(hwnd, &state, Action::Set { nits, expected_raw });
                        } else {
                            set_text(
                                control(hwnd, STATUS),
                                "请输入 80–480 nit 的整数，步长为 4 nit。",
                            );
                            let _ = SetFocus(edit);
                        }
                    }
                }
                _ => {}
            }
        }
        WM_CLOSE => close(hwnd, &state),
        WM_DESTROY => state.closing.set(true),
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, state.palette.ink);
            let (color, brush) = if msg == WM_CTLCOLORSTATIC {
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

#[cfg(test)]
mod tests {
    use super::{nearest_step_nits, target_nits};

    #[test]
    fn white_level_input_preserves_nits_and_rejects_out_of_step_values() {
        for nits in [80, 84, 252, 476, 480] {
            assert_eq!(target_nits(&nits.to_string()), Some(nits));
        }
        for input in ["", "79", "81", "100.5", "479", "481", "-4"] {
            assert_eq!(target_nits(input), None);
        }
    }

    #[test]
    fn non_step_raw_white_level_rounds_to_nearest_four_nit_step_within_bounds() {
        assert_eq!(nearest_step_nits(1000), 80);
        assert_eq!(nearest_step_nits(1763), 140);
        assert_eq!(nearest_step_nits(1775), 144);
        assert_eq!(nearest_step_nits(3000), 240);
        assert_eq!(nearest_step_nits(6000), 480);
        assert_eq!(nearest_step_nits(0), 80);
        assert_eq!(nearest_step_nits(9000), 480);
    }
}
