//! A quiet, themed About window. No alert/message-box sound is invoked.
use crate::{editor_ui, theme::Palette, win::*};
use sog::i18n::{self, tr, Locale};
use std::{cell::Cell, mem::size_of};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::SetWindowTheme,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, ShellExecuteW},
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
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0 | WS_EX_COMPOSITED.0);

struct About {
    owner: HWND,
    focus: HWND,
    colors: Palette,
    locale: Locale,
    brush: HBRUSH,
    border: HBRUSH,
    title: Cell<HFONT>,
    body: Cell<HFONT>,
    dpi: Cell<u32>,
    activate: bool,
    modal: Cell<bool>,
}
impl Drop for About {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.brush);
            let _ = DeleteObject(self.border);
            let _ = DeleteObject(self.title.get());
            let _ = DeleteObject(self.body.get());
        }
    }
}
unsafe fn state(h: HWND) -> Option<&'static About> {
    (GetWindowLongPtrW(h, GWLP_USERDATA) as *const About).as_ref()
}
fn scale_px(dpi: u32, v: i32) -> i32 {
    (i64::from(v) * i64::from(dpi.max(96)) / 96) as i32
}
unsafe fn layout(h: HWND, p: &About) {
    let dpi = p.dpi.get().max(96);
    let s = |v: i32| scale_px(dpi, v);
    let mut client = RECT::default();
    let _ = GetClientRect(h, &mut client);
    let inner_w = (client.right - s(48)).max(s(200));
    let body_h = (client.bottom - s(226)).max(s(120));
    for (id, x, y, w, height) in [
        (TITLE_ID, s(24), s(20), inner_w, s(32)),
        (SUMMARY, s(24), s(66), inner_w, body_h),
        (LICENSE_TEXT, s(24), s(66), inner_w, body_h),
        (AUTHOR_ID, s(24), client.bottom - s(146), inner_w, s(26)),
    ] {
        if let Ok(control) = GetDlgItem(h, id) {
            let _ = MoveWindow(control, x, y, w, height, true);
        }
    }
    let license_w = s(120);
    let license_left = (client.right - s(24) - license_w).max(s(24));
    let repo_w = (license_left - s(32)).max(s(120));
    if let Ok(control) = GetDlgItem(h, OPEN_REPOSITORY) {
        let _ = MoveWindow(control, s(24), client.bottom - s(114), repo_w, s(44), true);
    }
    if let Ok(control) = GetDlgItem(h, TOGGLE_LICENSES) {
        let _ = MoveWindow(
            control,
            license_left,
            client.bottom - s(114),
            license_w,
            s(44),
            true,
        );
    }
    if let Ok(control) = GetDlgItem(h, IDOK.0) {
        let _ = MoveWindow(
            control,
            client.right - s(120),
            client.bottom - s(52),
            s(96),
            s(36),
            true,
        );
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
        (s(504), s(420)),
        (s(420), s(340)),
        work,
        STYLE,
        EX_STYLE,
        dpi,
    )
    .unwrap_or_else(|| window_outer_size(s(504), s(420), STYLE, EX_STYLE, dpi));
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
        border: CreateSolidBrush(colors.border),
        title: Cell::new(font(scale_px(actual_dpi, 18), 600)),
        body: Cell::new(font(scale_px(actual_dpi, 15), 400)),
        dpi: Cell::new(actual_dpi),
        activate,
        modal: Cell::new(false),
    });
    SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(about) as isize);
    let p = state(h).ok_or("关于窗口初始化失败")?;
    let dark = BOOL::from(colors.dark);
    let _ = DwmSetWindowAttribute(
        h,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const BOOL).cast(),
        size_of::<BOOL>() as u32,
    );
    if colors.style == sog::config::InterfaceStyle::Fluent {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let border = colors.line;
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_BORDER_COLOR,
            (&border as *const COLORREF).cast(),
            size_of::<COLORREF>() as u32,
        );
    }
    let children = (|| -> Result<HWND, String> {
        for (id, text, font) in [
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
                p.body.get(),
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
            SendMessageW(control, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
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
            WPARAM(p.body.get().0 as usize),
            LPARAM(0),
        );
        if colors.dark {
            let _ = SetWindowTheme(license_text, w!("DarkMode_Explorer"), PCWSTR::null());
        }
        let lic_label = wide(tr(locale, "第三方许可", "Licenses"));
        for (id, label) in [
            (OPEN_REPOSITORY, wide("github.com/shiranzby/ShyDisplay")),
            (TOGGLE_LICENSES, lic_label),
        ] {
            let button = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                PCWSTR(label.as_ptr()),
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
            let _ = SetWindowSubclass(button, Some(button_proc), 1, h.0 as usize);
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
        let _ = SetWindowSubclass(button, Some(button_proc), 1, h.0 as usize);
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
            let new_title = font(scale_px(dpi, 18), 600);
            let new_body = font(scale_px(dpi, 15), 400);
            let old_title = p.title.replace(new_title);
            let old_body = p.body.replace(new_body);
            if let Ok(control) = GetDlgItem(h, TITLE_ID) {
                SendMessageW(control, WM_SETFONT, WPARAM(new_title.0 as usize), LPARAM(0));
            }
            for id in [
                SUMMARY,
                LICENSE_TEXT,
                AUTHOR_ID,
                OPEN_REPOSITORY,
                TOGGLE_LICENSES,
                IDOK.0,
            ] {
                if let Ok(control) = GetDlgItem(h, id) {
                    SendMessageW(control, WM_SETFONT, WPARAM(new_body.0 as usize), LPARAM(0));
                }
            }
            let _ = DeleteObject(old_title);
            let _ = DeleteObject(old_body);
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
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            FillRect(dc, &r, p.brush);
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.ink);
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
                let (hide, show, label, focus) = if reading {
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
                set_text(button, label);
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
unsafe extern "system" fn button_proc(
    h: HWND,
    m: u32,
    wparam: WPARAM,
    l: LPARAM,
    id: usize,
    root: usize,
) -> LRESULT {
    if m == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(h, Some(button_proc), id);
        return DefSubclassProc(h, m, wparam, l);
    }
    if m == WM_PAINT {
        if let Some(p) = state(HWND(root as *mut _)) {
            let dpi = p.dpi.get().max(96);
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            FillRect(dc, &r, p.brush);
            let radius = 6.0 * dpi as f32 / 96.0;
            if !crate::antialias::shape(
                dc,
                r,
                radius,
                Some(p.colors.surface),
                Some(p.colors.border),
                false,
            ) {
                let _ = FrameRect(dc, &r, p.border);
            }
            label(
                dc,
                r,
                &text(h),
                p.body.get(),
                p.colors.ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            if GetFocus() == h {
                let inset = scale_px(dpi, 4);
                let _ = InflateRect(&mut r, -inset, -inset);
                let _ = DrawFocusRect(dc, &r);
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
    ) {
        let _ = InvalidateRect(h, None, false);
    }
    result
}
