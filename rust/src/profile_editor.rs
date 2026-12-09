//! Native editor for foreground-application brightness profiles.
use crate::{
    antialias::FluentIcon,
    app,
    editor_ui::{self, ButtonKind, ListRow, SectionHeader},
    theme::Palette,
    win::*,
};
use sog::{
    i18n::{self, t, tr, Locale},
    profile::{self, AppProfile},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::OsString,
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
        Graphics::Gdi::*,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        },
        UI::{
            Controls::{
                DRAWITEMSTRUCT, EM_SETLIMITTEXT, MEASUREITEMSTRUCT, NMCUSTOMDRAW, NMHDR,
                NM_CUSTOMDRAW,
            },
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
            Shell::{
                Common::COMDLG_FILTERSPEC, FileOpenDialog, IFileOpenDialog, FOS_DONTADDTORECENT,
                FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
            },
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
const BROWSE: i32 = 11;
const DISPLAY_PICKER: i32 = 12;
const DISPLAY_LEVEL: i32 = 13;
const LBL_DISPLAY_PCT: i32 = 14;
const APPLY_DISPLAY: i32 = 15;
const READ_CURRENT: i32 = 16;
const LBL_VALUES_SUMMARY: i32 = 17;
const LBL_TITLE: i32 = 20;
const LBL_SUBTITLE: i32 = 21;
const LBL_NAME: i32 = 22;
const LBL_PATHS: i32 = 23;
const LBL_QUICK: i32 = 24;
const LBL_VALUES: i32 = 25;

const TIMER_SAVE: usize = 1;
const MAX_PROFILES: usize = 64;
const STATIC_LITERAL: u32 = 0x0080; // SS_NOPREFIX
const STATIC_CENTER: u32 = 0x0280; // SS_CENTERIMAGE | SS_NOPREFIX
const STATIC_STATUS: u32 = 0x4280; // SS_ENDELLIPSIS | SS_CENTERIMAGE | SS_NOPREFIX
const COMBO_STYLE: u32 = WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0;
const LIST_STYLE: u32 = WS_TABSTOP.0
    | WS_VSCROLL.0
    | LBS_OWNERDRAWFIXED as u32
    | LBS_HASSTRINGS as u32
    | LBS_NOTIFY as u32
    | LBS_NOINTEGRALHEIGHT as u32;
const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: usize = 0x534B;

const WINDOW_STYLE_FLAGS: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const WINDOW_EX_FLAGS: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

struct Editor {
    owner: HWND,
    focus: HWND,
    dir: PathBuf,
    devices: Vec<(String, String, Option<u32>)>,
    colors: Palette,
    brush: HBRUSH,
    surface: HBRUSH,
    control_brush: HBRUSH,
    footer_brush: HBRUSH,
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
    rendering: Cell<bool>,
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
            let _ = DeleteObject(self.control_brush);
            let _ = DeleteObject(self.footer_brush);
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
    editor_ui::scale(v, dpi)
}

unsafe fn control(h: HWND, id: i32) -> HWND {
    GetDlgItem(h, id).unwrap_or_default()
}

fn exe_basename(path: &str) -> &str {
    let trimmed = path.trim();
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|segment| !segment.is_empty())
        .unwrap_or(trimmed)
}

fn profile_row_subtitle(profile: &AppProfile, locale: Locale) -> String {
    let exe_part = match profile.app_paths.as_slice() {
        [] => tr(locale, "未配置程序", "No apps").to_string(),
        [only] => exe_basename(only).to_string(),
        [first, rest @ ..] => format!("{} +{}", exe_basename(first), rest.len()),
    };
    let screen_count = profile.values.len();
    let screens_part = match locale {
        Locale::Zh => format!("{screen_count} 屏"),
        Locale::En if screen_count == 1 => "1 display".to_string(),
        Locale::En => format!("{screen_count} displays"),
    };
    format!("{exe_part} · {screens_part}")
}

fn parse_values_map(raw: &str) -> Result<BTreeMap<String, u32>, String> {
    let mut values = BTreeMap::<String, u32>::new();
    for item in raw
        .split(';')
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let Some((id, value)) = item.split_once('=') else {
            return Err(t(
                "亮度目标格式应为 设备ID=百分比。",
                "Brightness targets must use deviceId=percent format.",
            )
            .into());
        };
        let id = id.trim();
        let value = value
            .trim()
            .parse::<u32>()
            .map_err(|_| t("亮度目标百分比无效。", "Invalid brightness percentage.").to_string())?;
        if id.is_empty() || value > 100 {
            return Err(t(
                "亮度目标百分比必须在 0 到 100 之间。",
                "Brightness percentage must be between 0 and 100.",
            )
            .into());
        }
        if values
            .keys()
            .any(|existing| existing.eq_ignore_ascii_case(id))
        {
            return Err(t(
                "同一显示器只能设置一个亮度目标。",
                "Duplicate display target in profile.",
            )
            .into());
        }
        values.insert(id.to_string(), value);
    }
    Ok(values)
}

