//! WinUI 3 Fluent 2 first-use reminder dialog for simulated & physical screen-off.
use crate::{
    antialias::{self, FluentIcon},
    app,
    editor_ui::{self, ButtonKind, SectionHeader},
    theme::Palette,
    win::*,
};
use sog::{
    config::{Config, Hotkey},
    i18n::{self, tr, Locale},
    physical::DdcOffMode,
};
use std::cell::Cell;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{SetWindowTheme, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuideKind {
    Simulated,
    Physical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GuideCopy {
    pub window_title: String,
    pub heading: String,
    pub subtitle: String,
    pub hotkey_section: String,
    pub hotkey_badge: String,
    pub hotkey_extra: String,
    pub wake_section: String,
    pub wake_body: String,
    pub footnote: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

fn format_hotkey(key: Hotkey, double_click: bool, locale: Locale) -> String {
    let base = key.label();
    if double_click {
        match locale {
            Locale::Zh => format!("{base}（双击触发）"),
            Locale::En => format!("{base} (double-tap)"),
        }
    } else {
        match locale {
            Locale::Zh => format!("{base}（单击触发）"),
            Locale::En => format!("{base} (single-tap)"),
        }
    }
}

pub(crate) fn build_guide_copy(kind: GuideKind, cfg: &Config, locale: Locale) -> GuideCopy {
    match kind {
        GuideKind::Simulated => {
            let hotkey_badge = format_hotkey(cfg.hotkey, cfg.hotkey_double_click, locale);
            let hotkey_extra = if cfg.desktop_trigger_enabled {
                let desktop = format_hotkey(cfg.desktop_hotkey, cfg.desktop_double_click, locale);
                match locale {
                    Locale::Zh => format!("桌面鼠标触发已启用：{desktop}"),
                    Locale::En => format!("Desktop trigger enabled: {desktop}"),
                }
            } else {
                tr(
                    locale,
                    "再次触发该热键即可立即退出黑屏并恢复原亮度。",
                    "Trigger this shortcut again anytime to wake and restore brightness.",
                )
                .into()
            };
            GuideCopy {
                window_title: tr(locale, "首次使用模拟熄屏", "First-Time Simulated Screen Off")
                    .into(),
                heading: tr(locale, "首次使用模拟熄屏", "Simulated Screen Off Guide").into(),
                subtitle: tr(
                    locale,
                    "模拟熄屏会覆盖黑屏并降低背光，随时可一键唤醒，无需重启电脑。",
                    "Simulated screen-off dims backlights under a black overlay. Wake anytime without rebooting.",
                )
                .into(),
                hotkey_section: tr(locale, "熄屏 / 唤醒快捷键", "Toggle & Wake Shortcut").into(),
                hotkey_badge,
                hotkey_extra,
                wake_section: tr(locale, "唤醒方式", "How to Wake").into(),
                wake_body: tr(
                    locale,
                    "1. 再次触发上方快捷键，立即亮屏并恢复原亮度\r\n2. 点击系统托盘图标或右键菜单「恢复模拟熄屏」\r\n3. 可在「快捷键与触发」页面随时自定义热键",
                    "1. Trigger the shortcut above again to wake and restore brightness\r\n2. Click the tray icon or choose Restore from its menu\r\n3. Customize shortcuts anytime in the Triggers page",
                )
                .into(),
                footnote: tr(
                    locale,
                    "此提示仅在首次使用时弹出，确认后将立即执行模拟熄屏。",
                    "Shown once on first use. Confirming will dim your displays immediately.",
                )
                .into(),
                confirm_label: tr(locale, "我知道了，立即熄屏", "Got it, dim now").into(),
                cancel_label: tr(locale, "取消", "Cancel").into(),
            }
        }
        GuideKind::Physical => {
            let hotkey_badge = match cfg.physical_hotkey {
                Some(key) => format_hotkey(key, cfg.physical_double_click, locale),
                None => tr(
                    locale,
                    "未绑定快捷键（可在「快捷键与触发」设置）",
                    "No shortcut set (configure in Triggers)",
                )
                .into(),
            };
            let (hotkey_extra, wake_body) = if cfg.physical_selected_displays.is_some() {
                match cfg.physical_ddc_off_mode {
                    DdcOffMode::PowerOff => (
                        tr(
                            locale,
                            "当前模式：按显示器 DDC/CI 关机电源控制",
                            "Current mode: per-display DDC/CI power-off",
                        )
                        .into(),
                        tr(
                            locale,
                            "1. 再次触发物理熄屏热键可尝试 DDC 唤醒\r\n2. 若显示器进入深度断电，按显示器机身电源键即可开机\r\n3. 可在「一键熄屏」页面切换为更易唤醒的 DDC 待机模式",
                            "1. Press the physical hotkey again to send a DDC wake command\r\n2. If the monitor enters deep power-off, press its physical power button\r\n3. You can switch to DDC standby mode on the Screen Off page",
                        )
                        .into(),
                    ),
                    DdcOffMode::DpmsOff => (
                        tr(
                            locale,
                            "当前模式：按显示器 DDC/CI 待机（DPMS）",
                            "Current mode: per-display DDC/CI standby (DPMS)",
                        )
                        .into(),
                        tr(
                            locale,
                            "1. 移动鼠标、按键盘任意键，或再次触发物理熄屏热键即可唤醒\r\n2. 部分显示器也可通过机身电源键快速点亮\r\n3. 唤醒后桌面窗口布局与原亮度保持不变",
                            "1. Move the mouse, press any key, or trigger the physical hotkey again\r\n2. You can also wake the panel using its physical power button\r\n3. Window layout and brightness remain intact on wake",
                        )
                        .into(),
                    ),
                }
            } else {
                (
                    tr(
                        locale,
                        "当前模式：Windows 全局显示器待机",
                        "Current mode: Windows global display standby",
                    )
                    .into(),
                    tr(
                        locale,
                        "1. 移动鼠标或按键盘任意键，显示器将立即唤醒\r\n2. 无需按主机电源键，更无需重启电脑\r\n3. 如需单独控制某台外接屏，可在「一键熄屏」页指定显示器",
                        "1. Move the mouse or press any key to wake monitors immediately\r\n2. No PC power button or reboot required\r\n3. Select individual external monitors on the Screen Off page if needed",
                    )
                    .into(),
                )
            };
            GuideCopy {
                window_title: tr(locale, "首次使用物理熄屏", "First-Time Physical Screen Off")
                    .into(),
                heading: tr(locale, "首次使用物理熄屏", "Physical Screen Off Guide").into(),
                subtitle: tr(
                    locale,
                    "物理熄屏会让显示器进入硬件待机或断电状态，请先确认唤醒方式。",
                    "Physical screen-off puts monitors into hardware standby or power-off. Review how to wake them.",
                )
                .into(),
                hotkey_section: tr(locale, "物理熄屏热键", "Physical Screen-Off Shortcut").into(),
                hotkey_badge,
                hotkey_extra,
                wake_section: tr(locale, "如何唤醒显示器", "How to Wake Displays").into(),
                wake_body,
                footnote: tr(
                    locale,
                    "此提示仅在首次使用时弹出，确认后将立即执行物理熄屏。",
                    "Shown once on first use. Confirming will power off displays immediately.",
                )
                .into(),
                confirm_label: tr(locale, "我知道了，立即熄屏", "Got it, power off").into(),
                cancel_label: tr(locale, "取消", "Cancel").into(),
            }
        }
    }
}

const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_CONTROLPARENT.0);
const STATIC_WRAP: WINDOW_STYLE = WINDOW_STYLE(0x0080); // SS_NOPREFIX

const CLIENT_W: i32 = 486;
const CLIENT_H: i32 = 384;

const ID_HEADING: i32 = 501;
const ID_SUBTITLE: i32 = 502;
const ID_HOTKEY_EXTRA: i32 = 503;
const ID_WAKE_BODY: i32 = 504;
const ID_FOOTNOTE: i32 = 505;
const ID_CONFIRM: i32 = IDOK.0;
const ID_CANCEL: i32 = IDCANCEL.0;

struct Dialog {
    owner: HWND,
    focus: HWND,
    kind: GuideKind,
    physical_key: Option<Hotkey>,
    copy: GuideCopy,
    colors: Palette,
    brush: HBRUSH,
    surface: HBRUSH,
    title_font: Cell<HFONT>,
    section_font: Cell<HFONT>,
    badge_font: Cell<HFONT>,
    body_font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    dpi: Cell<u32>,
    modal: Cell<bool>,
    closing: Cell<bool>,
    confirmed: Cell<bool>,
    preview_only: bool,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.title_font.get());
            let _ = DeleteObject(self.section_font.get());
            let _ = DeleteObject(self.badge_font.get());
            let _ = DeleteObject(self.body_font.get());
            let _ = DeleteObject(self.hint_font.get());
        }
    }
}

