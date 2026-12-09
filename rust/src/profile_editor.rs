//! Native editor for foreground-application brightness profiles.
use crate::{
    app,
    editor_ui::{self, ButtonKind},
    theme::Palette,
    win::*,
};
use sog::{
    i18n::t,
    profile::{self, AppProfile},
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
            Controls::{SetWindowTheme, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

const LIST: i32 = 1;
const NAME: i32 = 2;
const PATHS: i32 = 3;
const ENABLED: i32 = 4;
const NEW: i32 = 5;
const DELETE: i32 = 6;
const SAVE: i32 = 7;
const CLOSE: i32 = 8;
const STATUS: i32 = 9;
const VALUES: i32 = 10;
const TIMER_SAVE: usize = 1;
const MAX_PROFILES: usize = 64;
const STATIC_LITERAL: u32 = 0x0080; // SS_NOPREFIX
const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;

struct Editor {
    owner: HWND,
    focus: HWND,
    dir: PathBuf,
    colors: Palette,
    brush: HBRUSH,
    surface: HBRUSH,
    dpi: Cell<u32>,
    body: Cell<HFONT>,
    title: Cell<HFONT>,
    section: Cell<HFONT>,
    hint: Cell<HFONT>,
    profiles: RefCell<Vec<AppProfile>>,
    new_profile: RefCell<Option<AppProfile>>,
    selected: Cell<isize>,
    pending: RefCell<Option<PendingSave>>,
    name: Cell<HWND>,
    paths: Cell<HWND>,
    values: Cell<HWND>,
    enabled: Cell<HWND>,
    list: Cell<HWND>,
    status: Cell<HWND>,
    activate: bool,
    modal: Cell<bool>,
    closing: Cell<bool>,
}

struct PendingSave {
    result: mpsc::Receiver<Result<Vec<AppProfile>, String>>,
    selected: isize,
    from_draft: bool,
    message: &'static str,
}

struct EditorDraft {
    name: String,
    paths: Vec<String>,
    values: BTreeMap<String, u32>,
    enabled: bool,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.surface);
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
    Rc::increment_strong_count(pointer);
    Some(Rc::from_raw(pointer))
}

pub(crate) unsafe fn saving(h: HWND) -> bool {
    state(h).is_some_and(|editor| editor.pending.borrow().is_some())
}

fn scale_px(v: i32, dpi: u32) -> i32 {
    (i64::from(v) * i64::from(dpi) / 96) as i32
}

unsafe fn control(h: HWND, id: i32) -> HWND {
    GetDlgItem(h, id).unwrap_or_default()
}

unsafe fn add(
    h: HWND,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: u32,
    rect: RECT,
) -> Result<HWND, String> {
    let p = state(h).ok_or("应用规则窗口状态缺失")?;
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
    if class == w!("BUTTON") || class == w!("LISTBOX") {
        let _ = SetWindowTheme(
            child,
            if p.colors.dark {
                w!("DarkMode_Explorer")
            } else {
                w!("Explorer")
            },
            PCWSTR::null(),
        );
    }
    Ok(child)
}

pub unsafe fn show(
    owner: HWND,
    dir: PathBuf,
    colors: Palette,
    activate: bool,
) -> Result<HWND, String> {
    let profiles = profile::load(&dir)?;
    let area = match crate::panel::test_workarea(!activate)? {
        Some(area) => area,
        None => window_work_area(owner)?,
    };
    register("SOGRustProfileEditor", Some(proc), HBRUSH::default())?;
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(owner).max(96);
    let s = |v: i32| scale_px(v, dpi);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME;
    // 双卡片布局：左栏规则列表，右栏规则配置，底部独立状态行与操作栏。
    let (width, height) = fit_window_size(
        (s(760), s(540)),
        (s(640), s(500)),
        area,
        style,
        ex_style,
        dpi,
    )
    .ok_or("当前显示区域过小，无法打开应用亮度规则。")?;
    let data = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        dir,
        colors,
        brush: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        dpi: Cell::new(dpi),
        body: Cell::new(font(s(14), 400)),
        title: Cell::new(font(s(20), 600)),
        section: Cell::new(font(s(14), 600)),
        hint: Cell::new(font(s(13), 400)),
        profiles: RefCell::new(profiles),
        new_profile: RefCell::new(None),
        selected: Cell::new(-1),
        pending: RefCell::new(None),
        name: Cell::new(HWND::default()),
        paths: Cell::new(HWND::default()),
        values: Cell::new(HWND::default()),
        enabled: Cell::new(HWND::default()),
        list: Cell::new(HWND::default()),
        status: Cell::new(HWND::default()),
        activate,
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let h = CreateWindowExW(
        ex_style,
        w!("SOGRustProfileEditor"),
        PCWSTR(wide(t("应用亮度规则", "App Brightness Profiles")).as_ptr()),
        style,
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
            if let Some(button) = [NEW, SAVE, CLOSE]
                .iter()
                .find_map(|id| GetDlgItem(h, *id).ok())
            {
                let _ = SetFocus(button);
            }
        }
    }
    if data.closing.get() {
        Err("应用规则窗口已关闭。".into())
    } else {
        Ok(h)
    }
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [(RECT, &'static str); 2], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(20);
    let top = s(76);
    let divider_y = (client.bottom - s(88)).max(top + s(300));
    let card_h = (divider_y - s(12) - top).max(s(120));
    let left_w = s(280).min(((client.right - pad * 2) * 2 / 5).max(s(220)));
    let gap = s(14);
    let left_card = rect(pad, top, left_w, card_h);
    let right_x = left_card.right + gap;
    let right_w = (client.right - pad - right_x).max(s(220));
    let right_card = rect(right_x, top, right_w, card_h);
    let headers = [
        (
            rect(left_card.left + s(16), top + s(12), left_w - s(32), s(20)),
            t("规则列表", "Profiles"),
        ),
        (
            rect(right_card.left + s(16), top + s(12), right_w - s(32), s(20)),
            t("规则详情", "Profile details"),
        ),
    ];
    ([left_card, right_card], headers, divider_y)
}

unsafe fn layout(h: HWND, p: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(h, &mut client).is_err() {
        return;
    }
    let dpi = p.dpi.get();
    let s = |v: i32| scale_px(v, dpi);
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
    let ([left_card, right_card], _, divider_y) = card_geometry(client, dpi);
    let inner = s(16);
    let field_x = right_card.left + inner;
    let field_w = (right_card.right - right_card.left - inner * 2).max(1);
    let footer_btn_y = client.bottom - s(48);
    let btn_h = s(34);
    let right_edge = client.right - pad;

    mv(20, rect(pad, s(14), (client.right - pad * 2).max(1), s(28)));
    mv(21, rect(pad, s(44), (client.right - pad * 2).max(1), s(22)));
    mv(
        LIST,
        rect(
            left_card.left + inner,
            left_card.top + s(40),
            (left_card.right - left_card.left - inner * 2).max(1),
            (left_card.bottom - left_card.top - s(54)).max(1),
        ),
    );
    mv(22, rect(field_x, right_card.top + s(42), field_w, s(20)));
    mv(NAME, rect(field_x, right_card.top + s(66), field_w, s(28)));
    mv(23, rect(field_x, right_card.top + s(110), field_w, s(20)));
    mv(
        PATHS,
        rect(field_x, right_card.top + s(134), field_w, s(28)),
    );
    mv(24, rect(field_x, right_card.top + s(178), field_w, s(20)));
    mv(
        VALUES,
        rect(field_x, right_card.top + s(202), field_w, s(28)),
    );
    mv(
        ENABLED,
        rect(field_x, right_card.top + s(246), field_w, s(30)),
    );
    SendMessageW(
        control(h, LIST),
        LB_SETITEMHEIGHT,
        WPARAM(0),
        LPARAM(s(24) as isize),
    );
    mv(
        STATUS,
        rect(
            pad,
            divider_y + s(8),
            (client.right - pad * 2).max(1),
            (footer_btn_y - divider_y - s(12)).max(s(18)),
        ),
    );
    mv(NEW, rect(pad, footer_btn_y, s(96), btn_h));
    mv(DELETE, rect(pad + s(106), footer_btn_y, s(96), btn_h));
    mv(SAVE, rect(right_edge - s(218), footer_btn_y, s(104), btn_h));
    mv(
        CLOSE,
        rect(right_edge - s(104), footer_btn_y, s(104), btn_h),
    );
    for edit_id in [NAME, PATHS, VALUES] {
        editor_ui::style_edit(control(h, edit_id), p.colors, dpi, p.body.get(), true);
    }
    let _ = RedrawWindow(
        h,
        None,
        None,
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(h: HWND) -> Result<(), String> {
    let p = state(h).ok_or("应用规则窗口状态缺失")?;
    let zero = rect(0, 0, 1, 1);
    let title = add(
        h,
        20,
        t("应用亮度规则", "App Brightness Profiles"),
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
        21,
        t(
            "当匹配的前台程序激活时自动应用逐屏亮度；规则仅在自动化启用时生效。",
            "Apply per-display brightness when matching apps are focused while automation is enabled.",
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
    let list = add(
        h,
        LIST,
        "",
        w!("LISTBOX"),
        WS_TABSTOP.0 | WS_BORDER.0 | LBS_NOTIFY as u32 | WS_VSCROLL.0,
        zero,
    )?;
    let name = add(
        h,
        NAME,
        "",
        w!("EDIT"),
        WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
        zero,
    )?;
    let paths = add(
        h,
        PATHS,
        "",
        w!("EDIT"),
        WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
        zero,
    )?;
    let values = add(
        h,
        VALUES,
        "",
        w!("EDIT"),
        WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
        zero,
    )?;
    let enabled = add(
        h,
        ENABLED,
        t("启用此规则", "Enable this profile"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
        zero,
    )?;
    for (id, caption) in [
        (22, t("规则名称", "Profile name")),
        (
            23,
            t(
                "匹配路径（用分号分隔）",
                "Executable paths (semicolon-separated)",
            ),
        ),
        (
            24,
            t(
                "亮度目标（设备ID=百分比，用分号分隔）",
                "Brightness targets (deviceId=percent; ...)",
            ),
        ),
    ] {
        add(h, id, caption, w!("STATIC"), STATIC_LITERAL, zero)?;
    }
    let status = add(h, STATUS, "", w!("STATIC"), STATIC_LITERAL, zero)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );
    add(
        h,
        NEW,
        t("新建", "New"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;
    add(
        h,
        DELETE,
        t("删除", "Delete"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;
    add(
        h,
        SAVE,
        t("保存规则", "Save profile"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
        zero,
    )?;
    add(
        h,
        CLOSE,
        t("关闭", "Close"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;
    p.list.set(list);
    p.name.set(name);
    p.paths.set(paths);
    p.values.set(values);
    p.enabled.set(enabled);
    p.status.set(status);
    Ok(())
}

unsafe fn refresh(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let list = p.list.get();
    if list.0.is_null() {
        return;
    }
    let _redraw = WindowRedrawBatch::new(h);
    let index = p.selected.get();
    let (mut labels, selected) = {
        let profiles = p.profiles.borrow();
        let draft = p.new_profile.borrow();
        let labels = profiles
            .iter()
            .map(|profile| {
                format!(
                    "{} · {}",
                    profile.name,
                    if profile.enabled { "启用" } else { "停用" }
                )
            })
            .collect::<Vec<_>>();
        let selected = if index >= 0 && index as usize == profiles.len() {
            draft.clone()
        } else if index >= 0 {
            profiles.get(index as usize).cloned()
        } else {
            None
        };
        (labels, selected)
    };
    if p.new_profile.borrow().is_some() {
        labels.push("新规则 · 草稿".into());
    }
    let _ = SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for label in labels {
        let _ = SendMessageW(
            list,
            LB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&label).as_ptr() as isize),
        );
    }
    if let Some(profile) = selected {
        let _ = SendMessageW(list, LB_SETCURSEL, WPARAM(index as usize), LPARAM(0));
        set_text(p.name.get(), &profile.name);
        set_text(p.paths.get(), &profile.app_paths.join(";"));
        set_text(
            p.values.get(),
            &profile
                .values
                .iter()
                .map(|(id, value)| format!("{id}={value}"))
                .collect::<Vec<_>>()
                .join(";"),
        );
        let _ = SendMessageW(
            p.enabled.get(),
            BM_SETCHECK,
            WPARAM(usize::from(profile.enabled)),
            LPARAM(0),
        );
    } else {
        set_text(p.name.get(), "");
        set_text(p.paths.get(), "");
        set_text(p.values.get(), "");
        let _ = SendMessageW(p.enabled.get(), BM_SETCHECK, WPARAM(0), LPARAM(0));
    }
}

unsafe fn read_editor(h: HWND, require_values: bool) -> Result<EditorDraft, String> {
    let p = state(h).ok_or("应用规则窗口状态缺失")?;
    let name = text(p.name.get()).trim().to_string();
    if name.is_empty() {
        return Err("规则名称不能为空".into());
    }
    let paths = text(p.paths.get())
        .split(';')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return Err("至少填写一个匹配路径".into());
    }
    let mut values = BTreeMap::<String, u32>::new();
    for item in text(p.values.get())
        .split(';')
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let Some((id, value)) = item.split_once('=') else {
            return Err("亮度目标格式应为 设备ID=百分比".into());
        };
        let id = id.trim();
        let value = value
            .trim()
            .parse::<u32>()
            .map_err(|_| "亮度目标百分比无效".to_string())?;
        if id.is_empty() || value > 100 {
            return Err("亮度目标百分比必须在 0 到 100 之间".into());
        }
        if values
            .keys()
            .any(|existing| existing.eq_ignore_ascii_case(id))
        {
            return Err("同一显示器只能设置一个亮度目标".into());
        }
        values.insert(id.to_string(), value);
    }
    if require_values && values.is_empty() {
        return Err("至少设置一个亮度目标".into());
    }
    let enabled = SendMessageW(p.enabled.get(), BM_GETCHECK, WPARAM(0), LPARAM(0)).0 != 0;
    Ok(EditorDraft {
        name,
        paths,
        values,
        enabled,
    })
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
        p.name.get(),
        p.paths.get(),
        p.values.get(),
        p.enabled.get(),
    ] {
        let _ = EnableWindow(child, enabled);
    }
    for id in [NEW, DELETE, SAVE, CLOSE] {
        if let Ok(button) = GetDlgItem(h, id) {
            let _ = EnableWindow(button, enabled);
        }
    }
}

unsafe fn submit(
    h: HWND,
    p: &Editor,
    candidate: Vec<AppProfile>,
    selected: isize,
    from_draft: bool,
    message: &'static str,
) {
    if candidate.len() > MAX_PROFILES {
        set_text(p.status.get(), "应用亮度规则最多保存 64 个。");
        return;
    }
    if SetTimer(h, TIMER_SAVE, 40, None) == 0 {
        set_text(p.status.get(), "无法等待规则保存，请重试。");
        return;
    }
    let dir = p.dir.clone();
    let (send, result) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("profile-save".into())
        .spawn(move || {
            let saved = profile::save(&dir, &candidate).map(|()| candidate);
            let _ = send.send(saved);
        });
    if let Err(error) = worker {
        let _ = KillTimer(h, TIMER_SAVE);
        set_text(p.status.get(), &format!("无法启动规则保存：{error}"));
        return;
    }
    p.pending.replace(Some(PendingSave {
        result,
        selected,
        from_draft,
        message,
    }));
    set_editing(h, p, false);
    set_text(p.status.get(), "正在保存应用亮度规则…");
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
            Err(mpsc::TryRecvError::Disconnected) => Err("规则保存线程已停止".into()),
        }
    };
    let Some(pending) = p.pending.take() else {
        return;
    };
    let _ = KillTimer(h, TIMER_SAVE);
    set_editing(h, p, true);
    match result {
        Ok(profiles) => {
            p.profiles.replace(profiles.clone());
            if pending.from_draft {
                p.new_profile.take();
            }
            app::app_profiles_saved(h, profiles);
            p.selected.set(pending.selected);
            refresh(h);
            set_text(p.status.get(), pending.message);
        }
        Err(error) => set_text(p.status.get(), &format!("保存失败：{error}")),
    }
    app::finish_exit();
}

unsafe fn save_current(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(p.status.get(), "请先选择规则或点击“新建”。");
        return;
    }
    let (mut snapshot, from_draft, require_values) = {
        let profiles = p.profiles.borrow();
        let draft_opt = p.new_profile.borrow();
        if index as usize == profiles.len() && draft_opt.is_some() {
            let mut snapshot = profiles.clone();
            let draft_item = draft_opt.as_ref().unwrap().clone();
            let req = draft_item.set_brightness;
            snapshot.push(draft_item);
            (snapshot, true, req)
        } else if let Some(existing) = profiles.get(index as usize) {
            (profiles.clone(), false, existing.set_brightness)
        } else {
            drop(draft_opt);
            drop(profiles);
            set_text(p.status.get(), "规则选择已失效，请重新选择。");
            return;
        }
    };
    let draft = match read_editor(h, require_values) {
        Ok(value) => value,
        Err(error) => {
            set_text(p.status.get(), &error);
            return;
        }
    };
    let Some(profile) = snapshot.get_mut(index as usize) else {
        set_text(p.status.get(), "规则选择已失效，请重新选择。");
        return;
    };
    profile.name = draft.name;
    profile.app_paths = draft.paths;
    profile.values = draft.values;
    profile.enabled = draft.enabled;
    submit(h, &p, snapshot, index, from_draft, "已保存应用亮度规则。");
}

unsafe fn create_profile(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let profiles = p.profiles.borrow();
    let index = profiles.len() as isize;
    if p.new_profile.borrow().is_some() {
        drop(profiles);
        if p.selected.replace(index) != index {
            refresh(h);
        }
        return;
    }
    if profiles.len() >= MAX_PROFILES {
        drop(profiles);
        set_text(p.status.get(), "应用亮度规则最多保存 64 个。");
        return;
    }
    let mut suffix = profiles.len() + 1;
    let id = loop {
        let candidate = format!("profile-{suffix}");
        if !profiles
            .iter()
            .any(|profile| profile.id.eq_ignore_ascii_case(&candidate))
        {
            break candidate;
        }
        suffix += 1;
    };
    drop(profiles);
    let profile = AppProfile {
        id,
        name: format!("新规则 {}", index + 1),
        enabled: true,
        set_brightness: true,
        show_in_menu: true,
        app_paths: vec!["example.exe".into()],
        values: Default::default(),
        overlay_type: "normal".into(),
    };
    p.new_profile.replace(Some(profile));
    p.selected.set(index);
    refresh(h);
    set_text(p.status.get(), "已创建草稿，填写路径和亮度目标后保存。");
}

unsafe fn delete_profile(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(p.status.get(), "请先选择要删除的规则。");
        return;
    }
    let mut snapshot = p.profiles.borrow().clone();
    if index as usize == snapshot.len() && p.new_profile.borrow().is_some() {
        p.new_profile.take();
        p.selected.set(selected_after_delete(index, snapshot.len()));
        refresh(h);
        set_text(p.status.get(), "已丢弃规则草稿。");
        return;
    }
    if (index as usize) >= snapshot.len() {
        return;
    }
    snapshot.remove(index as usize);
    let next = selected_after_delete(index, snapshot.len());
    submit(h, &p, snapshot, next, false, "已删除应用亮度规则。");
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
            app::profile_editor_closed(h);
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
        WM_ERASEBKGND => LRESULT(1),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let style = match id {
                    SAVE => Some((ButtonKind::Primary, false)),
                    CLOSE | NEW => Some((ButtonKind::Secondary, false)),
                    DELETE => Some((ButtonKind::Danger, false)),
                    ENABLED => Some((ButtonKind::Checkbox, true)),
                    _ => None,
                };
                if let Some((kind, on_card)) = style {
                    return editor_ui::custom_draw_button(
                        draw,
                        p.colors,
                        p.dpi.get(),
                        p.body.get(),
                        kind,
                        on_card,
                    );
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(h, &mut client);
            let (cards, headers, divider_y) = card_geometry(client, p.dpi.get());
            editor_ui::paint_surface(
                h,
                p.colors,
                p.dpi.get(),
                &cards,
                &headers,
                p.section.get(),
                Some(divider_y),
            );
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let muted = matches!(id, 21 | STATUS);
            SetTextColor(
                dc,
                if muted {
                    p.colors.secondary
                } else {
                    p.colors.ink
                },
            );
            let on_bg = m == WM_CTLCOLORSTATIC && matches!(id, 20 | 21 | STATUS);
            let (color, brush) = if on_bg {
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
                    20 => p.title.get(),
                    21 | STATUS => p.hint.get(),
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
                NEW if event == BN_CLICKED => create_profile(h),
                DELETE if event == BN_CLICKED => delete_profile(h),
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