fn format_values_map(values: &BTreeMap<String, u32>) -> String {
    values
        .iter()
        .map(|(id, value)| format!("{id}={value}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn upsert_target_value(existing_raw: &str, device_id: &str, percent: u32) -> String {
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut replaced = false;
    for item in existing_raw
        .split(';')
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        if let Some((id, val)) = item.split_once('=') {
            let id_t = id.trim();
            if id_t.eq_ignore_ascii_case(device_id) {
                if !replaced {
                    entries.push((device_id.to_string(), percent.to_string()));
                    replaced = true;
                }
            } else {
                entries.push((id_t.to_string(), val.trim().to_string()));
            }
        }
    }
    if !replaced {
        entries.push((device_id.to_string(), percent.to_string()));
    }
    entries
        .into_iter()
        .map(|(id, val)| format!("{id}={val}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn append_exe_path(existing_raw: &str, chosen: &str) -> String {
    let chosen = chosen.trim();
    if chosen.is_empty() {
        return existing_raw.to_string();
    }
    let mut paths: Vec<String> = existing_raw
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect();
    if paths.len() == 1 && paths[0].eq_ignore_ascii_case("example.exe") {
        paths.clear();
    }
    if !paths
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(chosen))
    {
        paths.push(chosen.to_string());
    }
    paths.join(";")
}

fn friendly_values_summary(
    raw: &str,
    devices: &[(String, String, Option<u32>)],
    locale: Locale,
) -> String {
    let mut items = Vec::new();
    for entry in raw.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((id, val)) = entry.split_once('=') {
            let id = id.trim();
            let val = val.trim();
            if id.is_empty() || val.is_empty() {
                continue;
            }
            let label = devices
                .iter()
                .find(|(online, _, _)| online.eq_ignore_ascii_case(id))
                .map(|(_, friendly, _)| friendly.clone())
                .unwrap_or_else(|| {
                    let short = id.rsplit('\\').next().unwrap_or(id);
                    format!("{} · {short}", tr(locale, "离线", "Offline"))
                });
            items.push(format!("{label} {val}%"));
        }
    }
    if items.is_empty() {
        tr(
            locale,
            "尚未配置亮度目标，可在上方选择屏幕并点击“设置”或“读取当前”。",
            "No brightness targets yet. Pick a display above or click Current.",
        )
        .to_string()
    } else {
        match locale {
            Locale::Zh => format!("已配置：{}", items.join(" · ")),
            Locale::En => format!("Configured: {}", items.join(" · ")),
        }
    }
}

unsafe fn add(
    h: HWND,
    id: i32,
    caption: &str,
    class: PCWSTR,
    style: u32,
    rect: RECT,
) -> Result<HWND, String> {
    let p = state(h).ok_or_else(|| t("应用规则窗口状态缺失", "Profile window state missing."))?;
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
    Ok(child)
}

pub unsafe fn show(
    owner: HWND,
    dir: PathBuf,
    devices: Vec<(String, String, Option<u32>)>,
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
    let (width, height) = fit_window_size(
        (s(780), s(520)),
        (s(640), s(460)),
        area,
        WINDOW_STYLE_FLAGS,
        WINDOW_EX_FLAGS,
        dpi,
    )
    .ok_or_else(|| {
        t(
            "当前显示区域过小，无法打开应用亮度规则。",
            "Display work area is too small to open App Brightness Profiles.",
        )
    })?;
    let initial_selected = if profiles.is_empty() { -1 } else { 0 };
    let data = Rc::new(Editor {
        owner,
        focus: GetFocus(),
        dir,
        devices,
        colors,
        brush: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        control_brush: CreateSolidBrush(editor_ui::edit_bg(colors)),
        footer_brush: CreateSolidBrush(editor_ui::footer_bg(colors)),
        dpi: Cell::new(dpi),
        body: Cell::new(font(s(14), 400)),
        title: Cell::new(font(s(20), 600)),
        section: Cell::new(font(s(14), 600)),
        hint: Cell::new(font(s(13), 400)),
        profiles: RefCell::new(profiles),
        new_profile: RefCell::new(None),
        selected: Cell::new(initial_selected),
        pending: RefCell::new(None),
        name: Cell::new(HWND::default()),
        paths: Cell::new(HWND::default()),
        values: Cell::new(HWND::default()),
        enabled: Cell::new(HWND::default()),
        list: Cell::new(HWND::default()),
        status: Cell::new(HWND::default()),
        rendering: Cell::new(false),
        activate,
        modal: Cell::new(false),
        closing: Cell::new(false),
    });
    let h = CreateWindowExW(
        WINDOW_EX_FLAGS,
        w!("SOGRustProfileEditor"),
        PCWSTR(wide(t("应用亮度规则", "App Brightness Profiles")).as_ptr()),
        WINDOW_STYLE_FLAGS,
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
            let focus_id = if initial_selected >= 0 { LIST } else { NEW };
            if let Ok(target) = GetDlgItem(h, focus_id) {
                let _ = SetFocus(target);
            }
        }
    }
    if data.closing.get() {
        Err(t(
            "应用规则窗口已关闭。",
            "App Brightness Profiles window was closed.",
        )
        .into())
    } else {
        Ok(h)
    }
}