unsafe fn state(hwnd: HWND) -> Option<&'static Dialog> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dialog).as_ref()
}

fn s_px(dpi: u32, v: i32) -> i32 {
    editor_ui::scale(v, dpi.max(96))
}

struct Geometry {
    icon_cx: f32,
    icon_cy: f32,
    icon_r: f32,
    card1: RECT,
    card1_header: RECT,
    badge: RECT,
    card2: RECT,
    card2_header: RECT,
    footer_y: i32,
}

fn geometry(client: RECT, dpi: u32) -> Geometry {
    let s = |v: i32| s_px(dpi, v);
    let pad = s(20);
    let inner_w = (client.right - pad * 2).max(s(220));
    let footer_h = s(58);
    let footer_y = (client.bottom - footer_h).max(s(220));

    let icon_r = s(18) as f32;
    let icon_cx = (pad + s(18)) as f32;
    let icon_cy = s(36) as f32;

    let card1_top = s(76);
    let card1_h = s(106);
    let card1 = rect(pad, card1_top, inner_w, card1_h);
    let card1_header = rect(
        card1.left + s(16),
        card1.top + s(10),
        (inner_w - s(32)).max(1),
        s(20),
    );
    let badge = rect(
        card1.left + s(16),
        card1.top + s(36),
        (inner_w - s(32)).max(1),
        s(34),
    );

    let card2_top = card1.bottom + s(12);
    let card2_bottom = (footer_y - s(14)).max(card2_top + s(96));
    let card2 = rect(
        pad,
        card2_top,
        inner_w,
        (card2_bottom - card2_top).max(s(96)),
    );
    let card2_header = rect(
        card2.left + s(16),
        card2.top + s(10),
        (inner_w - s(32)).max(1),
        s(20),
    );

    Geometry {
        icon_cx,
        icon_cy,
        icon_r,
        card1,
        card1_header,
        badge,
        card2,
        card2_header,
        footer_y,
    }
}

