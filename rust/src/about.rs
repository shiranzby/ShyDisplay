//! A quiet, themed About window. No alert/message-box sound is invoked.
use crate::{
    antialias::FluentIcon,
    editor_ui::{self, ButtonKind, SectionHeader},
    theme::Palette,
    win::*,
};
use sog::i18n::{self, tr, Locale};
use std::cell::Cell;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{SetWindowTheme, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW},
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
            Shell::ShellExecuteW,
            WindowsAndMessaging::*,
        },
    },
};

pub const FIRST_LINE: &str = concat!("ShyDisplay · Rust ", env!("CARGO_PKG_VERSION"));
const FIRST_LINE_EN: &str = concat!("ShyDisplay · Rust ", env!("CARGO_PKG_VERSION"));
pub const REPOSITORY: &str = "https://github.com/shiranzby/ShyDisplay";
const SUMMARY: i32 = 11;
const OPEN_REPOSITORY: i32 = 13;
const TOGGLE_LICENSES: i32 = 14;
const LICENSE_TEXT: i32 = 15;
const DESCRIPTION: &str = "ShyDisplay 使用 Rust 与原生 Win32 编写，是一套轻量级 Windows 多显示器管理与控制工具。\r\n\r\n支持多屏独立/联动亮度、DDC/CI VCP 属性、HDR 下 SDR 白级、定时/应用自动化、局域网 UDP 与本机 CLI，并内建模拟熄屏（保留布局与背光原值恢复）与物理熄屏双轨电源控制。";
const DESCRIPTION_EN: &str = "ShyDisplay is a lightweight, native Rust + Win32 display management utility for Windows.\r\n\r\nProvides per-monitor & linked brightness, DDC/CI VCP controls, HDR SDR white level, schedules/app profiles, LAN UDP & CLI automation, plus simulated screen-off with durable baseline recovery and physical monitor power control.";
const THIRD_PARTY_LICENSES: &str = concat!(
    "Twinkle Tray (MIT)\n\n",
    include_str!("../../licenses/TwinkleTray-MIT.txt"),
    "\n\nSunCalc 1.9.0 (BSD-2-Clause)\n\n",
    include_str!("../../licenses/SunCalc-BSD-2-Clause.txt"),
);
const TITLE_ID: i32 = 10;
const AUTHOR_ID: i32 = 12;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_CONTROLPARENT.0);