fn card_geometry(client: RECT, dpi: u32) -> ([RECT; 2], [SectionHeader<'static>; 2], i32) {
    let s = |v: i32| scale_px(v, dpi);
    let pad = s(20);
    let top = s(72);
    let footer_y = (client.bottom - s(58)).max(top + s(240));
    let card_h = (footer_y - s(14) - top).max(s(220));
    let avail_w = (client.right - pad * 2).max(s(420));
    let left_w = s(250).min((avail_w * 38 / 100).max(s(200)));
    let gap = s(14);
    let left_card = rect(pad, top, left_w, card_h);
    let right_x = left_card.right + gap;
    let right_w = (client.right - pad - right_x).max(s(260));
    let right_card = rect(right_x, top, right_w, card_h);
    let headers = [
        SectionHeader {
            area: rect(left_card.left + s(14), top + s(12), left_w - s(28), s(22)),
            title: t("规则列表", "Profiles"),
            icon: Some(FluentIcon::NavOverview),
        },
        SectionHeader {
            area: rect(right_card.left + s(16), top + s(12), right_w - s(32), s(22)),
            title: t("规则详情", "Profile details"),
            icon: Some(FluentIcon::Display),
        },
    ];
    ([left_card, right_card], headers, footer_y)
}

unsafe fn layout(h: HWND, p: &Editor) {
    let mut client = RECT::default();
    if GetClientRect(h, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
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
    let ([left_card, right_card], _, footer_y) = card_geometry(client, dpi);

    // Header
    mv(
        LBL_TITLE,
        rect(pad, s(12), (client.right - pad * 2).max(1), s(28)),
    );
    mv(
        LBL_SUBTITLE,
        rect(pad, s(42), (client.right - pad * 2).max(1), s(20)),
    );

    // Left card: owner-drawn list + bottom New/Delete toolbar
    let l_inner = s(12);
    let l_x = left_card.left + l_inner;
    let l_w = (left_card.right - left_card.left - l_inner * 2).max(1);
    let tool_h = s(32);
    let tool_y = left_card.bottom - s(12) - tool_h;
    let list_top = left_card.top + s(40);
    let list_h = (tool_y - s(10) - list_top).max(s(64));
    let btn_gap = s(8);
    let half_w = (l_w - btn_gap) / 2;
    mv(LIST, rect(l_x, list_top, l_w, list_h));
    mv(NEW, rect(l_x, tool_y, half_w.max(1), tool_h));
    mv(
        DELETE,
        rect(
            l_x + half_w + btn_gap,
            tool_y,
            (l_w - half_w - btn_gap).max(1),
            tool_h,
        ),
    );

    // Right card: 4 clean sections + friendly targets summary
    let r_inner = s(16);
    let fx = right_card.left + r_inner;
    let fw = (right_card.right - right_card.left - r_inner * 2).max(s(220));
    let avail_h = (right_card.bottom - s(12) - (right_card.top + s(42))).max(s(240));
    let row_step = if avail_h >= s(310) { s(66) } else { s(58) };
    let label_h = s(18);
    let field_off = s(21);
    let field_h = s(30);

    let y1 = right_card.top + s(42);
    let y2 = y1 + row_step;
    let y3 = y2 + row_step;
    let y4 = y3 + row_step;

    // Row 1: Profile name + Enable checkbox
    let check_w = s(108).min(fw * 34 / 100);
    let name_w = (fw - check_w - s(10)).max(s(100));
    mv(LBL_NAME, rect(fx, y1, name_w, label_h));
    mv(NAME, rect(fx, y1 + field_off, name_w, field_h));
    mv(
        ENABLED,
        rect(fx + fw - check_w, y1 + field_off, check_w, field_h),
    );

    // Row 2: Executable paths + Browse...
    let browse_w = s(84);
    let paths_w = (fw - browse_w - s(8)).max(s(100));
    mv(LBL_PATHS, rect(fx, y2, fw, label_h));
    mv(PATHS, rect(fx, y2 + field_off, paths_w, field_h));
    mv(
        BROWSE,
        rect(fx + fw - browse_w, y2 + field_off, browse_w, field_h),
    );

    // Row 3: Quick screen brightness builder (Display combo + level% + Set + Current)
    let cur_w = s(82);
    let set_w = s(58);
    let pct_w = s(16);
    let lvl_w = s(52);
    let q_gap = s(6);
    let picker_w = (fw - cur_w - set_w - pct_w - lvl_w - q_gap * 4).max(s(80));
    let lvl_x = fx + picker_w + q_gap;
    let pct_x = lvl_x + lvl_w + s(3);
    let set_x = pct_x + pct_w + s(4);
    let cur_x = set_x + set_w + q_gap;
    mv(LBL_QUICK, rect(fx, y3, fw, label_h));
    mv(DISPLAY_PICKER, rect(fx, y3 + field_off, picker_w, s(180)));
    mv(DISPLAY_LEVEL, rect(lvl_x, y3 + field_off, lvl_w, field_h));
    mv(LBL_DISPLAY_PCT, rect(pct_x, y3 + field_off, pct_w, field_h));
    mv(APPLY_DISPLAY, rect(set_x, y3 + field_off, set_w, field_h));
    mv(
        READ_CURRENT,
        rect(cur_x, y3 + field_off, (fx + fw - cur_x).max(s(64)), field_h),
    );

    // Row 4: Configured targets edit + friendly summary underneath
    mv(LBL_VALUES, rect(fx, y4, fw, label_h));
    mv(VALUES, rect(fx, y4 + field_off, fw, field_h));
    let summary_top = y4 + field_off + field_h + s(6);
    let summary_h = (right_card.bottom - s(10) - summary_top).max(s(28));
    mv(LBL_VALUES_SUMMARY, rect(fx, summary_top, fw, summary_h));

    // Style lists, combos, and edits
    let list = control(h, LIST);
    SendMessageW(list, LB_SETITEMHEIGHT, WPARAM(0), LPARAM(s(44) as isize));
    editor_ui::style_listbox(list, p.colors, dpi, true);
    editor_ui::set_listbox_empty_text(
        list,
        t(
            "暂无应用规则\n点击下方“新建”添加",
            "No app profiles yet\nClick New below to add one",
        ),
        p.hint.get(),
    );
    let picker = control(h, DISPLAY_PICKER);
    editor_ui::style_combo(picker, p.colors);
    editor_ui::set_combo_height(picker, field_h);
    for edit_id in [NAME, PATHS, DISPLAY_LEVEL, VALUES] {
        editor_ui::style_edit(control(h, edit_id), p.colors, dpi, p.body.get(), true);
    }

    // Tinted footer strip: left status, right Save + Close
    let btn_h = s(34);
    let save_w = s(108);
    let close_w = s(104);
    let footer_btn_y = footer_y + ((client.bottom - footer_y - btn_h) / 2).max(s(10));
    let right_edge = client.right - pad;
    let close_x = right_edge - close_w;
    let save_x = close_x - s(10) - save_w;
    let status_w = (save_x - s(14) - pad).max(1);
    mv(STATUS, rect(pad, footer_btn_y, status_w, btn_h));
    mv(SAVE, rect(save_x, footer_btn_y, save_w, btn_h));
    mv(CLOSE, rect(close_x, footer_btn_y, close_w, btn_h));

    let _ = RedrawWindow(
        h,
        None,
        None,
        RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn children(h: HWND) -> Result<(), String> {
    let p = state(h).ok_or_else(|| t("应用规则窗口状态缺失", "Profile window state missing."))?;
    let zero = rect(0, 0, 1, 1);
    let title = add(
        h,
        LBL_TITLE,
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
        LBL_SUBTITLE,
        t(
            "当前台窗口匹配指定程序时自动应用逐屏亮度，切换离开后自动恢复。",
            "Automatically apply per-display brightness when matching apps are focused.",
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
    let list = add(h, LIST, "", w!("LISTBOX"), LIST_STYLE, zero)?;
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

    let name = add(
        h,
        NAME,
        "",
        w!("EDIT"),
        WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
        zero,
    )?;
    SendMessageW(name, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));
    let enabled = add(
        h,
        ENABLED,
        t("启用此规则", "Enable rule"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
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
    add(
        h,
        BROWSE,
        t("浏览…", "Browse…"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;

    let picker = add(h, DISPLAY_PICKER, "", w!("COMBOBOX"), COMBO_STYLE, zero)?;
    for (_, label_text, _) in &p.devices {
        let _ = SendMessageW(
            picker,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(label_text).as_ptr() as isize),
        );
    }
    if !p.devices.is_empty() {
        let _ = SendMessageW(picker, CB_SETCURSEL, WPARAM(0), LPARAM(0));
    }
    let display_level = add(
        h,
        DISPLAY_LEVEL,
        "",
        w!("EDIT"),
        WS_TABSTOP.0 | (ES_NUMBER | ES_CENTER) as u32,
        zero,
    )?;
    SendMessageW(display_level, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
    let pct_lbl = add(h, LBL_DISPLAY_PCT, "%", w!("STATIC"), STATIC_CENTER, zero)?;
    SendMessageW(
        pct_lbl,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );
    add(
        h,
        APPLY_DISPLAY,
        t("设置", "Set"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
        zero,
    )?;
    add(
        h,
        READ_CURRENT,
        t("读取当前", "Current"),
        w!("BUTTON"),
        WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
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
    let summary = add(
        h,
        LBL_VALUES_SUMMARY,
        "",
        w!("STATIC"),
        STATIC_LITERAL,
        zero,
    )?;
    SendMessageW(
        summary,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );

    for (id, caption) in [
        (LBL_NAME, t("规则名称", "Profile name")),
        (
            LBL_PATHS,
            t(
                "匹配程序 (.exe，分号分隔)",
                "Matching apps (.exe, semicolon-separated)",
            ),
        ),
        (LBL_QUICK, t("快速配置屏幕亮度", "Quick display brightness")),
        (
            LBL_VALUES,
            t(
                "已配置目标（设备 ID=百分比）",
                "Configured targets (deviceId=percent)",
            ),
        ),
    ] {
        add(h, id, caption, w!("STATIC"), STATIC_LITERAL, zero)?;
    }

    let status = add(h, STATUS, "", w!("STATIC"), STATIC_STATUS, zero)?;
    SendMessageW(
        status,
        WM_SETFONT,
        WPARAM(p.hint.get().0 as usize),
        LPARAM(0),
    );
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

unsafe fn sync_picker_level(h: HWND, p: &Editor) {
    let picker = control(h, DISPLAY_PICKER);
    let idx = SendMessageW(picker, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    let level_text = usize::try_from(idx)
        .ok()
        .and_then(|i| p.devices.get(i))
        .map(|(id, _, live_pct)| {
            parse_values_map(&text(p.values.get()))
                .ok()
                .and_then(|map| {
                    map.iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(id))
                        .map(|(_, v)| *v)
                })
                .or(*live_pct)
                .map(|v| v.to_string())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    set_text(control(h, DISPLAY_LEVEL), &level_text);
}

unsafe fn update_values_summary(h: HWND, p: &Editor) {
    let summary = friendly_values_summary(&text(p.values.get()), &p.devices, i18n::current());
    set_text(control(h, LBL_VALUES_SUMMARY), &summary);
}

unsafe fn refresh(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let list = p.list.get();
    if list.0.is_null() {
        return;
    }
    p.rendering.set(true);
    let _redraw = WindowRedrawBatch::new(h);
    let index = p.selected.get();
    let (mut titles, selected) = {
        let profiles = p.profiles.borrow();
        let draft = p.new_profile.borrow();
        let titles: Vec<String> = profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect();
        let selected = if index >= 0 && index as usize == profiles.len() {
            draft.clone()
        } else if index >= 0 {
            profiles.get(index as usize).cloned()
        } else {
            None
        };
        (titles, selected)
    };
    if let Some(draft) = p.new_profile.borrow().as_ref() {
        titles.push(draft.name.clone());
    }
    let _ = SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for title in titles {
        let _ = SendMessageW(
            list,
            LB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide(&title).as_ptr() as isize),
        );
    }
    let has_selection = selected.is_some();
    if let Some(profile) = selected {
        let _ = SendMessageW(list, LB_SETCURSEL, WPARAM(index as usize), LPARAM(0));
        set_text(p.name.get(), &profile.name);
        set_text(p.paths.get(), &profile.app_paths.join(";"));
        set_text(p.values.get(), &format_values_map(&profile.values));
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
    update_values_summary(h, &p);
    sync_picker_level(h, &p);
    let has_devices = !p.devices.is_empty();
    let has_live = p.devices.iter().any(|(_, _, pct)| pct.is_some());
    for (id, enabled) in [
        (NAME, has_selection),
        (ENABLED, has_selection),
        (PATHS, has_selection),
        (BROWSE, has_selection),
        (DISPLAY_PICKER, has_selection && has_devices),
        (DISPLAY_LEVEL, has_selection && has_devices),
        (APPLY_DISPLAY, has_selection && has_devices),
        (READ_CURRENT, has_selection && has_live),
        (VALUES, has_selection),
        (DELETE, has_selection),
        (SAVE, has_selection),
    ] {
        let _ = EnableWindow(control(h, id), enabled);
    }
    p.rendering.set(false);
}

unsafe fn browse_exe(h: HWND, p: &Editor) {
    if !p.activate {
        return;
    }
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
        return;
    };
    let chosen: windows::core::Result<Option<OsString>> = (|| {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let title_w = wide(t("选择应用程序 (.exe)", "Select application (.exe)"));
        dialog.SetTitle(PCWSTR(title_w.as_ptr()))?;
        let exe_name = wide(t("应用程序 (*.exe)", "Applications (*.exe)"));
        let exe_spec = wide("*.exe");
        let all_name = wide(t("所有文件 (*.*)", "All files (*.*)"));
        let all_spec = wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(exe_name.as_ptr()),
                pszSpec: PCWSTR(exe_spec.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(all_name.as_ptr()),
                pszSpec: PCWSTR(all_spec.as_ptr()),
            },
        ];
        dialog.SetFileTypes(&filters)?;
        dialog.SetDefaultExtension(w!("exe"))?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_DONTADDTORECENT,
        )?;
        if let Err(error) = dialog.Show(h) {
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
    })();
    match chosen {
        Ok(Some(path)) => {
            let path_str = path.to_string_lossy();
            let updated = append_exe_path(&text(p.paths.get()), &path_str);
            set_text(p.paths.get(), &updated);
            set_text(
                p.status.get(),
                t(
                    "已添加程序路径，请点击“保存规则”。",
                    "Added executable path. Click Save profile.",
                ),
            );
        }
        Ok(None) => {}
        Err(error) => {
            let msg = match i18n::current() {
                Locale::Zh => format!("无法打开文件选择框：{error}"),
                Locale::En => format!("Could not open file picker: {error}"),
            };
            set_text(p.status.get(), &msg);
        }
    }
}

unsafe fn apply_selected_display(h: HWND, p: &Editor) {
    let idx = SendMessageW(
        control(h, DISPLAY_PICKER),
        CB_GETCURSEL,
        WPARAM(0),
        LPARAM(0),
    )
    .0;
    let Some((device_id, friendly, _)) = usize::try_from(idx).ok().and_then(|i| p.devices.get(i))
    else {
        set_text(
            p.status.get(),
            t(
                "请先选择一个在线显示器。",
                "Select an online display first.",
            ),
        );
        return;
    };
    let raw_level = text(control(h, DISPLAY_LEVEL));
    let Some(percent) = raw_level.trim().parse::<u32>().ok().filter(|v| *v <= 100) else {
        set_text(
            p.status.get(),
            t(
                "请输入 0–100 的目标亮度。",
                "Enter a target brightness between 0 and 100.",
            ),
        );
        return;
    };
    let updated = upsert_target_value(&text(p.values.get()), device_id, percent);
    set_text(p.values.get(), &updated);
    update_values_summary(h, p);
    let msg = match i18n::current() {
        Locale::Zh => format!("已设置 {friendly} 为 {percent}%，请点击“保存规则”。"),
        Locale::En => format!("Set {friendly} to {percent}%. Click Save profile."),
    };
    set_text(p.status.get(), &msg);
}

unsafe fn read_current_brightness(h: HWND, p: &Editor) {
    let mut current = text(p.values.get());
    let mut count = 0usize;
    for (id, _, pct) in &p.devices {
        if let Some(percent) = pct {
            current = upsert_target_value(&current, id, *percent);
            count += 1;
        }
    }
    if count == 0 {
        set_text(
            p.status.get(),
            t(
                "暂无已确认的当前亮度，请先在主界面刷新亮度。",
                "No confirmed brightness readings yet. Refresh displays first.",
            ),
        );
        return;
    }
    set_text(p.values.get(), &current);
    update_values_summary(h, p);
    sync_picker_level(h, p);
    let msg = match i18n::current() {
        Locale::Zh => format!("已读取 {count} 块屏幕的当前亮度，请点击“保存规则”。"),
        Locale::En => format!("Captured current brightness for {count} display(s). Click Save."),
    };
    set_text(p.status.get(), &msg);
}

unsafe fn read_editor(h: HWND, require_values: bool) -> Result<EditorDraft, String> {
    let p = state(h).ok_or_else(|| t("应用规则窗口状态缺失", "Profile window state missing."))?;
    let name = text(p.name.get()).trim().to_string();
    if name.is_empty() {
        return Err(t("规则名称不能为空。", "Profile name cannot be empty.").into());
    }
    let paths = text(p.paths.get())
        .split(';')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return Err(t(
            "至少填写一个匹配程序路径。",
            "Enter at least one executable path.",
        )
        .into());
    }
    let values = parse_values_map(&text(p.values.get()))?;
    if require_values && values.is_empty() {
        return Err(t(
            "至少设置一个亮度目标。",
            "Configure at least one brightness target.",
        )
        .into());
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
    for id in [
        NEW,
        DELETE,
        SAVE,
        CLOSE,
        BROWSE,
        DISPLAY_PICKER,
        DISPLAY_LEVEL,
        APPLY_DISPLAY,
        READ_CURRENT,
    ] {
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
        set_text(
            p.status.get(),
            t(
                "应用亮度规则最多保存 64 个。",
                "At most 64 app profiles can be saved.",
            ),
        );
        return;
    }
    if SetTimer(h, TIMER_SAVE, 40, None) == 0 {
        set_text(
            p.status.get(),
            t(
                "无法等待规则保存，请重试。",
                "Unable to schedule profile save. Please retry.",
            ),
        );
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
        let msg = match i18n::current() {
            Locale::Zh => format!("无法启动规则保存：{error}"),
            Locale::En => format!("Failed to start profile save: {error}"),
        };
        set_text(p.status.get(), &msg);
        return;
    }
    p.pending.replace(Some(PendingSave {
        result,
        selected,
        from_draft,
        message,
    }));
    set_editing(h, p, false);
    set_text(
        p.status.get(),
        t("正在保存应用亮度规则…", "Saving app profiles…"),
    );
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
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(t("规则保存线程已停止", "Profile save worker thread stopped.").into())
            }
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
        Err(error) => {
            let msg = match i18n::current() {
                Locale::Zh => format!("保存失败：{error}"),
                Locale::En => format!("Save failed: {error}"),
            };
            set_text(p.status.get(), &msg);
        }
    }
    app::finish_exit();
}

unsafe fn save_current(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(
            p.status.get(),
            t(
                "请先选择规则或点击“新建”。",
                "Select a profile or click New first.",
            ),
        );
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
            set_text(
                p.status.get(),
                t(
                    "规则选择已失效，请重新选择。",
                    "Profile selection expired. Select again.",
                ),
            );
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
        set_text(
            p.status.get(),
            t(
                "规则选择已失效，请重新选择。",
                "Profile selection expired. Select again.",
            ),
        );
        return;
    };
    profile.name = draft.name;
    profile.app_paths = draft.paths;
    profile.values = draft.values;
    profile.enabled = draft.enabled;
    submit(
        h,
        &p,
        snapshot,
        index,
        from_draft,
        t("已保存应用亮度规则。", "App brightness profile saved."),
    );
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
        set_text(
            p.status.get(),
            t(
                "应用亮度规则最多保存 64 个。",
                "At most 64 app profiles can be saved.",
            ),
        );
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
    let default_name = match i18n::current() {
        Locale::Zh => format!("新规则 {}", index + 1),
        Locale::En => format!("Profile {}", index + 1),
    };
    let default_values: BTreeMap<String, u32> = p
        .devices
        .iter()
        .filter_map(|(dev_id, _, pct)| pct.map(|v| (dev_id.clone(), v)))
        .collect();
    let profile = AppProfile {
        id,
        name: default_name,
        enabled: true,
        set_brightness: true,
        show_in_menu: true,
        app_paths: vec!["example.exe".into()],
        values: default_values,
        overlay_type: "normal".into(),
    };
    p.new_profile.replace(Some(profile));
    p.selected.set(index);
    refresh(h);
    let _ = SetFocus(p.name.get());
    set_text(
        p.status.get(),
        t(
            "已创建草稿，选择程序与亮度目标后点击“保存规则”。",
            "Created draft. Choose an app and targets, then click Save profile.",
        ),
    );
}

unsafe fn delete_profile(h: HWND) {
    let Some(p) = state(h) else {
        return;
    };
    let index = p.selected.get();
    if index < 0 {
        set_text(
            p.status.get(),
            t("请先选择要删除的规则。", "Select a profile to delete."),
        );
        return;
    }
    let mut snapshot = p.profiles.borrow().clone();
    if index as usize == snapshot.len() && p.new_profile.borrow().is_some() {
        p.new_profile.take();
        p.selected.set(selected_after_delete(index, snapshot.len()));
        refresh(h);
        set_text(
            p.status.get(),
            t("已丢弃规则草稿。", "Discarded profile draft."),
        );
        return;
    }
    if (index as usize) >= snapshot.len() {
        return;
    }
    snapshot.remove(index as usize);
    let next = selected_after_delete(index, snapshot.len());
    submit(
        h,
        &p,
        snapshot,
        next,
        false,
        t("已删除应用亮度规则。", "App brightness profile deleted."),
    );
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
        WM_GETMINMAXINFO => {
            if lparam.0 != 0 {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let dpi = p.dpi.get();
                let (min_w, min_h) = window_outer_size(
                    scale_px(640, dpi),
                    scale_px(460, dpi),
                    WINDOW_STYLE_FLAGS,
                    WINDOW_EX_FLAGS,
                    dpi,
                );
                info.ptMinTrackSize = POINT { x: min_w, y: min_h };
            }
            LRESULT(0)
        }
        WM_SIZE if wparam.0 != SIZE_MINIMIZED as usize => {
            layout(h, &p);
            LRESULT(0)
        }
        WM_MEASUREITEM => {
            if let Some(mi) = (lparam.0 as *mut MEASUREITEMSTRUCT).as_mut() {
                if mi.CtlID == LIST as u32 {
                    mi.itemHeight = scale_px(44, p.dpi.get()).max(32) as u32;
                    return LRESULT(1);
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_DRAWITEM => {
            if let Some(draw) = (lparam.0 as *const DRAWITEMSTRUCT).as_ref() {
                if draw.CtlID == LIST as u32 && draw.itemID != u32::MAX {
                    let index = draw.itemID as usize;
                    let locale = i18n::current();
                    let row_data = {
                        let profiles = p.profiles.borrow();
                        let draft = p.new_profile.borrow();
                        if index < profiles.len() {
                            let profile = &profiles[index];
                            Some((
                                profile.name.clone(),
                                profile_row_subtitle(profile, locale),
                                if profile.enabled {
                                    (tr(locale, "启用", "On"), true)
                                } else {
                                    (tr(locale, "停用", "Off"), false)
                                },
                            ))
                        } else if index == profiles.len() {
                            draft.as_ref().map(|profile| {
                                (
                                    profile.name.clone(),
                                    profile_row_subtitle(profile, locale),
                                    (tr(locale, "草稿", "Draft"), false),
                                )
                            })
                        } else {
                            None
                        }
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
                            p.colors,
                            p.dpi.get(),
                            p.body.get(),
                            p.hint.get(),
                        );
                        return LRESULT(1);
                    }
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let footer_backdrop = editor_ui::footer_bg(p.colors);
                let style = match id {
                    SAVE => Some((ButtonKind::Primary, false, footer_backdrop)),
                    CLOSE => Some((ButtonKind::Secondary, false, footer_backdrop)),
                    NEW | BROWSE | APPLY_DISPLAY | READ_CURRENT => {
                        Some((ButtonKind::Secondary, true, p.colors.surface))
                    }
                    DELETE => Some((ButtonKind::Danger, true, p.colors.surface)),
                    ENABLED => Some((ButtonKind::Checkbox, true, p.colors.surface)),
                    _ => None,
                };
                if let Some((kind, on_card, backdrop)) = style {
                    return editor_ui::custom_draw_button_with_backdrop(
                        draw,
                        p.colors,
                        p.dpi.get(),
                        p.body.get(),
                        kind,
                        on_card,
                        backdrop,
                    );
                }
            }
            DefWindowProcW(h, m, wparam, lparam)
        }
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(h, &mut client);
            let (cards, headers, footer_y) = card_geometry(client, p.dpi.get());
            editor_ui::paint_surface_ex(
                h,
                p.colors,
                p.dpi.get(),
                &cards,
                &headers,
                p.section.get(),
                Some(footer_y),
            );
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.ink);
            SetBkColor(dc, editor_ui::edit_bg(p.colors));
            LRESULT(p.control_brush.0 as isize)
        }
        WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.ink);
            SetBkColor(dc, p.colors.surface);
            LRESULT(p.surface.0 as isize)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let id = GetDlgCtrlID(child);
            let is_disabled_edit = matches!(id, NAME | PATHS | DISPLAY_LEVEL | VALUES)
                && !IsWindowEnabled(child).as_bool();
            let muted = matches!(
                id,
                LBL_SUBTITLE | LBL_DISPLAY_PCT | LBL_VALUES_SUMMARY | STATUS
            );
            SetTextColor(
                dc,
                if is_disabled_edit {
                    p.colors.disabled
                } else if muted {
                    p.colors.secondary
                } else {
                    p.colors.ink
                },
            );
            let (color, brush) = if id == STATUS {
                (editor_ui::footer_bg(p.colors), p.footer_brush)
            } else if matches!(id, LBL_TITLE | LBL_SUBTITLE) {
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
                    LBL_TITLE => p.title.get(),
                    LBL_SUBTITLE | LBL_DISPLAY_PCT | LBL_VALUES_SUMMARY | STATUS => p.hint.get(),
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
            if p.pending.borrow().is_some() || p.rendering.get() {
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
                DISPLAY_PICKER if event == CBN_SELCHANGE => sync_picker_level(h, &p),
                VALUES if event == EN_CHANGE => update_values_summary(h, &p),
                BROWSE if event == BN_CLICKED => browse_exe(h, &p),
                APPLY_DISPLAY if event == BN_CLICKED => apply_selected_display(h, &p),
                READ_CURRENT if event == BN_CLICKED => read_current_brightness(h, &p),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_target_value_updates_case_insensitively_and_preserves_other_screens() {
        let initial = "wmi:display\\abc=40;ddc:offline-1=75";
        assert_eq!(
            upsert_target_value(initial, "WMI:DISPLAY\\ABC", 60),
            "WMI:DISPLAY\\ABC=60;ddc:offline-1=75"
        );
        assert_eq!(
            upsert_target_value(initial, "ddc:new-2", 90),
            "wmi:display\\abc=40;ddc:offline-1=75;ddc:new-2=90"
        );
    }

    #[test]
    fn append_exe_path_replaces_placeholder_and_deduplicates() {
        assert_eq!(
            append_exe_path("example.exe", r"C:\Apps\vlc.exe"),
            r"C:\Apps\vlc.exe"
        );
        assert_eq!(
            append_exe_path(r"C:\Apps\vlc.exe", r"C:\APPS\VLC.EXE"),
            r"C:\Apps\vlc.exe"
        );
        assert_eq!(
            append_exe_path(r"C:\Apps\vlc.exe", r"C:\Apps\mpv.exe"),
            r"C:\Apps\vlc.exe;C:\Apps\mpv.exe"
        );
    }

    #[test]
    fn profile_row_subtitle_and_friendly_summary_format_cleanly() {
        let profile = AppProfile {
            id: "media".into(),
            name: "观影".into(),
            enabled: true,
            set_brightness: true,
            show_in_menu: true,
            app_paths: vec![
                r"C:\Program Files\VideoLAN\VLC\vlc.exe".into(),
                "mpv.exe".into(),
            ],
            values: BTreeMap::from([("wmi:1".into(), 30), ("ddc:2".into(), 80)]),
            overlay_type: "normal".into(),
        };
        assert_eq!(
            profile_row_subtitle(&profile, Locale::Zh),
            "vlc.exe +1 · 2 屏"
        );
        assert_eq!(
            profile_row_subtitle(&profile, Locale::En),
            "vlc.exe +1 · 2 displays"
        );
        let devices = vec![("wmi:1".into(), "内置显示器 · DISPLAY1".into(), Some(50))];
        assert_eq!(
            friendly_values_summary("wmi:1=30;ddc:2=80", &devices, Locale::Zh),
            "已配置：内置显示器 · DISPLAY1 30% · 离线 · ddc:2 80%"
        );
    }
}