unsafe fn layout(hwnd: HWND, d: &Dialog) {
    let dpi = d.dpi.get().max(96);
    let s = |v: i32| s_px(dpi, v);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let _batch = WindowRedrawBatch::new(hwnd);
    let g = geometry(client, dpi);
    let pad = s(20);
    let text_x = pad + s(46);
    let header_w = (client.right - pad - text_x).max(s(120));

    for (id, x, y, w, h) in [
        (ID_HEADING, text_x, s(14), header_w, s(26)),
        (ID_SUBTITLE, text_x, s(42), header_w, s(28)),
        (
            ID_HOTKEY_EXTRA,
            g.card1.left + s(16),
            g.badge.bottom + s(8),
            (g.card1.right - g.card1.left - s(32)).max(1),
            s(20),
        ),
        (
            ID_WAKE_BODY,
            g.card2.left + s(16),
            g.card2_header.bottom + s(8),
            (g.card2.right - g.card2.left - s(32)).max(1),
            (g.card2.bottom - g.card2_header.bottom - s(36)).max(s(40)),
        ),
        (
            ID_FOOTNOTE,
            g.card2.left + s(16),
            (g.card2.bottom - s(26)).max(g.card2_header.bottom + s(48)),
            (g.card2.right - g.card2.left - s(32)).max(1),
            s(18),
        ),
    ] {
        if let Ok(ctrl) = GetDlgItem(hwnd, id) {
            let _ = MoveWindow(ctrl, x, y, w, h, false);
        }
    }

    let btn_h = s(32);
    let btn_y = g.footer_y + (client.bottom - g.footer_y - btn_h) / 2;
    let cancel_w = s(86);
    let confirm_w = s(164);
    let gap = s(10);
    let confirm_x = client.right - pad - confirm_w;
    let cancel_x = confirm_x - gap - cancel_w;
    if let Ok(btn) = GetDlgItem(hwnd, ID_CONFIRM) {
        let _ = MoveWindow(btn, confirm_x, btn_y, confirm_w, btn_h, false);
    }
    if let Ok(btn) = GetDlgItem(hwnd, ID_CANCEL) {
        let _ = MoveWindow(btn, cancel_x, btn_y, cancel_w, btn_h, false);
    }
}