struct About {
    owner: HWND,
    focus: HWND,
    colors: Palette,
    locale: Locale,
    brush: HBRUSH,
    surface: HBRUSH,
    title: Cell<HFONT>,
    section: Cell<HFONT>,
    body: Cell<HFONT>,
    hint: Cell<HFONT>,
    dpi: Cell<u32>,
    activate: bool,
    modal: Cell<bool>,
}
impl Drop for About {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.surface);
            let _ = DeleteObject(self.title.get());
            let _ = DeleteObject(self.section.get());
            let _ = DeleteObject(self.body.get());
            let _ = DeleteObject(self.hint.get());
        }
    }
}
unsafe fn state(h: HWND) -> Option<&'static About> {
    (GetWindowLongPtrW(h, GWLP_USERDATA) as *const About).as_ref()
}
fn scale_px(dpi: u32, v: i32) -> i32 {
    editor_ui::scale(v, dpi.max(96))
}
fn surface_geometry(client: RECT, dpi: u32) -> (RECT, RECT, i32) {
    let s = |v: i32| scale_px(dpi, v);
    let pad = s(20);
    let footer_h = s(58);
    let footer_y = (client.bottom - footer_h).max(s(140));
    let card_top = s(74);
    let card_bottom = (footer_y - s(14)).max(card_top + s(80));
    let card = rect(
        pad,
        card_top,
        (client.right - pad * 2).max(s(200)),
        (card_bottom - card_top).max(s(80)),
    );
    let header = rect(
        card.left + s(16),
        card.top + s(12),
        (card.right - card.left - s(32)).max(1),
        s(22),
    );
    (card, header, footer_y)
}
unsafe fn layout(h: HWND, p: &About) {
    let dpi = p.dpi.get().max(96);
    let s = |v: i32| scale_px(dpi, v);
    let mut client = RECT::default();
    let _ = GetClientRect(h, &mut client);
    let _redraw = WindowRedrawBatch::new(h);
    let pad = s(20);
    let inner_w = (client.right - pad * 2).max(s(200));
    let (card, header, footer_y) = surface_geometry(client, dpi);
    let content_x = card.left + s(16);
    let content_y = header.bottom + s(10);
    let content_w = (card.right - card.left - s(32)).max(s(120));
    let content_h = (card.bottom - s(14) - content_y).max(s(80));
    for (id, x, y, w, height) in [
        (TITLE_ID, pad, s(14), inner_w, s(28)),
        (AUTHOR_ID, pad, s(44), inner_w, s(20)),
        (SUMMARY, content_x, content_y, content_w, content_h),
        (LICENSE_TEXT, content_x, content_y, content_w, content_h),
    ] {
        if let Ok(control) = GetDlgItem(h, id) {
            let _ = MoveWindow(control, x, y, w, height, false);
        }
    }
    let btn_h = s(32);
    let btn_y = footer_y + (client.bottom - footer_y - btn_h) / 2;
    let gap = s(8);
    let ok_w = s(84);
    let license_w = s(96);
    let ok_x = client.right - pad - ok_w;
    let license_x = ok_x - gap - license_w;
    let repo_w = (license_x - pad - gap).max(s(120));
    for (id, x, y, w, height) in [
        (OPEN_REPOSITORY, pad, btn_y, repo_w, btn_h),
        (TOGGLE_LICENSES, license_x, btn_y, license_w, btn_h),
        (IDOK.0, ok_x, btn_y, ok_w, btn_h),
    ] {
        if let Ok(control) = GetDlgItem(h, id) {
            let _ = MoveWindow(control, x, y, w, height, false);
        }
    }
}
pub unsafe fn show(
    owner: HWND,
    colors: Palette,
    test_mode: bool,
    activate: bool,
) -> Result<HWND, String> {
    let test_area = crate::panel::test_workarea(test_mode)?;
    register("SOGRustAbout", Some(proc), HBRUSH::default())?;
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(owner).max(96);
    let s = |v: i32| scale_px(dpi, v);
    let work = match test_area {
        Some(target) => target,
        None => window_work_area(owner).unwrap_or_else(|_| {
            let mut area = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut area as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            area
        }),
    };
    let (width, height) = fit_window_size(
        (s(520), s(380)),
        (s(420), s(320)),
        work,
        STYLE,
        EX_STYLE,
        dpi,
    )
    .unwrap_or_else(|| window_outer_size(s(520), s(380), STYLE, EX_STYLE, dpi));
    let mut center_area = work;
    if test_area.is_none() && IsWindowVisible(owner).as_bool() {
        let mut owner_rect = RECT::default();
        if GetWindowRect(owner, &mut owner_rect).is_ok() {
            center_area = owner_rect;
        }
    }
    let left = (center_area.left + (center_area.right - center_area.left - width) / 2)
        .clamp(work.left, (work.right - width).max(work.left));
    let top = (center_area.top + (center_area.bottom - center_area.top - height) / 2)
        .clamp(work.top, (work.bottom - height).max(work.top));
    let locale = i18n::current();
    let caption = wide(tr(locale, "关于 ShyDisplay", "About ShyDisplay"));
    let h = CreateWindowExW(
        EX_STYLE,
        w!("SOGRustAbout"),
        PCWSTR(caption.as_ptr()),
        STYLE,
        left,
        top,
        width,
        height,
        owner,
        None,
        instance(),
        None,
    )
    .map_err(|e| e.to_string())?;
    let actual_dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(h).max(96);
    let about = Box::new(About {
        owner,
        focus: GetFocus(),
        colors,
        locale,
        brush: CreateSolidBrush(colors.bg),
        surface: CreateSolidBrush(colors.surface),
        title: Cell::new(font(scale_px(actual_dpi, 20), 600)),
        section: Cell::new(font(scale_px(actual_dpi, 14), 600)),
        body: Cell::new(font(scale_px(actual_dpi, 14), 400)),
        hint: Cell::new(font(scale_px(actual_dpi, 12), 400)),
        dpi: Cell::new(actual_dpi),
        activate,
        modal: Cell::new(false),
    });
    SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(about) as isize);
    let p = state(h).ok_or("关于窗口初始化失败")?;
    editor_ui::apply_chrome(h, colors);
    let children = (|| -> Result<HWND, String> {
        for (id, text, f) in [
            (
                TITLE_ID,
                tr(locale, FIRST_LINE, FIRST_LINE_EN),
                p.title.get(),
            ),
            (
                SUMMARY,
                tr(locale, DESCRIPTION, DESCRIPTION_EN),
                p.body.get(),
            ),
            (
                AUTHOR_ID,
                tr(locale, "作者：shiranzby", "Author: shiranzby"),
                p.hint.get(),
            ),
        ] {
            let control = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR(wide(text).as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x0080),
                0,
                0,
                10,
                10,
                h,
                HMENU(id as usize as *mut _),
                instance(),
                None,
            )
            .map_err(|e| e.to_string())?;
            SendMessageW(control, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(0));
        }
        let notices = THIRD_PARTY_LICENSES
            .replace("\r\n", "\n")
            .replace('\n', "\r\n");
        let license_text = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            PCWSTR(wide(&notices).as_ptr()),
            WS_CHILD
                | WS_TABSTOP
                | WS_VSCROLL
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
            0,
            0,
            10,
            10,
            h,
            HMENU(LICENSE_TEXT as usize as *mut _),
            instance(),
            None,
        )
        .map_err(|e| e.to_string())?;
        SendMessageW(
            license_text,
            WM_SETFONT,
            WPARAM(p.hint.get().0 as usize),
            LPARAM(0),
        );
        let theme = if colors.dark {
            w!("DarkMode_Explorer")
        } else {
            w!("Explorer")
        };
        let _ = SetWindowTheme(license_text, theme, PCWSTR::null());
        let lic_label = wide(tr(locale, "第三方许可", "Licenses"));
        for (id, label_w) in [
            (OPEN_REPOSITORY, wide("github.com/shiranzby/ShyDisplay")),
            (TOGGLE_LICENSES, lic_label),
        ] {
            let button = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                PCWSTR(label_w.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                0,
                0,
                10,
                10,
                h,
                HMENU(id as usize as *mut _),
                None,
                None,
            )
            .map_err(|e| e.to_string())?;
            SendMessageW(
                button,
                WM_SETFONT,
                WPARAM(p.body.get().0 as usize),
                LPARAM(0),
            );
        }
        let ok_label = wide(tr(locale, "确定", "OK"));
        let button = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(ok_label.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            0,
            0,
            10,
            10,
            h,
            HMENU(IDOK.0 as usize as *mut _),
            instance(),
            None,
        )
        .map_err(|e| e.to_string())?;
        SendMessageW(
            button,
            WM_SETFONT,
            WPARAM(p.body.get().0 as usize),
            LPARAM(0),
        );
        layout(h, p);
        Ok(button)
    })();
    let button = match children {
        Ok(button) => button,
        Err(error) => {
            let _ = DestroyWindow(h);
            return Err(error);
        }
    };
    if IsWindowEnabled(owner).as_bool() {
        p.modal.set(true);
        let _ = EnableWindow(owner, false);
    }
    let _ = ShowWindow(h, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
    if activate {
        let _ = SetForegroundWindow(h);
        let _ = SetFocus(button);
    }
    Ok(h)
}
unsafe extern "system" fn proc(h: HWND, m: u32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_NCDESTROY {
        let raw = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut About;
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        let restore = if !raw.is_null() {
            let boxed = Box::from_raw(raw);
            let info = (
                boxed.owner,
                boxed.focus,
                boxed.activate,
                boxed.modal.replace(false),
            );
            drop(boxed);
            info.3.then_some((info.0, info.1, info.2))
        } else {
            None
        };
        crate::app::about_closed(h);
        if let Some((owner, focus, activate)) = restore {
            editor_ui::restore_owner(owner, focus, activate);
        }
        return DefWindowProcW(h, m, wparam, l);
    }
    let Some(p) = state(h) else {
        return DefWindowProcW(h, m, wparam, l);
    };
    match m {
        WM_DPICHANGED => {
            let dpi = ((wparam.0 & 0xffff) as u32).max(96);
            p.dpi.set(dpi);
            let new_title = font(scale_px(dpi, 20), 600);
            let new_sec = font(scale_px(dpi, 14), 600);
            let new_body = font(scale_px(dpi, 14), 400);
            let new_hint = font(scale_px(dpi, 12), 400);
            let old_title = p.title.replace(new_title);
            let old_sec = p.section.replace(new_sec);
            let old_body = p.body.replace(new_body);
            let old_hint = p.hint.replace(new_hint);
            for (id, f) in [
                (TITLE_ID, new_title),
                (AUTHOR_ID, new_hint),
                (SUMMARY, new_body),
                (LICENSE_TEXT, new_hint),
                (OPEN_REPOSITORY, new_body),
                (TOGGLE_LICENSES, new_body),
                (IDOK.0, new_body),
            ] {
                if let Ok(control) = GetDlgItem(h, id) {
                    SendMessageW(control, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(0));
                }
            }
            for handle in [old_title, old_sec, old_body, old_hint] {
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
            layout(h, p);
            let _ = RedrawWindow(h, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
            LRESULT(0)
        }
        WM_SIZE => {
            layout(h, p);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut client = RECT::default();
            let _ = GetClientRect(h, &mut client);
            let dpi = p.dpi.get().max(96);
            let (card, header, footer_y) = surface_geometry(client, dpi);
            let showing_licenses = GetDlgItem(h, LICENSE_TEXT)
                .map(|c| IsWindowVisible(c).as_bool())
                .unwrap_or(false);
            let card_title = if showing_licenses {
                tr(p.locale, "第三方开源许可", "Third-Party Licenses")
            } else {
                tr(p.locale, "应用简介", "Application Overview")
            };
            let headers = [SectionHeader {
                area: header,
                title: card_title,
                icon: Some(FluentIcon::BrandMonitor),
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
                    let kind = match id {
                        x if x == IDOK.0 => Some(ButtonKind::Primary),
                        OPEN_REPOSITORY | TOGGLE_LICENSES => Some(ButtonKind::Secondary),
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        return editor_ui::custom_draw_button_with_backdrop(
                            draw,
                            p.colors,
                            p.dpi.get().max(96),
                            p.body.get(),
                            kind,
                            false,
                            editor_ui::footer_bg(p.colors),
                        );
                    }
                }
            }
            DefWindowProcW(h, m, wparam, l)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            let id = GetDlgCtrlID(HWND(l.0 as *mut _));
            if id == SUMMARY || id == LICENSE_TEXT {
                SetTextColor(dc, p.colors.ink);
                SetBkColor(dc, p.colors.surface);
                return LRESULT(p.surface.0 as isize);
            }
            SetTextColor(
                dc,
                if id == AUTHOR_ID {
                    p.colors.secondary
                } else {
                    p.colors.ink
                },
            );
            SetBkColor(dc, p.colors.bg);
            LRESULT(p.brush.0 as isize)
        }
        WM_COMMAND if [IDOK.0, IDCANCEL.0].contains(&(wparam.0 as u16 as i32)) => {
            let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_COMMAND if wparam.0 as u16 as i32 == OPEN_REPOSITORY => {
            ShellExecuteW(
                h,
                w!("open"),
                PCWSTR(wide(REPOSITORY).as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
            LRESULT(0)
        }
        WM_COMMAND if wparam.0 as u16 as i32 == TOGGLE_LICENSES => {
            if let (Ok(summary), Ok(licenses), Ok(button)) = (
                GetDlgItem(h, SUMMARY),
                GetDlgItem(h, LICENSE_TEXT),
                GetDlgItem(h, TOGGLE_LICENSES),
            ) {
                let activate = p.activate;
                let reading = IsWindowVisible(licenses).as_bool();
                let (hide, show, label_txt, focus) = if reading {
                    (
                        licenses,
                        summary,
                        tr(p.locale, "第三方许可", "Licenses"),
                        button,
                    )
                } else {
                    (
                        summary,
                        licenses,
                        tr(p.locale, "应用说明", "Summary"),
                        licenses,
                    )
                };
                let _ = ShowWindow(hide, SW_HIDE);
                let _ = ShowWindow(show, SW_SHOWNA);
                set_text(button, label_txt);
                let _ = InvalidateRect(h, None, false);
                if activate {
                    let _ = SetFocus(focus);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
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
        _ => DefWindowProcW(h, m, wparam, l),
    }
}