pub(crate) unsafe fn show(
    owner: HWND,
    kind: GuideKind,
    physical_key: Option<Hotkey>,
    cfg: &Config,
    colors: Palette,
    test_mode: bool,
    preview_only: bool,
) -> Result<HWND, String> {
    register("SOGRustScreenOffGuide", Some(proc), HBRUSH::default())?;
    let locale = i18n::current();
    let copy = build_guide_copy(kind, cfg, locale);

    let owner_visible = !owner.0.is_null()
        && IsWindow(owner).as_bool()
        && IsWindowVisible(owner).as_bool()
        && !IsIconic(owner).as_bool();
    let modal = owner_visible;
    let focus = if modal { GetFocus() } else { HWND::default() };

    let area = if test_mode {
        crate::panel::test_workarea(true)?
    } else {
        None
    };
    let work = match area {
        Some(work) => work,
        None if owner_visible => window_work_area(owner).unwrap_or_else(|_| {
            let mut r = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut r as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            r
        }),
        None => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                info.rcWork
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: 1280,
                    bottom: 800,
                }
            }
        }
    };

    let ex_style = if !modal && !test_mode {
        EX_STYLE | WS_EX_TOPMOST
    } else {
        EX_STYLE
    };
    let initial_dpi = if owner_visible {
        GetDpiForWindow(owner).max(96)
    } else {
        96
    };
    let (w, h) = window_outer_size(
        s_px(initial_dpi, CLIENT_W),
        s_px(initial_dpi, CLIENT_H),
        STYLE,
        ex_style,
        initial_dpi,
    );
    let (left, top) = if owner_visible {
        let mut or = RECT::default();
        let _ = GetWindowRect(owner, &mut or);
        (
            (or.left + (or.right - or.left - w) / 2)
                .clamp(work.left, (work.right - w).max(work.left)),
            (or.top + (or.bottom - or.top - h) / 2)
                .clamp(work.top, (work.bottom - h).max(work.top)),
        )
    } else {
        (
            work.left + (work.right - work.left - w) / 2,
            work.top + (work.bottom - work.top - h) / 2,
        )
    };

    let data = Box::new(Dialog {
        owner: if modal { owner } else { HWND::default() },
        focus,
        kind,
        physical_key,
        copy: copy.clone(),
        colors,
        brush: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        title_font: Cell::new(font(s_px(initial_dpi, 19), 600)),
        section_font: Cell::new(font(s_px(initial_dpi, 13), 600)),
        badge_font: Cell::new(font(s_px(initial_dpi, 14), 600)),
        body_font: Cell::new(font(s_px(initial_dpi, 13), 400)),
        hint_font: Cell::new(font(s_px(initial_dpi, 12), 400)),
        dpi: Cell::new(initial_dpi),
        modal: Cell::new(modal),
        closing: Cell::new(false),
        confirmed: Cell::new(false),
        preview_only,
    });
    let raw = Box::into_raw(data);
    let title_w = wide(&copy.window_title);
    let hwnd = match CreateWindowExW(
        ex_style,
        w!("SOGRustScreenOffGuide"),
        PCWSTR(title_w.as_ptr()),
        STYLE,
        left,
        top,
        w,
        h,
        if modal { owner } else { HWND::default() },
        None,
        instance(),
        Some(raw.cast()),
    ) {
        Ok(hwnd) => hwnd,
        Err(error) => {
            drop(Box::from_raw(raw));
            return Err(error.to_string());
        }
    };

    let Some(d) = state(hwnd) else {
        let _ = DestroyWindow(hwnd);
        return Err("首次使用引导窗口初始化失败".into());
    };
    let actual_dpi = GetDpiForWindow(hwnd).max(96);
    if actual_dpi != initial_dpi {
        d.dpi.set(actual_dpi);
        let old = [
            d.title_font.replace(font(s_px(actual_dpi, 19), 600)),
            d.section_font.replace(font(s_px(actual_dpi, 13), 600)),
            d.badge_font.replace(font(s_px(actual_dpi, 14), 600)),
            d.body_font.replace(font(s_px(actual_dpi, 13), 400)),
            d.hint_font.replace(font(s_px(actual_dpi, 12), 400)),
        ];
        for f in old {
            let _ = DeleteObject(f);
        }
        let (nw, nh) = window_outer_size(
            s_px(actual_dpi, CLIENT_W),
            s_px(actual_dpi, CLIENT_H),
            STYLE,
            ex_style,
            actual_dpi,
        );
        let _ = SetWindowPos(
            hwnd,
            None,
            work.left + (work.right - work.left - nw) / 2,
            work.top + (work.bottom - work.top - nh) / 2,
            nw,
            nh,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    editor_ui::apply_chrome(hwnd, colors);
    let theme_name = if colors.dark {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };

    let make_static = |id: i32, text_str: &str, f: HFONT| -> Result<(), String> {
        let wtext = wide(text_str);
        let ctrl = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR(wtext.as_ptr()),
            WS_CHILD | WS_VISIBLE | STATIC_WRAP,
            0,
            0,
            10,
            10,
            hwnd,
            HMENU(id as *mut _),
            instance(),
            None,
        )
        .map_err(|e| e.to_string())?;
        SendMessageW(ctrl, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(0));
        Ok(())
    };
    let make_button = |id: i32, text_str: &str, default: bool| -> Result<HWND, String> {
        let wtext = wide(text_str);
        let style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WINDOW_STYLE(if default {
                BS_DEFPUSHBUTTON as u32
            } else {
                BS_PUSHBUTTON as u32
            });
        let ctrl = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(wtext.as_ptr()),
            style,
            0,
            0,
            10,
            10,
            hwnd,
            HMENU(id as *mut _),
            instance(),
            None,
        )
        .map_err(|e| e.to_string())?;
        SendMessageW(
            ctrl,
            WM_SETFONT,
            WPARAM(d.body_font.get().0 as usize),
            LPARAM(0),
        );
        let _ = SetWindowTheme(ctrl, theme_name, PCWSTR::null());
        Ok(ctrl)
    };

    let init = (|| -> Result<HWND, String> {
        make_static(ID_HEADING, &d.copy.heading, d.title_font.get())?;
        make_static(ID_SUBTITLE, &d.copy.subtitle, d.hint_font.get())?;
        make_static(ID_HOTKEY_EXTRA, &d.copy.hotkey_extra, d.hint_font.get())?;
        make_static(ID_WAKE_BODY, &d.copy.wake_body, d.body_font.get())?;
        make_static(ID_FOOTNOTE, &d.copy.footnote, d.hint_font.get())?;
        let confirm = make_button(ID_CONFIRM, &d.copy.confirm_label, true)?;
        make_button(ID_CANCEL, &d.copy.cancel_label, false)?;
        Ok(confirm)
    })();

    let confirm_btn = match init {
        Ok(btn) => btn,
        Err(error) => {
            let _ = DestroyWindow(hwnd);
            return Err(error);
        }
    };

    layout(hwnd, d);
    if modal {
        let _ = EnableWindow(owner, false);
    }
    let _ = ShowWindow(
        hwnd,
        if test_mode {
            SW_SHOWNOACTIVATE
        } else {
            SW_SHOW
        },
    );
    let _ = UpdateWindow(hwnd);
    if !test_mode {
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(confirm_btn);
    }
    Ok(hwnd)
}

unsafe fn finish(hwnd: HWND, d: &Dialog, confirmed: bool) {
    if d.closing.replace(true) {
        return;
    }
    d.confirmed.set(confirmed);
    let activate = GetForegroundWindow() == hwnd;
    let restore = d.modal.replace(false) && !d.owner.0.is_null() && IsWindow(d.owner).as_bool();
    if restore {
        let _ = EnableWindow(d.owner, true);
    }
    let kind = d.kind;
    let physical_key = d.physical_key;
    let preview_only = d.preview_only;
    let owner = d.owner;
    let focus = d.focus;
    let _ = DestroyWindow(hwnd);
    if restore {
        editor_ui::restore_owner(owner, focus, activate);
    }
    app::guide_dialog_finished(hwnd, kind, confirmed && !preview_only, physical_key);
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return LRESULT(1);
    }
    if msg == WM_NCDESTROY {
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Dialog;
        if !raw.is_null() {
            let d = Box::from_raw(raw);
            if !d.closing.get() {
                if d.modal.replace(false) && !d.owner.0.is_null() && IsWindow(d.owner).as_bool() {
                    let _ = EnableWindow(d.owner, true);
                    editor_ui::restore_owner(d.owner, d.focus, false);
                }
                app::guide_dialog_finished(hwnd, d.kind, false, d.physical_key);
            }
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(d) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_SIZE if wparam.0 != SIZE_MINIMIZED as usize => {
            layout(hwnd, d);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == usize::from(windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE.0) {
                finish(hwnd, d, false);
                return LRESULT(0);
            }
            if wparam.0 == usize::from(windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0) {
                finish(hwnd, d, true);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let code = (wparam.0 >> 16) as u32;
            if id == ID_CONFIRM && (code == 0 || code == BN_CLICKED) {
                finish(hwnd, d, true);
                return LRESULT(0);
            }
            if id == ID_CANCEL && (code == 0 || code == BN_CLICKED) {
                finish(hwnd, d, false);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            finish(hwnd, d, false);
            LRESULT(0)
        }
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|h| h.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                let id = GetDlgCtrlID(header.hwndFrom);
                let footer_backdrop = editor_ui::footer_bg(d.colors);
                let kind = if id == ID_CONFIRM {
                    Some(ButtonKind::Primary)
                } else if id == ID_CANCEL {
                    Some(ButtonKind::Secondary)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    return editor_ui::custom_draw_button_with_backdrop(
                        draw,
                        d.colors,
                        d.dpi.get(),
                        d.body_font.get(),
                        kind,
                        false,
                        footer_backdrop,
                    );
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            let id = GetDlgCtrlID(HWND(lparam.0 as *mut _));
            let on_card = matches!(id, ID_HOTKEY_EXTRA | ID_WAKE_BODY | ID_FOOTNOTE);
            SetBkMode(dc, OPAQUE);
            SetBkColor(
                dc,
                if on_card {
                    d.colors.surface
                } else {
                    d.colors.bg
                },
            );
            SetTextColor(
                dc,
                match id {
                    ID_HEADING | ID_WAKE_BODY => d.colors.ink,
                    _ => d.colors.secondary,
                },
            );
            LRESULT(if on_card {
                d.surface.0 as isize
            } else {
                d.brush.0 as isize
            })
        }
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let dpi = d.dpi.get().max(96);
            let g = geometry(client, dpi);
            let cards = [g.card1, g.card2];
            let headers = [
                SectionHeader {
                    area: g.card1_header,
                    title: &d.copy.hotkey_section,
                    icon: Some(FluentIcon::Keyboard),
                },
                SectionHeader {
                    area: g.card2_header,
                    title: &d.copy.wake_section,
                    icon: Some(FluentIcon::Sun),
                },
            ];
            editor_ui::paint_surface_ex(
                hwnd,
                d.colors,
                dpi,
                &cards,
                &headers,
                d.section_font.get(),
                Some(g.footer_y),
            );
            // Overlay header icon badge & accent hotkey pill in a quick direct pass.
            let dc = GetDC(hwnd);
            if !dc.0.is_null() {
                let badge_area = rect(
                    (g.icon_cx - g.icon_r).round() as i32,
                    (g.icon_cy - g.icon_r).round() as i32,
                    (g.icon_r * 2.0).round() as i32,
                    (g.icon_r * 2.0).round() as i32,
                );
                let _ = antialias::shape_alpha(
                    dc,
                    badge_area,
                    g.icon_r,
                    Some((d.colors.accent, if d.colors.dark { 42 } else { 28 })),
                    None,
                );
                let icon_kind = match d.kind {
                    GuideKind::Simulated => FluentIcon::Moon,
                    GuideKind::Physical => FluentIcon::Power,
                };
                let _ = antialias::fluent_icon(
                    dc,
                    icon_kind,
                    g.icon_cx,
                    g.icon_cy,
                    s_px(dpi, 18) as f32,
                    d.colors.accent,
                    None,
                );

                // Highlighted hotkey badge inside Card 1.
                let _ = antialias::shape(
                    dc,
                    g.badge,
                    s_px(dpi, 6) as f32,
                    Some(d.colors.control),
                    Some(d.colors.accent),
                    false,
                );
                label(
                    dc,
                    g.badge,
                    &d.copy.hotkey_badge,
                    d.badge_font.get(),
                    d.colors.ink,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
                let _ = ReleaseDC(hwnd, dc);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_guide_mentions_current_hotkey_and_double_tap_mode() {
        let cfg = Config::default();
        let copy = build_guide_copy(GuideKind::Simulated, &cfg, Locale::Zh);
        assert!(copy.hotkey_badge.contains("Ctrl + Alt + S"));
        assert!(copy.hotkey_badge.contains("双击"));
        assert!(copy.wake_body.contains("再次触发"));
    }

    #[test]
    fn physical_guide_adapts_to_global_standby_and_ddc_modes() {
        let mut cfg = Config::default();
        let global = build_guide_copy(GuideKind::Physical, &cfg, Locale::Zh);
        assert!(global.hotkey_badge.contains("Ctrl + Alt + D"));
        assert!(global.wake_body.contains("移动鼠标"));

        cfg.physical_selected_displays = Some(vec![
            r"\\?\DISPLAY#TEST#1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}".into(),
        ]);
        cfg.physical_ddc_off_mode = DdcOffMode::PowerOff;
        let power_off = build_guide_copy(GuideKind::Physical, &cfg, Locale::Zh);
        assert!(power_off.wake_body.contains("电源键"));

        cfg.physical_ddc_off_mode = DdcOffMode::DpmsOff;
        let dpms = build_guide_copy(GuideKind::Physical, &cfg, Locale::Zh);
        assert!(dpms.wake_body.contains("移动鼠标"));
    }
}
