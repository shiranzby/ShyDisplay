//! Window callbacks post intents; painting and child creation never save settings.
use crate::{app, theme, win::*};
use sog::{
    brightness::BrightnessWrite,
    config::*,
    i18n::{self, tr, Locale},
    physical::DdcOffMode,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    mem::size_of,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::*,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                EnableWindow, GetCapture, GetFocus, IsWindowEnabled, SetFocus, TrackMouseEvent,
                TME_LEAVE, TRACKMOUSEEVENT, VK_END, VK_HOME, VK_NEXT, VK_PRIOR,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

pub const HOTKEY: i32 = 2001;
pub const EXT: i32 = 2002;
pub const INT: i32 = 2003;
pub const HDR: i32 = 2004;
pub const BLACK: i32 = 2011;
pub const DIM: i32 = 2012;
pub const FADE: i32 = 2013;
pub const READY: i32 = 2021;
pub const DELAY_MODE: i32 = 2022;
pub const DELAY: i32 = 2031;
pub const SCHEDULE: i32 = 2041;
pub const DARK_TIME: i32 = 2042;
pub const LIGHT_TIME: i32 = 2043;
pub const AUTOSTART: i32 = 2051;
pub const CLOSE_HIDE: i32 = 2061;
pub const CLOSE_EXIT: i32 = 2062;
pub const MEASURE: i32 = 2071;
pub const CUR_AUTO: i32 = 2081;
pub const CUR_HIDE: i32 = 2082;
pub const CUR_KEEP: i32 = 2083;
pub const SLIDER: i32 = 2091;
pub const ABOUT: i32 = 2092;
pub const MINIMIZE: i32 = 2093;
pub const CLOSE: i32 = 2094;
pub const TOGGLE: i32 = 2095;
pub const STATUS: i32 = 2096;
pub const RETRY: i32 = 2097;
pub const MAXIMIZE: i32 = 2098;
pub const HEADER_THEME_TOGGLE: i32 = 2099;
pub const THEME_LIGHT: i32 = 2111;
pub const THEME_DARK: i32 = 2112;
pub const THEME_SYSTEM: i32 = 2113;
pub const SYSTEM_THEME_LIGHT: i32 = 2116;
pub const SYSTEM_THEME_DARK: i32 = 2117;
pub const PANEL_MATERIAL_SOLID: i32 = 2118;
pub const PANEL_MATERIAL_ACRYLIC: i32 = 2119;
pub const PANEL_MATERIAL_MICA: i32 = 2120;
pub const PANEL_MATERIAL_MICA_ALT: i32 = 2121;
pub const DESKTOP_ENABLED: i32 = 2131;
pub const DESKTOP_HOTKEY: i32 = 2132;
pub const DESKTOP_DOUBLE: i32 = 2133;
pub const HOTKEY_DOUBLE: i32 = 2136;
pub const SCREENS: i32 = 2141;
pub const PHYSICAL_POWER: i32 = 2151;
pub const PHYSICAL_HOTKEY: i32 = 2152;
pub const PHYSICAL_CLEAR: i32 = 2153;
pub const PHYSICAL_DOUBLE: i32 = 2154;
pub const PHYSICAL_SCREENS: i32 = 2155;
pub const PHYSICAL_DDC_POWER_OFF: i32 = 2156;
pub const PHYSICAL_DDC_DPMS_OFF: i32 = 2157;
pub const AUTOMATION_RULES: i32 = 2171;
pub const PRESETS: i32 = 2172;
pub const PHYSICAL_SIMULATE: i32 = 2173;
pub const APP_PROFILES: i32 = 2174;
pub const AUTOMATION_VIEW: i32 = 2175;
pub const PRESET_EDITOR: i32 = 2176;
pub const AUTOMATION_TRANSITION: i32 = 2177;
pub const AUTOMATION_INTERPOLATION: i32 = 2178;
pub const IDLE_DIM: i32 = 2211;
pub const IDLE_SECONDS: i32 = 2212;
pub const IDLE_FULLSCREEN: i32 = 2213;
pub const IDLE_MEDIA: i32 = 2214;
pub const RESTORE_AT_STARTUP: i32 = 2215;
pub const RESTORE_ON_RESUME: i32 = 2216;
pub const RESTORE_ON_RECONNECT: i32 = 2217;
pub const TRAY_WHEEL: i32 = 2218;
pub const TRAY_WHEEL_STEP: i32 = 2219;
pub const TRAY_WHEEL_REVERSE: i32 = 2220;
pub const BRIGHTNESS_OSD: i32 = 2221;
pub const INTERFACE_MOTION: i32 = 2222;
pub const MATERIAL_SYSTEM: i32 = 2223;
pub const MATERIAL_SOLID: i32 = 2224;
pub const TRAY_ICON_BRAND: i32 = 2225;
pub const TRAY_ICON_BRIGHTNESS: i32 = 2226;
pub const TWINKLE_IMPORT: i32 = 2227;
pub const IDENTIFY_DISPLAYS: i32 = 2228;
pub const LANGUAGE_SYSTEM: i32 = 2229;
pub const LANGUAGE_ZH: i32 = 2230;
pub const LANGUAGE_EN: i32 = 2231;
pub const AUTO_CHECK_UPDATES: i32 = 2232;
pub const UPDATE_CHANNEL_STABLE: i32 = 2233;
pub const UPDATE_CHANNEL_PREVIEW: i32 = 2234;
pub const CHECK_UPDATES: i32 = 2235;
pub const DISPLAY_DIAGNOSTICS: i32 = 2236;
pub const TRAY_INLINE_CONTROLS: i32 = 2240;
pub const GAMMA_DIM_ENABLED: i32 = 2241;
pub const GAMMA_DIM_PERCENT: i32 = 2242;
pub const ALS_ENABLED: i32 = 2243;
pub const ALS_SOURCE_WINDOWS: i32 = 2244;
pub const ALS_SOURCE_YOCTO: i32 = 2245;
pub const ALS_POLL_SECS: i32 = 2246;
pub const ALS_YOCTO_URL: i32 = 2247;
pub const UDP_ENABLED: i32 = 2248;
pub const UDP_PORT: i32 = 2249;
pub const UDP_ALLOW_LAN: i32 = 2250;
pub const UDP_KEY: i32 = 2251;
pub const AUTO_INSTALL_UPDATES: i32 = 2252;
pub const PANEL_IDLE_RELEASE: i32 = 2253;
pub const HDR_AUTO_SDR: i32 = 2254;
pub const BRIGHTNESS_KEYS: [i32; 4] = [2181, 2182, 2183, 2184];
pub const BRIGHTNESS_KEY_SCOPE: i32 = 2185;
pub const BRIGHTNESS_SET_PERCENT: i32 = 2186;
pub const BRIGHTNESS_STEP_PERCENT: i32 = 2187;
pub const BRIGHTNESS_CYCLE_PERCENTAGES: i32 = 2188;
pub const BRIGHTNESS_CYCLE_MODE: i32 = 2189;
pub const BRIGHTNESS_SEQUENCES: i32 = 2190;
pub const VCP_HOTKEYS: i32 = 2191;
const DEVICE_SLIDER_BASE: i32 = 3000;
pub const BRIGHTNESS_EXT_SLIDER: i32 = 2161;
pub const BRIGHTNESS_EXT_VALUE: i32 = 2162;
pub const BRIGHTNESS_INT_SLIDER: i32 = 2163;
pub const BRIGHTNESS_INT_VALUE: i32 = 2164;
pub const BRIGHTNESS_LINK: i32 = 2165;
pub const REFRESH_DISPLAYS: i32 = 2166;
pub const DISPLAY_SETTINGS: i32 = 2167;
pub const DISPLAY_VCP: i32 = 2168;
pub const DISPLAY_SDR: i32 = 2169;
pub const NAV_OVERVIEW: i32 = 2201;
pub const NAV_DISPLAYS: i32 = 2202;
pub const NAV_TRIGGERS: i32 = 2203;
pub const NAV_AUTOMATION: i32 = 2204;
pub const NAV_SETTINGS: i32 = 2205;
pub const NAV_SCREEN_OFF: i32 = 2206;
pub const NAV_APPEARANCE: i32 = 2207;

const BODY_H: i32 = 164;
const FLUENT_TITLEBAR_H: i32 = 42;
const FLUENT_BODY_H: i32 = 122;
const FLUENT_NAV_EXPANDED_W: i32 = 192;
const FLUENT_NAV_COMPACT_W: i32 = 56;
const FLUENT_NAV_EXPAND_MIN_W: i32 = 740;
const FOOTER_H: i32 = 40;
const INLINE_FIELD_WIDTH: i32 = 176;
// commctrl.h aliases TBM_GETPOS to WM_USER; windows 0.58 omits the alias.
const TBM_GETPOS: u32 = WM_USER;
const TBM_GETRANGEMIN: u32 = WM_USER + 1;
const TBM_GETRANGEMAX: u32 = WM_USER + 2;
const TB_THUMBPOSITION: usize = 4;
const TB_ENDTRACK: usize = 8;

#[derive(Clone)]
struct Row {
    title: &'static str,
    desc: &'static str,
    group: usize,
    kind: RowKind,
}
#[derive(Clone)]
enum RowKind {
    Toggle(i32),
    TogglePair([(i32, &'static str, &'static str); 2]),
    DisplayStatus,
    Display(usize),
    Choice(Vec<(i32, &'static str, i32)>),
    Hotkey(i32),
    Action(i32),
    Delay,
    Time(i32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Overview,
    Displays,
    ScreenOff,
    Triggers,
    Automation,
    Appearance,
    Settings,
}

impl Page {
    fn has_brightness_controls(self) -> bool {
        matches!(self, Self::Overview)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct DisclosureFlags {
    gamma_enabled: bool,
    delay_mode: bool,
    desktop_enabled: bool,
    schedule_enabled: bool,
    als_enabled: bool,
    als_yocto: bool,
    idle_enabled: bool,
    tray_wheel_enabled: bool,
    udp_enabled: bool,
}

impl DisclosureFlags {
    fn from_config(cfg: &Config) -> Self {
        Self {
            gamma_enabled: cfg.gamma_dim.enabled,
            delay_mode: cfg.restore_mode == RestoreMode::Delay,
            desktop_enabled: cfg.desktop_trigger_enabled,
            schedule_enabled: cfg.schedule_enabled,
            als_enabled: cfg.ambient_light.enabled,
            als_yocto: cfg.ambient_light.source == AmbientSource::YoctoHttp,
            idle_enabled: cfg.idle.enabled,
            tray_wheel_enabled: cfg.tray_wheel_enabled,
            udp_enabled: cfg.udp_server.enabled,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct DisplayReading {
    pub name: String,
    pub detail: String,
    pub device_id: Option<String>,
    pub percent: Option<u32>,
}
fn display_control(index: usize) -> (i32, i32) {
    let id = DEVICE_SLIDER_BASE + index as i32 * 2;
    (id, id + 1)
}
pub fn display_index(id: i32) -> Option<usize> {
    (id >= DEVICE_SLIDER_BASE).then(|| ((id - DEVICE_SLIDER_BASE) / 2) as usize)
}
fn brightness_slider(id: i32) -> bool {
    id >= DEVICE_SLIDER_BASE && id % 2 == 0
}
fn edit_control(id: i32) -> bool {
    matches!(
        id,
        DELAY
            | DARK_TIME
            | LIGHT_TIME
            | AUTOMATION_TRANSITION
            | IDLE_SECONDS
            | TRAY_WHEEL_STEP
            | BRIGHTNESS_SET_PERCENT
            | BRIGHTNESS_STEP_PERCENT
            | BRIGHTNESS_CYCLE_PERCENTAGES
            | GAMMA_DIM_PERCENT
            | ALS_POLL_SECS
            | ALS_YOCTO_URL
            | UDP_PORT
            | UDP_KEY
    ) || (id >= DEVICE_SLIDER_BASE && id % 2 == 1)
}
#[derive(Clone)]
struct Placement {
    row: Row,
    y: i32,
    height: i32,
    text_width: i32,
}
type Position = (HWND, i32, i32, i32, i32);
unsafe fn window_rect_in(hwnd: HWND, parent: HWND) -> RECT {
    let mut area = RECT::default();
    let _ = GetWindowRect(hwnd, &mut area);
    let mut origin = POINT {
        x: area.left,
        y: area.top,
    };
    let _ = ScreenToClient(parent, &mut origin);
    rect(
        origin.x,
        origin.y,
        area.right - area.left,
        area.bottom - area.top,
    )
}
unsafe fn validate_surface(p: &Panel, hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let _ = BeginPaint(hwnd, &mut ps);
    let _ = EndPaint(hwnd, &ps);
    if ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top {
        p.invalidate_window(hwnd);
    }
}
/// Native HWNDs own input geometry. The root owns their visual pixels, so do
/// not let USER copy or paint intermediate child positions during a batch.
unsafe fn move_batch(positions: &[Position]) -> bool {
    let changed: Vec<_> = positions
        .iter()
        .filter_map(|&(h, x, y, width, height)| {
            let parent = GetParent(h).ok()?;
            let mut old = RECT::default();
            let _ = GetWindowRect(h, &mut old);
            let mut origin = POINT {
                x: old.left,
                y: old.top,
            };
            let _ = ScreenToClient(parent, &mut origin);
            let old = rect(
                origin.x,
                origin.y,
                old.right - old.left,
                old.bottom - old.top,
            );
            let new = rect(x, y, width, height);
            (old != new).then_some((h, parent, old, new))
        })
        .collect();
    if changed.is_empty() {
        return false;
    }
    let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW | SWP_NOCOPYBITS;
    let mut batch = BeginDeferWindowPos(changed.len() as i32).ok();
    for &(h, _, _, r) in &changed {
        if let Some(current) = batch {
            batch = DeferWindowPos(
                current,
                h,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                flags,
            )
            .ok();
        }
    }
    if !batch.is_some_and(|batch| EndDeferWindowPos(batch).is_ok()) {
        for &(h, _, _, r) in &changed {
            let _ = SetWindowPos(
                h,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                flags,
            );
        }
    }
    true
}

unsafe fn visibility_batch(parent: HWND, controls: &[(i32, HWND)], visible: &[HWND]) -> bool {
    let changes: Vec<_> = controls
        .iter()
        .filter_map(|&(_, child)| {
            if GetParent(child).ok() != Some(parent) {
                return None;
            }
            let show = visible.contains(&child);
            let own_visibility = GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
            (own_visibility != show)
                .then_some((child, if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW }))
        })
        .collect();
    if changes.is_empty() {
        return false;
    }
    let flags =
        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_NOREDRAW | SWP_NOCOPYBITS;
    let mut batch = BeginDeferWindowPos(changes.len() as i32).ok();
    for &(child, visibility) in &changes {
        batch = batch.and_then(|batch| {
            DeferWindowPos(batch, child, None, 0, 0, 0, 0, flags | visibility).ok()
        });
    }
    if !batch.is_some_and(|batch| EndDeferWindowPos(batch).is_ok()) {
        for (child, visibility) in changes {
            let _ = SetWindowPos(child, None, 0, 0, 0, 0, flags | visibility);
        }
    }
    true
}

/// Compose each update off-screen and publish it once. Keep native input and
/// the target DC's child/sibling clipping intact.
struct Buffer {
    handle: isize,
    dc: HDC,
    alpha: bool,
}
impl Buffer {
    unsafe fn begin(target: HDC, area: &RECT, alpha: bool) -> Self {
        let mut dc = HDC::default();
        let format = if alpha {
            BPBF_TOPDOWNDIB
        } else {
            BPBF_COMPATIBLEBITMAP
        };
        let handle = BeginBufferedPaint(target, area, format, None, &mut dc);
        if handle != 0 && alpha {
            let _ = BufferedPaintClear(handle, Some(area));
        }
        Self {
            handle,
            dc: if handle == 0 { target } else { dc },
            alpha: handle != 0 && alpha,
        }
    }
    unsafe fn mark_opaque(&self, area: RECT) {
        if self.alpha && area.right > area.left && area.bottom > area.top {
            let _ = BufferedPaintSetAlpha(self.handle, Some(&area), 255);
        }
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                let _ = EndBufferedPaint(self.handle, true);
            }
        }
    }
}
struct Paint {
    hwnd: HWND,
    ps: PAINTSTRUCT,
    buffer: Option<Buffer>,
    dc: HDC,
    caret: Option<HWND>,
}
impl Paint {
    unsafe fn begin(p: &Panel) -> Self {
        let hwnd = p.root.get();
        let mut ps = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut ps);
        // Focused native EDIT clients retain their own text/selection/IME/caret
        // paint outside sizing/switching transitions. Unfocused EDITs and every
        // other pixel (including edit frames) are composited into this single
        // offscreen buffer so rapid page switches and scrolls never show stale
        // pixels or blank gray cutouts.
        let focus = GetFocus();
        let caret = ((p.sizing.get() || p.switching.get())
            && edit_control(GetDlgCtrlID(focus))
            && GetParent(focus).ok() == Some(p.body.get())
            && HideCaret(focus).is_ok())
        .then_some(focus);
        let controls = p.controls.borrow().clone();
        for (_, edit) in controls.into_iter().filter(|(id, _)| edit_control(*id)) {
            if p.edit_uses_native_paint(edit) && IsWindowVisible(edit).as_bool() {
                let mut client = RECT::default();
                let _ = GetClientRect(edit, &mut client);
                let mut origin = POINT::default();
                let _ = ClientToScreen(edit, &mut origin);
                let _ = ScreenToClient(hwnd, &mut origin);
                let client = rect(origin.x, origin.y, client.right, client.bottom);
                let body = window_rect_in(p.body.get(), hwnd);
                let mut visible = RECT::default();
                if IntersectRect(&mut visible, &client, &body).as_bool() {
                    ExcludeClipRect(
                        target,
                        visible.left,
                        visible.top,
                        visible.right,
                        visible.bottom,
                    );
                }
            }
        }
        let buffer = Buffer::begin(target, &ps.rcPaint, p.backdrop_ready.get());
        let dc = buffer.dc;
        Self {
            hwnd,
            ps,
            buffer: Some(buffer),
            dc,
            caret,
        }
    }
}
impl Drop for Paint {
    fn drop(&mut self) {
        unsafe {
            drop(self.buffer.take());
            let _ = EndPaint(self.hwnd, &self.ps);
            if let Some(caret) = self.caret {
                let _ = ShowCaret(caret);
            }
        }
    }
}
type GroupBox = (usize, &'static str, i32, i32, i32);

struct Panel {
    owner: HWND,
    root: Cell<HWND>,
    body: Cell<HWND>,
    status: Cell<HWND>,
    syncing: Cell<bool>,
    ready: Cell<bool>,
    sizing: Cell<bool>,
    switching: Cell<bool>,
    dpi: Cell<u32>,
    scroll: Cell<i32>,
    total: Cell<i32>,
    layout_bounds: Cell<(i32, i32, i32, u32)>,
    fonts: RefCell<Vec<HFONT>>,
    controls: RefCell<Vec<(i32, HWND)>>,
    placements: RefCell<Vec<Placement>>,
    groups: RefCell<Vec<GroupBox>>,
    surface: Cell<HBRUSH>,
    background: Cell<HBRUSH>,
    layer_brush: Cell<HBRUSH>,
    control_brush: Cell<HBRUSH>,
    colors: Cell<theme::Palette>,
    theme: Cell<Theme>,
    material: Cell<PanelMaterial>,
    backdrop_ready: Cell<bool>,
    glass_theme: Cell<HTHEME>,
    locale: Cell<Locale>,
    dark_state: Cell<bool>,
    update_checking: Cell<bool>,
    system_dark: Cell<bool>,
    system_theme_pending: Cell<bool>,
    capturing: Cell<i32>,
    capture_focus_pending: Cell<bool>,
    test_mode: bool,
    buffered: bool,
    last_values: RefCell<Vec<(i32, String)>>,
    footer: Cell<i32>,
    page: Cell<Page>,
    disclosure: Cell<DisclosureFlags>,
    display_readings: RefCell<Vec<DisplayReading>>,
    display_status: RefCell<String>,
    display_interactive: Cell<bool>,
    pending_display_targets: RefCell<BTreeMap<String, u32>>,
}
impl Drop for Panel {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts.get_mut().drain(..) {
                let _ = DeleteObject(f);
            }
            let _ = DeleteObject(self.surface.get());
            let _ = DeleteObject(self.background.get());
            let _ = DeleteObject(self.layer_brush.get());
            let _ = DeleteObject(self.control_brush.get());
            let glass_theme = self.glass_theme.replace(HTHEME::default());
            if !glass_theme.is_invalid() {
                let _ = CloseThemeData(glass_theme);
            }
            if self.buffered {
                let _ = BufferedPaintUnInit();
            }
        }
    }
}
impl Panel {
    fn is_fluent(&self) -> bool {
        self.colors.get().style == InterfaceStyle::Fluent
    }
    fn nav_compact(&self, root_width_px: i32) -> bool {
        if !self.is_fluent() {
            return false;
        }
        let logical_w = root_width_px * 96 / self.dpi.get().max(96) as i32;
        logical_w < FLUENT_NAV_EXPAND_MIN_W
    }
    fn nav_pane_width(&self, root_width_px: i32) -> i32 {
        if !self.is_fluent() {
            return 0;
        }
        if self.nav_compact(root_width_px) {
            self.scale(FLUENT_NAV_COMPACT_W)
        } else {
            self.scale(FLUENT_NAV_EXPANDED_W)
        }
    }
    fn body_top(&self) -> i32 {
        if self.is_fluent() {
            self.scale(FLUENT_BODY_H)
        } else {
            self.scale(BODY_H)
        }
    }
    fn body_brush(&self) -> HBRUSH {
        if self.is_fluent() {
            self.layer_brush.get()
        } else {
            self.background.get()
        }
    }
    fn body_bg_color(&self) -> COLORREF {
        if self.is_fluent() {
            self.colors.get().layer
        } else {
            self.colors.get().bg
        }
    }
    unsafe fn edit_uses_native_paint(&self, edit: HWND) -> bool {
        !self.sizing.get() && !self.switching.get() && GetFocus() == edit
    }
    fn header_theme_label(&self) -> &'static str {
        let locale = self.locale.get();
        if self.system_theme_pending.get() {
            tr(locale, "切换中…", "Switching…")
        } else if self.colors.get().dark {
            tr(locale, "浅色模式", "Light mode")
        } else {
            tr(locale, "深色模式", "Dark mode")
        }
    }
    unsafe fn sync_header_theme_button(&self) {
        let button = self.control(HEADER_THEME_TOGGLE);
        if button.0.is_null() {
            return;
        }
        let target_label = self.header_theme_label();
        let text_changed = text(button) != target_label;
        if text_changed {
            set_text(button, target_label);
        }
        let pending = self.system_theme_pending.get();
        let enabled_changed = IsWindowEnabled(button).as_bool() == pending;
        if enabled_changed {
            let _ = EnableWindow(button, !pending);
        }
        if text_changed || enabled_changed {
            self.invalidate_window(button);
        }
    }
    unsafe fn invalidate_window(&self, h: HWND) {
        if !self.ready.get() {
            return;
        }
        let mut area = window_rect_in(h, self.root.get());
        if GetParent(h).ok() == Some(self.body.get()) {
            let body = window_rect_in(self.body.get(), self.root.get());
            let mut clipped = RECT::default();
            if !IntersectRect(&mut clipped, &area, &body).as_bool() {
                return;
            }
            area = clipped;
        }
        let _ = RedrawWindow(
            self.root.get(),
            Some(&area),
            None,
            RDW_INVALIDATE | RDW_NOCHILDREN,
        );
    }
    fn dwm_margins(&self) -> MARGINS {
        if self.backdrop_ready.get() {
            MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            }
        } else {
            MARGINS {
                cxLeftWidth: 1,
                cxRightWidth: 1,
                cyTopHeight: 1,
                cyBottomHeight: 1,
            }
        }
    }
    unsafe fn apply_backdrop(&self) {
        let material = self.material.get();
        let want_glass = !self.test_mode
            && material != PanelMaterial::Solid
            && theme::system_transparency_enabled();
        let backdrop_type = if want_glass {
            match material {
                PanelMaterial::Solid => DWMSBT_NONE,
                PanelMaterial::Mica => DWMSBT_MAINWINDOW,
                PanelMaterial::Acrylic => DWMSBT_TRANSIENTWINDOW,
                PanelMaterial::MicaAlt => DWMSBT_TABBEDWINDOW,
            }
        } else {
            DWMSBT_NONE
        };
        let ok = DwmSetWindowAttribute(
            self.root.get(),
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop_type as *const DWM_SYSTEMBACKDROP_TYPE).cast(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok();
        let active = want_glass && ok;
        self.backdrop_ready.set(active);
        let margins = self.dwm_margins();
        let _ = DwmExtendFrameIntoClientArea(self.root.get(), &margins);
    }
    unsafe fn draw_label_glass(
        &self,
        dc: HDC,
        area: RECT,
        text: &str,
        f: HFONT,
        color: COLORREF,
        flags: DRAW_TEXT_FORMAT,
    ) {
        if !self.backdrop_ready.get() {
            label(dc, area, text, f, color, flags);
            return;
        }
        let mut htheme = self.glass_theme.get();
        if htheme.is_invalid() {
            htheme = OpenThemeData(self.root.get(), w!("Window"));
            self.glass_theme.set(htheme);
        }
        if !htheme.is_invalid() {
            let utf16: Vec<u16> = text.encode_utf16().collect();
            if draw_theme_text_clipped(htheme, dc, area, &utf16, f, color, flags) {
                return;
            }
        }
        label(dc, area, text, f, color, flags);
    }
    unsafe fn apply_appearance(&self, mode: Theme, material: PanelMaterial) {
        self.theme.set(mode);
        let previous = self.colors.get();
        let previous_material = self.material.replace(material);
        let previous_backdrop = self.backdrop_ready.get();
        let dark = mode.is_dark(self.system_dark.get());
        let colors = theme::palette_for(dark, InterfaceStyle::Fluent, self.test_mode);
        let material_changed = previous_material != material;
        let transparency_changed = !self.test_mode
            && (material != PanelMaterial::Solid && theme::system_transparency_enabled())
                != previous_backdrop;
        if previous == colors && !material_changed && !transparency_changed {
            return;
        }
        self.colors.set(colors);
        let background = self.background.replace(CreateSolidBrush(colors.bg));
        let surface = self.surface.replace(CreateSolidBrush(colors.surface));
        let layer_brush = self.layer_brush.replace(CreateSolidBrush(colors.layer));
        let control_brush = self.control_brush.replace(CreateSolidBrush(colors.control));
        if previous.dark != dark || material_changed || transparency_changed {
            self.window_theme();
        }
        self.sync_header_theme_button();
        // State/brushes are current before any Win32 call can synchronously paint.
        let _ = RedrawWindow(
            self.root.get(),
            None,
            None,
            RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
        let _ = DeleteObject(background);
        let _ = DeleteObject(surface);
        let _ = DeleteObject(layer_brush);
        let _ = DeleteObject(control_brush);
    }
    unsafe fn sync_system_theme_buttons(&self) {
        let dark = self.system_dark.get();
        for (id, selected) in [(SYSTEM_THEME_LIGHT, !dark), (SYSTEM_THEME_DARK, dark)] {
            let button = self.control(id);
            let checked = SendMessageW(button, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
            if checked != selected {
                SendMessageW(
                    button,
                    BM_SETCHECK,
                    WPARAM(usize::from(selected)),
                    LPARAM(0),
                );
                self.invalidate_window(button);
            }
        }
    }
    fn control_theme_name(&self) -> PCWSTR {
        if self.colors.get().dark {
            w!("DarkMode_Explorer")
        } else {
            w!("Explorer")
        }
    }
    unsafe fn window_theme(&self) {
        let colors = self.colors.get();
        let dark = BOOL::from(colors.dark);
        let _ = DwmSetWindowAttribute(
            self.root.get(),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            size_of::<BOOL>() as u32,
        );
        let border_color = if colors.style == InterfaceStyle::Fluent {
            colors.line
        } else {
            COLORREF(DWMWA_COLOR_DEFAULT)
        };
        let _ = DwmSetWindowAttribute(
            self.root.get(),
            DWMWA_BORDER_COLOR,
            (&border_color as *const COLORREF).cast(),
            size_of::<COLORREF>() as u32,
        );
        self.apply_backdrop();
        let name = self.control_theme_name();
        let _ = SetWindowTheme(self.body.get(), name, PCWSTR::null());
        let controls = self.controls.borrow().clone();
        for (_, h) in controls {
            let _ = SetWindowTheme(h, name, PCWSTR::null());
        }
    }
    fn scale(&self, v: i32) -> i32 {
        ((v as i64 * self.dpi.get() as i64 + 48) / 96) as i32
    }
    fn control(&self, id: i32) -> HWND {
        self.controls
            .borrow()
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, h)| *h)
            .unwrap_or_default()
    }
    unsafe fn fonts(&self) {
        let old = std::mem::take(&mut *self.fonts.borrow_mut());
        // WinUI 3 Fluent 2 type ramp: Body 14, Caption 12, Title 26 SemiBold,
        // BodyStrong 14 SemiBold, TitleBar Caption 12.
        *self.fonts.borrow_mut() = vec![
            font(self.scale(14), 400),
            font(self.scale(12), 400),
            font(self.scale(26), 600),
            font(self.scale(14), 600),
            font(self.scale(12), 400),
        ];
        let controls = self.controls.borrow().clone();
        for (id, h) in controls {
            let current = self.fonts.borrow()[if id == STATUS || id == ABOUT { 1 } else { 0 }];
            SendMessageW(h, WM_SETFONT, WPARAM(current.0 as usize), LPARAM(1));
        }
        for f in old {
            let _ = DeleteObject(f);
        }
    }
    unsafe fn make(
        &self,
        parent: HWND,
        id: i32,
        class: PCWSTR,
        text: &str,
        style: u32,
    ) -> Result<HWND, String> {
        self.make_control(parent, id, class, text, style, true)
    }
    unsafe fn make_control(
        &self,
        parent: HWND,
        id: i32,
        class: PCWSTR,
        text: &str,
        style: u32,
        visible: bool,
    ) -> Result<HWND, String> {
        let visibility = if visible { WS_VISIBLE.0 } else { 0 };
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(wide(text).as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | visibility | WS_TABSTOP.0 | style),
            0,
            0,
            10,
            10,
            parent,
            HMENU(id as usize as *mut _),
            instance(),
            None,
        )
        .map_err(|e| format!("创建控件 {id} 失败：{e}"))?;
        let body_font = self.fonts.borrow()[0];
        SendMessageW(h, WM_SETFONT, WPARAM(body_font.0 as usize), LPARAM(0));
        let _ = SetWindowTheme(h, self.control_theme_name(), PCWSTR::null());
        self.controls.borrow_mut().push((id, h));
        let _ = SetWindowSubclass(h, Some(widget_proc), 2, self.root.get().0 as usize);
        Ok(h)
    }
    fn rows(locale: Locale) -> Vec<Row> {
        let l = |zh: &'static str, en: &'static str| tr(locale, zh, en);
        vec![
            Row {
                title: l("模拟熄屏热键", "Simulated dim hotkey"),
                desc: l(
                    "点击后按键盘或鼠标按键；Esc 取消",
                    "Click then press key or mouse button; Esc cancels",
                ),
                group: 0,
                kind: RowKind::Hotkey(HOTKEY),
            },
            Row {
                title: l("双击触发", "Double-tap trigger"),
                desc: l(
                    "开启后连续按两次；关闭时按一次",
                    "Press twice when enabled; single press when off",
                ),
                group: 0,
                kind: RowKind::Toggle(HOTKEY_DOUBLE),
            },
            Row {
                title: l("启用桌面触发", "Desktop trigger"),
                desc: l(
                    "不响应图标与窗口；酷呆接管时暂停",
                    "Blank desktop only; pauses when desktop shells take over",
                ),
                group: 1,
                kind: RowKind::Toggle(DESKTOP_ENABLED),
            },
            Row {
                title: l("模拟熄屏桌面热键", "Desktop trigger hotkey"),
                desc: l(
                    "仅桌面空白处；支持键盘与鼠标",
                    "Blank desktop area only; supports keyboard or mouse",
                ),
                group: 1,
                kind: RowKind::Hotkey(DESKTOP_HOTKEY),
            },
            Row {
                title: l("双击触发", "Double-tap trigger"),
                desc: l(
                    "独立设置；侧键可避开左键双击冲突",
                    "Independent setting; side buttons avoid double-click conflicts",
                ),
                group: 1,
                kind: RowKind::Toggle(DESKTOP_DOUBLE),
            },
            Row {
                title: l("界面语言", "Language"),
                desc: l(
                    "切换界面显示语言，立即生效",
                    "Switch interface language immediately",
                ),
                group: 2,
                kind: RowKind::Choice(vec![
                    (LANGUAGE_SYSTEM, l("跟随系统", "System"), 112),
                    (LANGUAGE_ZH, "简体中文", 98),
                    (LANGUAGE_EN, "English", 94),
                ]),
            },
            Row {
                title: l("面板材质", "Window backdrop"),
                desc: l(
                    "窗口背景材质，需开启系统透明",
                    "Window backdrop (requires transparency)",
                ),
                group: 2,
                kind: RowKind::Choice(vec![
                    (PANEL_MATERIAL_SOLID, l("纯色", "Solid"), 68),
                    (PANEL_MATERIAL_ACRYLIC, l("亚克力", "Acrylic"), 82),
                    (PANEL_MATERIAL_MICA, l("云母", "Mica"), 68),
                    (PANEL_MATERIAL_MICA_ALT, l("云母 Alt", "Mica Alt"), 94),
                ]),
            },
            Row {
                title: l("Windows 系统外观", "Windows appearance"),
                desc: l(
                    "同步切换任务栏和应用的深浅模式",
                    "Switch Windows taskbar and app light/dark theme",
                ),
                group: 2,
                kind: RowKind::Choice(vec![
                    (SYSTEM_THEME_LIGHT, l("浅色", "Light"), 88),
                    (SYSTEM_THEME_DARK, l("深色", "Dark"), 88),
                ]),
            },
            Row {
                title: l("面板主题", "App theme"),
                desc: l(
                    "设置本工具的配色，可跟随 Windows",
                    "Set app color theme or follow Windows",
                ),
                group: 2,
                kind: RowKind::Choice(vec![
                    (THEME_LIGHT, l("浅色", "Light"), 88),
                    (THEME_DARK, l("深色", "Dark"), 88),
                    (THEME_SYSTEM, l("跟随系统", "System"), 116),
                ]),
            },
            Row {
                title: l("弹出动效", "Flyout motion"),
                desc: l(
                    "托盘浮层打开时使用短过渡，遵循系统辅助功能设置",
                    "Short tray flyout transition; honors Windows animation setting",
                ),
                group: 19,
                kind: RowKind::Toggle(INTERFACE_MOTION),
            },
            Row {
                title: l("托盘浮层材质", "Flyout material"),
                desc: l(
                    "系统不支持透明效果时显示纯色",
                    "Falls back to solid when transparency is unavailable",
                ),
                group: 19,
                kind: RowKind::Choice(vec![
                    (MATERIAL_SYSTEM, l("系统效果", "System"), 124),
                    (MATERIAL_SOLID, l("纯色", "Solid"), 94),
                ]),
            },
            Row {
                title: l("托盘图标", "Tray icon"),
                desc: l(
                    "选择通知区域图标，自动适配浅深色任务栏",
                    "Auto-adapts icon color to light/dark taskbars",
                ),
                group: 19,
                kind: RowKind::Choice(vec![
                    (TRAY_ICON_BRAND, l("品牌图标", "Brand"), 124),
                    (TRAY_ICON_BRIGHTNESS, l("亮度图标", "Brightness"), 124),
                ]),
            },
            Row {
                title: l("亮度联动", "Link brightness"),
                desc: l(
                    "按相同的亮度百分点调整所选屏幕",
                    "Adjust all displays together by the same percentage delta",
                ),
                group: 3,
                kind: RowKind::Toggle(BRIGHTNESS_LINK),
            },
            Row {
                title: l("刷新显示器", "Refresh displays"),
                desc: l(
                    "重新读取连接状态与当前亮度",
                    "Re-read connected displays and current brightness",
                ),
                group: 3,
                kind: RowKind::Action(REFRESH_DISPLAYS),
            },
            Row {
                title: l("识别显示器", "Identify displays"),
                desc: l(
                    "在各屏幕上短暂显示 Windows 屏幕编号",
                    "Briefly show Windows screen numbers on each display",
                ),
                group: 3,
                kind: RowKind::Action(IDENTIFY_DISPLAYS),
            },
            Row {
                title: l("显示器设置", "Display settings"),
                desc: l(
                    "编辑名称、顺序、自定义主亮度 VCP 码（0x13/0x6B）与校准曲线",
                    "Edit names, order, custom main VCP code and calibration curves",
                ),
                group: 3,
                kind: RowKind::Action(DISPLAY_SETTINGS),
            },
            Row {
                title: l(
                    "对比度 / 音量 / 输入源 (VCP)",
                    "Contrast / Volume / Input (VCP)",
                ),
                desc: l(
                    "外接屏 DDC/CI 对比度 (0x12)、音量 (0x62)、输入源 (0x60) 与自定义 VCP",
                    "DDC/CI contrast (0x12), volume (0x62), input (0x60) & custom VCP",
                ),
                group: 13,
                kind: RowKind::Action(DISPLAY_VCP),
            },
            Row {
                title: l("HDR 自动使用 SDR 白级", "Auto SDR white for HDR"),
                desc: l(
                    "检测到屏幕开启 HDR 时自动用 SDR 白级调光",
                    "Automatically use SDR white level when HDR is active",
                ),
                group: 13,
                kind: RowKind::Toggle(HDR_AUTO_SDR),
            },
            Row {
                title: l("HDR 中的 SDR 白级", "HDR SDR white level"),
                desc: l(
                    "逐屏调节 HDR 模式下标准动态范围内容的亮度",
                    "Adjust per-display SDR content brightness in HDR mode",
                ),
                group: 13,
                kind: RowKind::Action(DISPLAY_SDR),
            },
            Row {
                title: l("托盘浮层显示快捷控制", "Tray inline quick controls"),
                desc: l(
                    "在托盘面板直接展示高级属性、SDR、HDR 与极暗快捷入口",
                    "Show Advanced, SDR, HDR and Ultra Dim shortcuts in the tray popup",
                ),
                group: 19,
                kind: RowKind::Toggle(TRAY_INLINE_CONTROLS),
            },
            Row {
                title: l("Gamma 软件压暗（实验）", "Gamma software dimming (beta)"),
                desc: l(
                    "低于硬件 0% 进一步软件压暗，保留最低 15% 安全亮度并退出自动还原",
                    "Dim below hardware 0% via gamma ramp with 15% safety floor",
                ),
                group: 14,
                kind: RowKind::Toggle(GAMMA_DIM_ENABLED),
            },
            Row {
                title: l("软件压暗强度", "Software dim strength"),
                desc: l(
                    "0–85%，数值越大画面越暗（0 为不额外压暗）",
                    "0–85%, higher values darken further (0 = no extra dimming)",
                ),
                group: 14,
                kind: RowKind::Time(GAMMA_DIM_PERCENT),
            },
            Row {
                title: l(
                    "环境光自动调光（实验）",
                    "Ambient light auto-brightness (beta)",
                ),
                desc: l(
                    "根据环境光照度自动调节亮度，手动调光后让步 10 分钟",
                    "Adjust brightness from ambient lux; yields 10 min after manual edits",
                ),
                group: 18,
                kind: RowKind::Toggle(ALS_ENABLED),
            },
            Row {
                title: l("环境光传感器来源", "Ambient sensor source"),
                desc: l(
                    "Windows 内置 ALS 或局域网 Yocto-Light VirtualHub",
                    "Windows built-in ALS or local Yocto-Light VirtualHub",
                ),
                group: 18,
                kind: RowKind::Choice(vec![
                    (
                        ALS_SOURCE_WINDOWS,
                        l("Windows 内置 ALS", "Windows ALS"),
                        170,
                    ),
                    (ALS_SOURCE_YOCTO, l("Yocto HTTP", "Yocto HTTP"), 136),
                ]),
            },
            Row {
                title: l("环境光采样间隔", "Ambient poll interval"),
                desc: l("1–60 秒，默认 5 秒", "1–60 seconds (default 5)"),
                group: 18,
                kind: RowKind::Time(ALS_POLL_SECS),
            },
            Row {
                title: l("Yocto VirtualHub 地址", "Yocto VirtualHub URL"),
                desc: l(
                    "例如 http://127.0.0.1:4444/api/lightSensor.json",
                    "e.g. http://127.0.0.1:4444/api/lightSensor.json",
                ),
                group: 18,
                kind: RowKind::Time(ALS_YOCTO_URL),
            },
            Row {
                title: l("熄屏时光标", "Cursor while dim"),
                desc: l(
                    "亮屏时始终恢复指针",
                    "Pointer is always restored when waking",
                ),
                group: 15,
                kind: RowKind::Choice(vec![
                    (CUR_AUTO, l("远控保留，其余隐藏", "Keep in remote"), 176),
                    (CUR_HIDE, l("始终隐藏", "Hide"), 104),
                    (CUR_KEEP, l("始终保留", "Keep"), 104),
                ]),
            },
            Row {
                title: l("切换屏幕", "Target displays"),
                desc: l(
                    "仅切换所选屏幕，选择自动保存",
                    "Only dim selected displays; saves automatically",
                ),
                group: 15,
                kind: RowKind::Action(SCREENS),
            },
            Row {
                title: l("亮度预设", "Brightness presets"),
                desc: l(
                    "一键应用内置（夜间/50%/75%/白天）与自定义亮度预设",
                    "Apply built-in (Night/50%/75%/Day) and custom presets",
                ),
                group: 3,
                kind: RowKind::Action(PRESETS),
            },
            Row {
                title: "",
                desc: "",
                group: 15,
                kind: RowKind::TogglePair([
                    (
                        EXT,
                        l("压暗外接屏", "Dim external"),
                        l("通过 DDC/CI 调节背光", "Backlight via DDC/CI"),
                    ),
                    (
                        INT,
                        l("压暗内置屏", "Dim internal"),
                        l("通过 WMI 调节背光", "Backlight via WMI"),
                    ),
                ]),
            },
            Row {
                title: l("熄屏时临时关闭 HDR", "Disable HDR while dim"),
                desc: l(
                    "恢复时还原熄屏前的 HDR 状态",
                    "Restores previous HDR state when waking",
                ),
                group: 15,
                kind: RowKind::Toggle(HDR),
            },
            Row {
                title: l("熄屏顺序", "Dim sequence"),
                desc: l(
                    "黑窗与背光的执行顺序",
                    "Order of overlay blackout and backlight dimming",
                ),
                group: 4,
                kind: RowKind::Choice(vec![
                    (BLACK, l("先黑后熄", "Black first"), 126),
                    (DIM, l("先熄后黑", "Dim first"), 126),
                    (FADE, l("淡入并行", "Fade parallel"), 126),
                ]),
            },
            Row {
                title: l("亮屏方式", "Wake behavior"),
                desc: l(
                    "写入成功先亮屏，后台回读确认",
                    "Reveal screen after write; verify readback in background",
                ),
                group: 4,
                kind: RowKind::Choice(vec![
                    (READY, l("写入完成即撤窗", "When ready"), 190),
                    (DELAY_MODE, l("固定延迟", "Fixed delay"), 126),
                ]),
            },
            Row {
                title: l("调光耗时", "Dim delay"),
                desc: l(
                    "固定延迟时，恢复后额外保留黑窗；ms",
                    "Extra overlay hold in fixed-delay mode (ms)",
                ),
                group: 4,
                kind: RowKind::Delay,
            },
            Row {
                title: l("定时模拟熄屏", "Scheduled dim"),
                desc: l(
                    "每天自动模拟熄屏或恢复",
                    "Automatically dim and wake daily on schedule",
                ),
                group: 5,
                kind: RowKind::Toggle(SCHEDULE),
            },
            Row {
                title: l("熄屏时间", "Dim time"),
                desc: l("24 小时制，例如 23:00", "24-hour format, e.g. 23:00"),
                group: 5,
                kind: RowKind::Time(DARK_TIME),
            },
            Row {
                title: l("亮屏时间", "Wake time"),
                desc: l(
                    "手动操作后 10 分钟内定时让步",
                    "Manual action pauses schedule for 10 minutes",
                ),
                group: 5,
                kind: RowKind::Time(LIGHT_TIME),
            },
            Row {
                title: l("运行自动化规则", "Run automation rules"),
                desc: l(
                    "按配置的星期、时段或固定时点执行规则",
                    "Run rules by weekday, window, fixed time or solar event",
                ),
                group: 5,
                kind: RowKind::Toggle(AUTOMATION_RULES),
            },
            Row {
                title: l("编辑自动化规则", "Edit automation rules"),
                desc: l(
                    "设置触发时间、星期和动作",
                    "Configure triggers, weekdays and actions",
                ),
                group: 5,
                kind: RowKind::Action(AUTOMATION_VIEW),
            },
            Row {
                title: l("时点间平滑调光", "Interpolate between times"),
                desc: l(
                    "在固定时点或日照节点之间逐屏过渡亮度",
                    "Smoothly interpolate brightness between fixed or solar times",
                ),
                group: 5,
                kind: RowKind::Toggle(AUTOMATION_INTERPOLATION),
            },
            Row {
                title: l("自动调光过渡", "Transition duration"),
                desc: l(
                    "离散时点与时段规则的过渡毫秒数，0 为立即调整",
                    "Fade duration in ms for discrete rules (0 = instant)",
                ),
                group: 5,
                kind: RowKind::Time(AUTOMATION_TRANSITION),
            },
            Row {
                title: l("亮度预设", "Brightness presets"),
                desc: l(
                    "保存逐屏亮度和 Windows 外观，供规则调用",
                    "Save per-display levels and Windows theme for rules",
                ),
                group: 5,
                kind: RowKind::Action(PRESET_EDITOR),
            },
            Row {
                title: l("应用亮度规则", "App brightness profiles"),
                desc: l(
                    "切换到指定程序时应用亮度设置",
                    "Apply brightness profiles when matching apps are focused",
                ),
                group: 5,
                kind: RowKind::Action(APP_PROFILES),
            },
            Row {
                title: l("空闲时压暗", "Idle dimming"),
                desc: l(
                    "降低当前操作范围内屏幕的亮度，检测到输入后恢复",
                    "Dim displays when idle and restore on keyboard/mouse input",
                ),
                group: 9,
                kind: RowKind::Toggle(IDLE_DIM),
            },
            Row {
                title: l("等待时间", "Idle timeout"),
                desc: l(
                    "无键鼠操作多少秒后压暗",
                    "Seconds without input before dimming",
                ),
                group: 9,
                kind: RowKind::Time(IDLE_SECONDS),
            },
            Row {
                title: l("全屏时暂停", "Pause on fullscreen"),
                desc: l(
                    "全屏应用处于前台时保留亮度",
                    "Skip idle dimming while a fullscreen app is active",
                ),
                group: 9,
                kind: RowKind::Toggle(IDLE_FULLSCREEN),
            },
            Row {
                title: l("媒体播放时暂停", "Pause during media"),
                desc: l(
                    "Windows 检测到媒体正在播放时保留亮度",
                    "Skip idle dimming while media playback is active",
                ),
                group: 9,
                kind: RowKind::Toggle(IDLE_MEDIA),
            },
            Row {
                title: l("启动时恢复亮度", "Restore on startup"),
                desc: l(
                    "恢复此应用上次确认的亮度",
                    "Reapply last confirmed brightness on app launch",
                ),
                group: 10,
                kind: RowKind::Toggle(RESTORE_AT_STARTUP),
            },
            Row {
                title: l("电脑唤醒时恢复亮度", "Restore on resume"),
                desc: l(
                    "等待显示链路就绪后应用记住的亮度",
                    "Reapply saved brightness after system wake",
                ),
                group: 10,
                kind: RowKind::Toggle(RESTORE_ON_RESUME),
            },
            Row {
                title: l("屏幕重新连接时恢复亮度", "Restore on reconnect"),
                desc: l(
                    "仅适用于有亮度记录的原显示器",
                    "Reapply saved brightness when a known display reconnects",
                ),
                group: 10,
                kind: RowKind::Toggle(RESTORE_ON_RECONNECT),
            },
            Row {
                title: l("托盘滚轮调光", "Tray scroll dimming"),
                desc: l(
                    "指针停在应用的托盘图标上时滚动",
                    "Scroll mouse wheel over the tray icon to adjust brightness",
                ),
                group: 20,
                kind: RowKind::Toggle(TRAY_WHEEL),
            },
            Row {
                title: l("滚轮步长", "Scroll step"),
                desc: l(
                    "每格增加或减少的百分比点",
                    "Percentage delta per wheel notch",
                ),
                group: 20,
                kind: RowKind::Time(TRAY_WHEEL_STEP),
            },
            Row {
                title: l("反向滚轮", "Reverse scroll"),
                desc: l("向上滚动时降低亮度", "Scroll up to decrease brightness"),
                group: 20,
                kind: RowKind::Toggle(TRAY_WHEEL_REVERSE),
            },
            Row {
                title: l("屏幕亮度提示", "Brightness OSD"),
                desc: l(
                    "托盘菜单、滚轮和快捷键操作后显示结果",
                    "Show brief on-screen readout after brightness actions",
                ),
                group: 19,
                kind: RowKind::Toggle(BRIGHTNESS_OSD),
            },
            Row {
                title: l("物理熄屏热键", "Physical power hotkey"),
                desc: l(
                    "录入键盘组合键或 F1–F24",
                    "Record a keyboard shortcut or F1–F24",
                ),
                group: 6,
                kind: RowKind::Hotkey(PHYSICAL_HOTKEY),
            },
            Row {
                title: l("双击触发", "Double-tap trigger"),
                desc: l(
                    "仅用于物理熄屏热键",
                    "Applies only to the physical power hotkey",
                ),
                group: 6,
                kind: RowKind::Toggle(PHYSICAL_DOUBLE),
            },
            Row {
                title: l("清除物理熄屏热键", "Clear physical hotkey"),
                desc: l(
                    "保留托盘与设置操作",
                    "Keep tray and settings buttons available",
                ),
                group: 6,
                kind: RowKind::Action(PHYSICAL_CLEAR),
            },
            Row {
                title: l("物理链路模拟", "Physical simulation"),
                desc: l(
                    "回放能力、断连、重连和恢复状态",
                    "Replay capability, disconnect and recovery states",
                ),
                group: 6,
                kind: RowKind::Action(PHYSICAL_SIMULATE),
            },
            Row {
                title: l("物理熄屏范围", "Physical power scope"),
                desc: l(
                    "DDC/CI 逐屏路径使用独立选屏；Windows 路径仍作用于全部屏幕",
                    "Independent display list for DDC/CI; Windows path affects all",
                ),
                group: 17,
                kind: RowKind::Action(PHYSICAL_SCREENS),
            },
            Row {
                title: l("外接屏电源方式", "External power mode"),
                desc: l(
                    "只对 DDC/CI 逐屏生效。关闭电源后可能需要按显示器电源键",
                    "DDC/CI only; Power off may require monitor power button",
                ),
                group: 17,
                kind: RowKind::Choice(vec![
                    (PHYSICAL_DDC_POWER_OFF, l("关闭电源", "Power off"), 122),
                    (PHYSICAL_DDC_DPMS_OFF, l("待机熄屏", "DPMS standby"), 136),
                ]),
            },
            Row {
                title: l("调光范围", "Hotkey display scope"),
                desc: l(
                    "单独选择这些快捷键控制的屏幕",
                    "Choose displays targeted by brightness shortcuts",
                ),
                group: 8,
                kind: RowKind::Action(BRIGHTNESS_KEY_SCOPE),
            },
            Row {
                title: l("设为固定亮度", "Set fixed brightness"),
                desc: l(
                    "录入键盘快捷键；退格清除，Esc 取消",
                    "Record shortcut; Backspace clears, Esc cancels",
                ),
                group: 8,
                kind: RowKind::Hotkey(BRIGHTNESS_KEYS[0]),
            },
            Row {
                title: l("固定亮度", "Fixed level"),
                desc: l("设为 0–100%", "Set between 0–100%"),
                group: 8,
                kind: RowKind::Time(BRIGHTNESS_SET_PERCENT),
            },
            Row {
                title: l("提高亮度", "Increase brightness"),
                desc: l("每次提高指定步长", "Step brightness up"),
                group: 8,
                kind: RowKind::Hotkey(BRIGHTNESS_KEYS[1]),
            },
            Row {
                title: l("降低亮度", "Decrease brightness"),
                desc: l("每次降低指定步长", "Step brightness down"),
                group: 8,
                kind: RowKind::Hotkey(BRIGHTNESS_KEYS[2]),
            },
            Row {
                title: l("调光步长", "Step size"),
                desc: l(
                    "每次提高或降低 1–100 个百分比点",
                    "Delta per press (1–100 percentage points)",
                ),
                group: 8,
                kind: RowKind::Time(BRIGHTNESS_STEP_PERCENT),
            },
            Row {
                title: l("循环亮度档位", "Cycle brightness"),
                desc: l("按设定顺序切换亮度", "Cycle through configured levels"),
                group: 8,
                kind: RowKind::Hotkey(BRIGHTNESS_KEYS[3]),
            },
            Row {
                title: l("档位顺序", "Cycle levels"),
                desc: l(
                    "以逗号分隔百分比，按输入顺序循环",
                    "Comma-separated percentages in cycle order",
                ),
                group: 8,
                kind: RowKind::Time(BRIGHTNESS_CYCLE_PERCENTAGES),
            },
            Row {
                title: l("按触发顺序循环", "Cycle by trigger order"),
                desc: l(
                    "兼容 Twinkle Tray，首次触发从第二档开始",
                    "Twinkle Tray mode: first trigger starts at second level",
                ),
                group: 8,
                kind: RowKind::Toggle(BRIGHTNESS_CYCLE_MODE),
            },
            Row {
                title: l("组合调光热键", "Multi-action hotkeys"),
                desc: l(
                    "查看已导入的同键多动作序列",
                    "Inspect imported multi-action brightness sequences",
                ),
                group: 8,
                kind: RowKind::Action(BRIGHTNESS_SEQUENCES),
            },
            Row {
                title: l("预设与高级属性热键", "Preset & VCP hotkeys"),
                desc: l(
                    "按键应用亮度预设，或调整外接屏的对比度与音量",
                    "Bind shortcuts for presets, contrast, volume and SDR white",
                ),
                group: 8,
                kind: RowKind::Action(VCP_HOTKEYS),
            },
            Row {
                title: l("开机静默启动", "Start silently with Windows"),
                desc: l(
                    "登录后驻留托盘；双击打开设置",
                    "Start minimized to tray on sign-in",
                ),
                group: 7,
                kind: RowKind::Toggle(AUTOSTART),
            },
            Row {
                title: l("关闭窗口时", "On window close"),
                desc: l(
                    "隐藏到托盘或恢复屏幕后退出",
                    "Hide to tray or restore displays and exit",
                ),
                group: 7,
                kind: RowKind::Choice(vec![
                    (CLOSE_HIDE, l("隐藏到托盘", "Hide to tray"), 158),
                    (CLOSE_EXIT, l("退出程序", "Exit app"), 126),
                ]),
            },
            Row {
                title: l("隐藏后释放面板资源", "Release panel memory when hidden"),
                desc: l(
                    "设置窗隐藏闲置 3 分钟后自动释放界面资源，再次打开按需重建",
                    "Unload hidden settings UI after 3 min idle and rebuild on demand",
                ),
                group: 7,
                kind: RowKind::Toggle(PANEL_IDLE_RELEASE),
            },
            Row {
                title: l("启用 UDP 远程服务", "Enable UDP remote server"),
                desc: l(
                    "兼容 Twinkle Tray --UDP 协议，支持局域网脚本远程调光",
                    "Twinkle Tray --UDP JSON protocol for LAN remote control",
                ),
                group: 16,
                kind: RowKind::Toggle(UDP_ENABLED),
            },
            Row {
                title: l("UDP 监听端口", "UDP listen port"),
                desc: l(
                    "默认 14715（范围 1024–65535）",
                    "Default 14715 (1024–65535)",
                ),
                group: 16,
                kind: RowKind::Time(UDP_PORT),
            },
            Row {
                title: l("允许局域网访问", "Allow LAN access"),
                desc: l(
                    "开启后监听 0.0.0.0（必须先设置访问密钥）；关闭仅限本机 127.0.0.1",
                    "Bind 0.0.0.0 (requires key); off restricts to 127.0.0.1",
                ),
                group: 16,
                kind: RowKind::Toggle(UDP_ALLOW_LAN),
            },
            Row {
                title: l("UDP 访问密钥", "UDP shared key"),
                desc: l(
                    "客户端 JSON 请求须携带相同 key 字段",
                    "Clients must send matching key in every UDP JSON payload",
                ),
                group: 16,
                kind: RowKind::Time(UDP_KEY),
            },
            Row {
                title: l("导入 Twinkle Tray", "Import from Twinkle Tray"),
                desc: l(
                    "预览配置并逐屏确认映射",
                    "Preview settings and confirm per-display mapping",
                ),
                group: 11,
                kind: RowKind::Action(TWINKLE_IMPORT),
            },
            Row {
                title: l("逐屏能力诊断", "Display diagnostics"),
                desc: l(
                    "只读查看每台显示器的亮度通道、HDR、VCP 与恢复记录",
                    "Read-only view of brightness, HDR, VCP and recovery journals",
                ),
                group: 12,
                kind: RowKind::Action(DISPLAY_DIAGNOSTICS),
            },
            Row {
                title: l("启动时检查更新", "Check updates on launch"),
                desc: l(
                    "向 GitHub Releases 查询版本信息",
                    "Check GitHub Releases for newer versions on launch",
                ),
                group: 12,
                kind: RowKind::Toggle(AUTO_CHECK_UPDATES),
            },
            Row {
                title: l("静默自动更新", "Silent auto-update"),
                desc: l(
                    "发现官方新版并校验 SHA-256 后自动静默替换重启；默认关闭",
                    "Auto-download, verify SHA-256 and silently restart on official releases",
                ),
                group: 12,
                kind: RowKind::Toggle(AUTO_INSTALL_UPDATES),
            },
            Row {
                title: l("更新通道", "Update channel"),
                desc: l(
                    "选择正式稳定版或包含预览版",
                    "Choose stable releases or include preview builds",
                ),
                group: 12,
                kind: RowKind::Choice(vec![
                    (UPDATE_CHANNEL_STABLE, l("正式版", "Stable"), 104),
                    (UPDATE_CHANNEL_PREVIEW, l("预览版", "Preview"), 108),
                ]),
            },
            Row {
                title: l("检查更新", "Check for updates"),
                desc: l(
                    "手动检查新版本并打开官方发布页",
                    "Check now and open the official release page if newer",
                ),
                group: 12,
                kind: RowKind::Action(CHECK_UPDATES),
            },
        ]
    }
    fn row_visible(&self, row: &Row) -> bool {
        let d = self.disclosure.get();
        match &row.kind {
            RowKind::Time(GAMMA_DIM_PERCENT) => d.gamma_enabled,
            RowKind::Delay => d.delay_mode,
            RowKind::Hotkey(DESKTOP_HOTKEY) | RowKind::Toggle(DESKTOP_DOUBLE) => d.desktop_enabled,
            RowKind::Time(DARK_TIME | LIGHT_TIME) => d.schedule_enabled,
            RowKind::Choice(items)
                if items
                    .first()
                    .is_some_and(|(id, _, _)| *id == ALS_SOURCE_WINDOWS) =>
            {
                d.als_enabled
            }
            RowKind::Time(ALS_POLL_SECS) => d.als_enabled,
            RowKind::Time(ALS_YOCTO_URL) => d.als_enabled && d.als_yocto,
            RowKind::Time(IDLE_SECONDS) | RowKind::Toggle(IDLE_FULLSCREEN | IDLE_MEDIA) => {
                d.idle_enabled
            }
            RowKind::Time(TRAY_WHEEL_STEP) | RowKind::Toggle(TRAY_WHEEL_REVERSE) => {
                d.tray_wheel_enabled
            }
            RowKind::Time(UDP_PORT | UDP_KEY) | RowKind::Toggle(UDP_ALLOW_LAN) => d.udp_enabled,
            _ => true,
        }
    }
    fn page_rows(&self) -> Vec<Row> {
        let locale = self.locale.get();
        let rows = Self::rows(locale);
        let page = self.page.get();
        let page_specific: Vec<Row> = match page {
            Page::Overview => rows
                .into_iter()
                .filter_map(|mut row| {
                    match row.kind {
                        RowKind::Hotkey(HOTKEY) => row.group = 0,
                        RowKind::Action(SCREENS) => {
                            row.group = 0;
                            row.title = tr(locale, "模拟熄屏范围", "Simulated dim scope");
                            row.desc = tr(
                                locale,
                                "选择模拟熄屏控制的显示器",
                                "Choose displays controlled by simulated dimming",
                            );
                        }
                        RowKind::Action(PRESETS | REFRESH_DISPLAYS)
                        | RowKind::Toggle(BRIGHTNESS_LINK) => row.group = 3,
                        _ => return None,
                    }
                    Some(row)
                })
                .collect(),
            Page::Displays => rows
                .into_iter()
                .filter(|row| {
                    matches!(row.group, 3 | 13 | 14)
                        && !matches!(row.kind, RowKind::Toggle(BRIGHTNESS_LINK))
                })
                .collect(),
            Page::ScreenOff => rows
                .into_iter()
                .filter(|row| matches!(row.group, 15 | 4 | 17))
                .collect(),
            Page::Triggers => rows
                .into_iter()
                .filter(|row| {
                    row.group <= 1
                        || row.group == 8
                        || (row.group == 6
                            && !matches!(row.kind, RowKind::Action(PHYSICAL_SIMULATE)))
                })
                .collect(),
            Page::Automation => rows
                .into_iter()
                .filter(|row| matches!(row.group, 5 | 18 | 9 | 10))
                .collect(),
            Page::Appearance => rows
                .into_iter()
                .filter(|row| matches!(row.group, 2 | 19 | 20))
                .collect(),
            Page::Settings => rows
                .into_iter()
                .filter(|row| matches!(row.group, 7 | 16 | 11 | 12))
                .collect(),
        };
        let settings: Vec<Row> = page_specific
            .into_iter()
            .filter(|row| self.row_visible(row))
            .collect();
        if !page.has_brightness_controls() {
            return settings;
        }
        let mut rows = Vec::new();
        if !self.display_status.borrow().is_empty() {
            rows.push(Row {
                title: "",
                desc: "",
                group: 3,
                kind: RowKind::DisplayStatus,
            });
        }
        rows.extend((0..self.display_readings.borrow().len()).map(|index| Row {
            title: "",
            desc: "",
            group: 3,
            kind: RowKind::Display(index),
        }));
        rows.extend(settings);
        rows
    }
    unsafe fn apply_locale(&self, locale: Locale) {
        let changed = self.locale.replace(locale) != locale;
        if !changed {
            return;
        }
        let title = if self.test_mode {
            tr(
                locale,
                "ShyDisplay · 设置（交互测试）",
                "ShyDisplay · Settings (UI Test)",
            )
        } else {
            tr(locale, "ShyDisplay · 设置", "ShyDisplay · Settings")
        };
        set_text(self.root.get(), title);
        for (id, zh, en) in [
            (ABOUT, "关于", "About"),
            (MINIMIZE, "最小化", "Minimize"),
            (MAXIMIZE, "最大化", "Maximize"),
            (CLOSE, "关闭", "Close"),
            (PHYSICAL_POWER, "物理熄屏", "Power off"),
            (RETRY, "重试保存", "Retry save"),
            (MEASURE, "检测", "Measure"),
            (NAV_OVERVIEW, "概览", "Overview"),
            (NAV_DISPLAYS, "显示器", "Displays"),
            (NAV_SCREEN_OFF, "一键熄屏", "Screen Off"),
            (NAV_TRIGGERS, "快捷键与触发", "Triggers"),
            (NAV_AUTOMATION, "自动化", "Automation"),
            (NAV_APPEARANCE, "外观与托盘", "Appearance"),
            (NAV_SETTINGS, "系统设置", "Settings"),
        ] {
            set_text(self.control(id), tr(locale, zh, en));
        }
        set_text(
            self.control(TOGGLE),
            if self.dark_state.get() {
                tr(locale, "恢复模拟熄屏", "Restore screen")
            } else {
                tr(locale, "模拟熄屏", "Dim screens")
            },
        );
        self.sync_header_theme_button();
        for row in Self::rows(locale) {
            match row.kind {
                RowKind::Toggle(id) => set_text(self.control(id), row.title),
                RowKind::TogglePair(items) => {
                    for (id, label, _) in items {
                        set_text(self.control(id), label);
                    }
                }
                RowKind::Choice(items) => {
                    for (id, label, _) in items {
                        set_text(self.control(id), label);
                    }
                }
                _ => {}
            }
        }
        if changed && self.ready.get() {
            self.layout();
            let _ = RedrawWindow(
                self.root.get(),
                None,
                None,
                RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN,
            );
        }
    }
    unsafe fn populate(&self) -> Result<(), String> {
        let locale = self.locale.get();
        self.fonts();
        for (id, text) in [
            (ABOUT, tr(locale, "关于", "About")),
            (MINIMIZE, tr(locale, "最小化", "Minimize")),
            (MAXIMIZE, tr(locale, "最大化", "Maximize")),
            (CLOSE, tr(locale, "关闭", "Close")),
            (TOGGLE, tr(locale, "模拟熄屏", "Dim screens")),
            (PHYSICAL_POWER, tr(locale, "物理熄屏", "Power off")),
            (HEADER_THEME_TOGGLE, self.header_theme_label()),
            (RETRY, tr(locale, "重试保存", "Retry save")),
        ] {
            self.make(
                self.root.get(),
                id,
                w!("BUTTON"),
                text,
                BS_PUSHBUTTON as u32,
            )?;
        }
        let status = self.make(
            self.root.get(),
            STATUS,
            w!("STATIC"),
            tr(locale, "正在启动…", "Starting…"),
            0,
        )?;
        self.status.set(status);
        let _ = ShowWindow(self.control(RETRY), SW_HIDE);
        for row in Self::rows(locale) {
            match row.kind {
                RowKind::Hotkey(id) | RowKind::Action(id) => {
                    self.make(self.body.get(), id, w!("BUTTON"), "", BS_PUSHBUTTON as u32)?;
                }
                RowKind::TogglePair(items) => {
                    for (id, title, _) in items {
                        self.make(
                            self.body.get(),
                            id,
                            w!("BUTTON"),
                            title,
                            BS_AUTOCHECKBOX as u32,
                        )?;
                    }
                }
                RowKind::DisplayStatus | RowKind::Display(_) => {
                    unreachable!("built from discovery")
                }
                RowKind::Toggle(id) => {
                    let h = self.make(
                        self.body.get(),
                        id,
                        w!("BUTTON"),
                        row.title,
                        BS_AUTOCHECKBOX as u32,
                    )?;
                    let _ = h;
                }
                RowKind::Choice(items) => {
                    for (n, (id, label, _)) in items.into_iter().enumerate() {
                        // A system mode is confirmed by the background write.
                        let style = if matches!(id, SYSTEM_THEME_LIGHT | SYSTEM_THEME_DARK) {
                            BS_RADIOBUTTON
                        } else {
                            BS_AUTORADIOBUTTON
                        };
                        self.make(
                            self.body.get(),
                            id,
                            w!("BUTTON"),
                            label,
                            style as u32 | if n == 0 { WS_GROUP.0 } else { 0 },
                        )?;
                    }
                }
                RowKind::Time(id) => {
                    self.make(
                        self.body.get(),
                        id,
                        w!("EDIT"),
                        "",
                        ES_CENTER as u32 | ES_AUTOHSCROLL as u32,
                    )?;
                }
                RowKind::Delay => {
                    self.make(
                        self.body.get(),
                        MEASURE,
                        w!("BUTTON"),
                        tr(locale, "检测", "Measure"),
                        BS_PUSHBUTTON as u32,
                    )?;
                    self.make(
                        self.body.get(),
                        SLIDER,
                        TRACKBAR_CLASSW,
                        "",
                        TBS_HORZ | TBS_NOTICKS | TBS_FIXEDLENGTH,
                    )?;
                    SendMessageW(
                        self.control(SLIDER),
                        TBM_SETRANGE,
                        WPARAM(1),
                        LPARAM(500 << 16),
                    );
                    self.make(
                        self.body.get(),
                        DELAY,
                        w!("EDIT"),
                        "",
                        ES_CENTER as u32 | ES_NUMBER as u32,
                    )?;
                }
            }
        }
        for (id, title) in [
            (NAV_OVERVIEW, tr(locale, "概览", "Overview")),
            (NAV_DISPLAYS, tr(locale, "显示器", "Displays")),
            (NAV_SCREEN_OFF, tr(locale, "一键熄屏", "Screen Off")),
            (NAV_TRIGGERS, tr(locale, "快捷键与触发", "Triggers")),
            (NAV_AUTOMATION, tr(locale, "自动化", "Automation")),
            (NAV_APPEARANCE, tr(locale, "外观与托盘", "Appearance")),
            (NAV_SETTINGS, tr(locale, "系统设置", "Settings")),
        ] {
            self.make(
                self.root.get(),
                id,
                w!("BUTTON"),
                title,
                BS_PUSHBUTTON as u32,
            )?;
        }
        self.ready.set(true);
        Ok(())
    }
    unsafe fn layout(&self) {
        if !self.ready.get() {
            return;
        }
        let mut cr = RECT::default();
        let _ = GetClientRect(self.root.get(), &mut cr);
        let s = |v| self.scale(v);
        let root_width = cr.right;
        let fluent = self.is_fluent();
        let nav_w = self.nav_pane_width(root_width);
        let content_width = (root_width - nav_w).max(1);
        let body_top = self.body_top();
        let footer = self.footer.get();
        let previous =
            self.layout_bounds
                .replace((root_width, cr.bottom, s(footer), self.dpi.get()));
        let previous_scroll = self.scroll.get();
        let body_height = (cr.bottom - body_top - s(footer)).max(1);
        let body_x = if fluent { nav_w + 1 } else { nav_w };
        let body_w = (content_width - i32::from(fluent)).max(1);
        let mut roots = vec![(self.body.get(), body_x, body_top, body_w, body_height)];
        if fluent {
            let nav_x = s(8);
            let nav_item_w = (nav_w - s(16)).max(s(36));
            let nav_item_h = s(38);
            for (index, id) in [
                NAV_OVERVIEW,
                NAV_DISPLAYS,
                NAV_SCREEN_OFF,
                NAV_TRIGGERS,
                NAV_AUTOMATION,
                NAV_APPEARANCE,
            ]
            .into_iter()
            .enumerate()
            {
                roots.push((
                    self.control(id),
                    nav_x,
                    s(FLUENT_TITLEBAR_H + 8) + index as i32 * s(42),
                    nav_item_w,
                    nav_item_h,
                ));
            }
            let min_settings_y = s(FLUENT_TITLEBAR_H + 8) + 6 * s(42) + s(16);
            let settings_y = (cr.bottom - s(48)).max(min_settings_y);
            roots.push((
                self.control(NAV_SETTINGS),
                nav_x,
                settings_y,
                nav_item_w,
                nav_item_h,
            ));
        } else {
            let nav_width = ((root_width - s(56)) / 7).max(s(72));
            for (index, id) in [
                NAV_OVERVIEW,
                NAV_DISPLAYS,
                NAV_SCREEN_OFF,
                NAV_TRIGGERS,
                NAV_AUTOMATION,
                NAV_APPEARANCE,
                NAV_SETTINGS,
            ]
            .into_iter()
            .enumerate()
            {
                roots.push((
                    self.control(id),
                    s(28) + index as i32 * nav_width,
                    s(120),
                    nav_width - s(8),
                    s(34),
                ));
            }
        }
        let caption_h = if fluent { s(38) } else { s(40) };
        for (id, x, width) in [
            (ABOUT, root_width - s(194), 56),
            (MINIMIZE, root_width - s(138), 46),
            (MAXIMIZE, root_width - s(92), 46),
            (CLOSE, root_width - s(46), 46),
        ] {
            roots.push((self.control(id), x, 0, s(width), caption_h));
        }
        if fluent {
            let gap = s(8);
            let btn_h = s(34);
            let btn_y = s(58);
            let compact_hdr = content_width < s(580);
            let toggle_w = s(if compact_hdr { 114 } else { 134 });
            let phys_w = s(if compact_hdr { 100 } else { 112 });
            let theme_w = s(if compact_hdr { 98 } else { 110 });
            let right_edge = root_width - s(28);
            let toggle_x = right_edge - toggle_w;
            let phys_x = toggle_x - gap - phys_w;
            let theme_x = phys_x - gap - theme_w;
            roots.push((self.control(TOGGLE), toggle_x, btn_y, toggle_w, btn_h));
            roots.push((self.control(PHYSICAL_POWER), phys_x, btn_y, phys_w, btn_h));
            roots.push((
                self.control(HEADER_THEME_TOGGLE),
                theme_x,
                btn_y,
                theme_w,
                btn_h,
            ));
        } else {
            roots.push((
                self.control(TOGGLE),
                root_width - s(160),
                s(58),
                s(132),
                s(36),
            ));
            roots.push((
                self.control(PHYSICAL_POWER),
                root_width - s(282),
                s(58),
                s(114),
                s(36),
            ));
            roots.push((
                self.control(HEADER_THEME_TOGGLE),
                root_width - s(404),
                s(58),
                s(114),
                s(36),
            ));
        }
        roots.push((
            self.status.get(),
            nav_w + s(28),
            cr.bottom - s(footer) + s(10),
            (content_width - s(176)).max(s(80)),
            s(footer - 14),
        ));
        roots.push((
            self.control(RETRY),
            root_width - s(132),
            cr.bottom - s(footer) + s((footer - 30) / 2),
            s(104),
            s(30),
        ));
        let width = content_width * 96 / self.dpi.get().max(96) as i32;
        // Measuring must not acquire/release a window DC: with composition that
        // would publish the old frame before any child has reached its new spot.
        let dc = CreateCompatibleDC(None);
        let old_font = SelectObject(dc, self.fonts.borrow()[0]);
        let key_widths: Vec<_> = [HOTKEY, DESKTOP_HOTKEY, PHYSICAL_HOTKEY]
            .into_iter()
            .chain(BRIGHTNESS_KEYS)
            .map(|id| {
                let key_text: Vec<u16> = text(self.control(id)).encode_utf16().collect();
                let mut key_size = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &key_text, &mut key_size);
                (id, key_size.cx.saturating_add(s(32)))
            })
            .collect();
        SelectObject(dc, old_font);
        let _ = DeleteDC(dc);
        // Keep every hotkey editor on one right-aligned column matching the
        // unified input/action width so every page shares one clean right rail.
        let hotkey_width = key_widths
            .iter()
            .map(|(_, width)| *width)
            .max()
            .unwrap_or_default()
            .max(s(INLINE_FIELD_WIDTH));
        let brightness_field_width = key_widths
            .iter()
            .filter(|(id, _)| BRIGHTNESS_KEYS.contains(id))
            .map(|(_, width)| *width)
            .max()
            .unwrap_or_default()
            .max(s(INLINE_FIELD_WIDTH))
            .min(content_width - s(88));
        let mut y = 4;
        let mut placements = Vec::new();
        let mut groups = Vec::new();
        let page_rows = self.page_rows();
        let locale = self.locale.get();
        let l = |zh: &'static str, en: &'static str| tr(locale, zh, en);
        let group_titles: Vec<(usize, &str)> = match self.page.get() {
            Page::Overview => vec![
                (3, l("显示器亮度", "Display brightness")),
                (0, l("快捷熄屏", "Quick screen-off")),
            ],
            Page::Displays => vec![
                (3, l("显示器管理", "Display management")),
                (
                    13,
                    l(
                        "画质与外设控制（HDR / VCP）",
                        "Picture & peripherals (HDR / VCP)",
                    ),
                ),
                (14, l("软件压暗（实验）", "Software dimming (beta)")),
            ],
            Page::ScreenOff => vec![
                (15, l("模拟熄屏策略", "Simulated screen-off")),
                (4, l("熄屏与亮屏时序", "Dim & wake timing")),
                (17, l("物理熄屏电源", "Physical monitor power")),
            ],
            Page::Triggers => vec![
                (0, l("模拟熄屏 · 全局热键", "Simulated dim · Global")),
                (1, l("模拟熄屏 · 桌面触发", "Simulated dim · Desktop")),
                (6, l("物理熄屏热键", "Physical power hotkey")),
                (8, l("亮度与属性快捷键", "Brightness & property shortcuts")),
            ],
            Page::Automation => vec![
                (5, l("日程与亮度规则", "Schedules & rules")),
                (
                    18,
                    l(
                        "环境光自动调光（实验）",
                        "Ambient light auto-brightness (beta)",
                    ),
                ),
                (9, l("空闲压暗", "Idle dimming")),
                (10, l("亮度恢复", "Brightness restore")),
            ],
            Page::Appearance => vec![
                (2, l("界面与主题", "Interface & theme")),
                (19, l("托盘图标、浮层与提示", "Tray icon, flyout & OSD")),
                (20, l("托盘滚轮调光", "Tray scroll dimming")),
            ],
            Page::Settings => vec![
                (7, l("启动与后台", "Startup & background")),
                (16, l("局域网 UDP 远程服务", "LAN UDP remote control")),
                (11, l("迁移", "Migration")),
                (12, l("诊断与更新", "Diagnostics & updates")),
            ],
        };
        let base_row_h = if fluent { 60 } else { 48 };
        let display_row_h = if fluent { 64 } else { 55 };
        let section_header_h = if fluent { 32 } else { 28 };
        let section_gap_h = if fluent { 16 } else { 12 };
        for (index, title) in group_titles {
            let header = y;
            y += section_header_h;
            let top = y;
            for row in page_rows.iter().filter(|row| row.group == index) {
                let stacked = match &row.kind {
                    RowKind::Choice(items) => {
                        let reserve = if fluent { 252 } else { 316 };
                        items.iter().map(|i| i.2).sum::<i32>() > width - reserve
                    }
                    RowKind::Delay => width < 660,
                    RowKind::Hotkey(_) if row.group == 8 => brightness_field_width > s(width - 340),
                    RowKind::Hotkey(_) => hotkey_width > s(width - 340),
                    RowKind::Action(_) | RowKind::Time(_) if row.group == 8 => {
                        brightness_field_width > s(width - 340)
                    }
                    _ => false,
                };
                let height = if stacked {
                    if let RowKind::Choice(items) = &row.kind {
                        let available = (width - 88).max(1);
                        let (mut lines, mut used) = (1, 0);
                        for (_, _, width) in items {
                            if used > 0 && used + width > available {
                                lines += 1;
                                used = 0;
                            }
                            used += width;
                        }
                        (if fluent { 58 } else { 52 }) + lines * 38
                    } else if fluent {
                        98
                    } else {
                        92
                    }
                } else if matches!(row.kind, RowKind::Display(_)) {
                    display_row_h
                } else if matches!(row.kind, RowKind::DisplayStatus) && fluent {
                    46
                } else {
                    base_row_h
                };
                placements.push(Placement {
                    row: row.clone(),
                    y,
                    height,
                    text_width: content_width - s(88),
                });
                y += height;
            }
            groups.push((index, title, header, top, y));
            y += section_gap_h;
        }
        self.total.set(s(y));
        let maximum = (self.total.get() - body_height).max(0);
        self.scroll.set(self.scroll.get().clamp(0, maximum));
        let scroll = self.scroll.get();
        let body_rect = rect(0, 0, body_w, body_height);
        let mut children = Vec::new();
        let mut visible = Vec::new();
        let mut slider_centers: Vec<(HWND, i32, i32, i32, i32)> = Vec::new();
        for placement in &mut placements {
            let row_y = s(placement.y) - scroll;
            let h = s(placement.height);
            let right = body_rect.right - s(44);
            let cy = row_y + h / 2;
            let stacked_center_y = if fluent { row_y + s(74) } else { row_y + s(68) };
            let mut mv = |id, x: i32, y: i32, w, h| {
                let control = self.control(id);
                children.push((control, x, y, w, h));
                visible.push(control);
                if y < row_y + s(46) {
                    placement.text_width = placement.text_width.min((x - s(52)).max(0));
                }
            };
            match &placement.row.kind {
                RowKind::Toggle(id) => mv(*id, right - s(64), cy - s(16), s(64), s(32)),
                RowKind::TogglePair(items) => {
                    let start = s(44);
                    let half = (right - start) / 2;
                    for (index, (id, _, _)) in items.iter().enumerate() {
                        let edge = if index == 0 {
                            start + half - s(16)
                        } else {
                            right
                        };
                        mv(*id, edge - s(64), cy - s(16), s(64), s(32));
                    }
                }
                RowKind::DisplayStatus => {}
                RowKind::Display(index) => {
                    let (slider, edit) = display_control(*index);
                    let slider_hwnd = self.control(slider);
                    if slider_hwnd != HWND::default() {
                        let left = s(228);
                        let width = (right - left - s(82)).max(s(1));
                        let height = s(36);
                        let mut channel = RECT::default();
                        SendMessageW(
                            slider_hwnd,
                            TBM_GETCHANNELRECT,
                            WPARAM(0),
                            LPARAM((&mut channel as *mut RECT) as isize),
                        );
                        let y = if channel.bottom > channel.top {
                            cy - (channel.top + channel.bottom) / 2
                        } else {
                            cy - height / 2
                        };
                        mv(slider, left, y, width, height);
                        slider_centers.push((slider_hwnd, left, cy, width, height));
                        mv(edit, right - s(64), cy - s(17), s(47), s(34));
                    }
                }
                RowKind::Action(id) | RowKind::Time(id) | RowKind::Hotkey(id)
                    if placement.row.group == 8 =>
                {
                    let center = if placement.height > base_row_h {
                        stacked_center_y
                    } else {
                        cy
                    };
                    let height = s(34);
                    mv(
                        *id,
                        right - brightness_field_width,
                        center - height / 2,
                        brightness_field_width,
                        height,
                    );
                }
                RowKind::Action(id) => mv(
                    *id,
                    right - s(INLINE_FIELD_WIDTH),
                    cy - s(17),
                    s(INLINE_FIELD_WIDTH),
                    s(34),
                ),
                RowKind::Hotkey(id) => {
                    let cy = if placement.height > base_row_h {
                        stacked_center_y
                    } else {
                        cy
                    };
                    let key_width = hotkey_width.min(body_rect.right - s(88));
                    mv(*id, right - key_width, cy - s(17), key_width, s(34));
                }
                RowKind::Time(id) => {
                    let field_w = s(INLINE_FIELD_WIDTH);
                    mv(*id, right - field_w, cy - s(17), field_w, s(34));
                }
                RowKind::Choice(items) => {
                    let group_width = items.iter().map(|i| s(i.2)).sum::<i32>();
                    let left = s(44);
                    let wrap = group_width > right - left;
                    let mut x = if wrap { left } else { right - group_width };
                    let mut center = if placement.height > base_row_h {
                        stacked_center_y
                    } else {
                        cy
                    };
                    for (id, _, w) in items {
                        if wrap && x > left && x + s(*w) > right {
                            x = left;
                            center += s(38);
                        }
                        mv(*id, x, center - s(16), s(*w), s(32));
                        x += s(*w);
                    }
                }
                RowKind::Delay => {
                    let cy = if placement.height > base_row_h {
                        stacked_center_y
                    } else {
                        cy
                    };
                    let x = right - s(382);
                    mv(MEASURE, x, cy - s(17), s(64), s(34));
                    let mut channel = RECT::default();
                    SendMessageW(
                        self.control(SLIDER),
                        TBM_GETCHANNELRECT,
                        WPARAM(0),
                        LPARAM((&mut channel as *mut RECT) as isize),
                    );
                    mv(
                        SLIDER,
                        x + s(76),
                        cy - (channel.top + channel.bottom) / 2,
                        s(118),
                        s(36),
                    );
                    slider_centers.push((self.control(SLIDER), x + s(76), cy, s(118), s(36)));
                    mv(
                        DELAY,
                        right - s(INLINE_FIELD_WIDTH),
                        cy - s(17),
                        s(INLINE_FIELD_WIDTH),
                        s(34),
                    );
                }
            }
        }
        let reflow = *self.groups.borrow() != groups;
        *self.placements.borrow_mut() = placements;
        *self.groups.borrow_mut() = groups;
        // EndDeferWindowPos may synchronously request a parent/child paint.
        // Publish all drawing geometry before allowing that callback.
        let mut moved = move_batch(&roots);
        moved |= move_batch(&children);
        if !slider_centers.is_empty() {
            let thumb_length = s(24);
            let mut adjusted = Vec::with_capacity(slider_centers.len());
            for (slider, x, cy, width, height) in slider_centers {
                if SendMessageW(slider, TBM_GETTHUMBLENGTH, WPARAM(0), LPARAM(0)).0
                    != thumb_length as isize
                {
                    SendMessageW(
                        slider,
                        TBM_SETTHUMBLENGTH,
                        WPARAM(thumb_length as usize),
                        LPARAM(0),
                    );
                }
                // Query after the batch has updated the native channel geometry so
                // every display slider and delay slider aligns its track dead-center.
                let mut channel = RECT::default();
                SendMessageW(
                    slider,
                    TBM_GETCHANNELRECT,
                    WPARAM(0),
                    LPARAM((&mut channel as *mut RECT) as isize),
                );
                let y = cy - (channel.top + channel.bottom) / 2;
                adjusted.push((slider, x, y, width, height));
            }
            moved |= move_batch(&adjusted);
        }
        // Keep all child visibility changes deferred until their final
        // geometry is committed. This prevents page switches, validation
        // updates and input edits from showing intermediate blank frames.
        let all_controls = self.controls.borrow().clone();
        moved |= visibility_batch(self.body.get(), &all_controls, &visible);
        if reflow
            || previous.0 != root_width
            || previous.3 != self.dpi.get()
            || previous_scroll != scroll
        {
            self.invalidate_window(self.body.get());
        }
        if previous.3 != self.dpi.get() {
            let _ = InvalidateRect(self.root.get(), None, false);
        } else if previous.1 != cr.bottom || previous.2 != s(footer) {
            // The footer rule belongs to the parent, outside its child controls.
            let top = (previous.1 - previous.2).min(cr.bottom - s(footer)) - s(2);
            let dirty = rect(0, top, root_width, cr.bottom - top);
            let _ = RedrawWindow(
                self.root.get(),
                Some(&dirty),
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN,
            );
        }
        if moved {
            // Visual geometry was committed before any native call. One root
            // update presents all moved controls (including unfocused EDITs)
            // in that same geometry.
            let _ = RedrawWindow(self.root.get(), None, None, RDW_INVALIDATE | RDW_NOCHILDREN);
            let focus = GetFocus();
            for (id, edit) in all_controls {
                if edit_control(id) && edit == focus && IsWindowVisible(edit).as_bool() {
                    let _ = InvalidateRect(edit, None, true);
                }
            }
        }
    }
    unsafe fn scroll_by(&self, position: i32) {
        let body = self.body.get();
        let mut client = RECT::default();
        let _ = GetClientRect(body, &mut client);
        let next = position.clamp(0, (self.total.get() - client.bottom).max(0));
        let delta = self.scroll.get() - next;
        if delta == 0 {
            return;
        }
        self.scroll.set(next);
        let controls = self.controls.borrow().clone();
        let mut positions = Vec::new();
        for (_, h) in &controls {
            if GetParent(*h).ok() != Some(body) {
                continue;
            }
            let mut area = RECT::default();
            let _ = GetWindowRect(*h, &mut area);
            let mut origin = POINT {
                x: area.left,
                y: area.top,
            };
            let _ = ScreenToClient(body, &mut origin);
            positions.push((*h, origin.x, origin.y + delta));
        }
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE | SWP_NOREDRAW | SWP_NOCOPYBITS;
        let mut batch = BeginDeferWindowPos(positions.len() as i32).ok();
        for &(h, x, y) in &positions {
            if let Some(current) = batch {
                batch = DeferWindowPos(current, h, None, x, y, 0, 0, flags).ok();
            }
        }
        if !batch.is_some_and(|batch| EndDeferWindowPos(batch).is_ok()) {
            for (h, x, y) in positions {
                let _ = SetWindowPos(h, None, x, y, 0, 0, flags);
            }
        }
        let switching = self.switching.replace(true);
        let body_in_root = window_rect_in(body, self.root.get());
        let _ = RedrawWindow(
            self.root.get(),
            Some(&body_in_root),
            None,
            RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
        );
        self.switching.set(switching);
        let focus = GetFocus();
        for (id, edit) in controls {
            if edit_control(id) && edit == focus && IsWindowVisible(edit).as_bool() {
                let area = window_rect_in(edit, self.root.get());
                let mut visible = RECT::default();
                if IntersectRect(&mut visible, &area, &body_in_root).as_bool() {
                    let _ =
                        RedrawWindow(edit, None, None, RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW);
                }
            }
        }
    }
    fn glass_layer_colors(&self) -> ((COLORREF, u8), (COLORREF, u8)) {
        let dark = self.colors.get().dark;
        match (self.material.get(), dark) {
            (PanelMaterial::Acrylic, false) => {
                ((theme::rgb(255, 255, 255), 96), (theme::rgb(0, 0, 0), 20))
            }
            (PanelMaterial::Acrylic, true) => (
                (theme::rgb(38, 38, 38), 64),
                (theme::rgb(255, 255, 255), 16),
            ),
            (PanelMaterial::MicaAlt, false) => {
                ((theme::rgb(255, 255, 255), 114), (theme::rgb(0, 0, 0), 18))
            }
            (PanelMaterial::MicaAlt, true) => {
                ((theme::rgb(46, 46, 46), 70), (theme::rgb(0, 0, 0), 46))
            }
            (_, false) => ((theme::rgb(255, 255, 255), 128), (theme::rgb(0, 0, 0), 18)),
            (_, true) => ((theme::rgb(58, 58, 58), 76), (theme::rgb(0, 0, 0), 46)),
        }
    }
    fn glass_card_colors(&self) -> ((COLORREF, u8), (COLORREF, u8)) {
        let dark = self.colors.get().dark;
        match (self.material.get(), dark) {
            (PanelMaterial::Acrylic, false) => {
                ((theme::rgb(255, 255, 255), 148), (theme::rgb(0, 0, 0), 18))
            }
            (PanelMaterial::Acrylic, true) => (
                (theme::rgb(255, 255, 255), 18),
                (theme::rgb(255, 255, 255), 18),
            ),
            (PanelMaterial::MicaAlt, false) => {
                ((theme::rgb(255, 255, 255), 166), (theme::rgb(0, 0, 0), 16))
            }
            (PanelMaterial::MicaAlt, true) => (
                (theme::rgb(255, 255, 255), 16),
                (theme::rgb(255, 255, 255), 15),
            ),
            (_, false) => ((theme::rgb(255, 255, 255), 178), (theme::rgb(0, 0, 0), 16)),
            (_, true) => (
                (theme::rgb(255, 255, 255), 15),
                (theme::rgb(255, 255, 255), 14),
            ),
        }
    }
    unsafe fn draw_body(&self, dc: HDC, cr: RECT) {
        let glass = self.backdrop_ready.get();
        if !glass {
            FillRect(dc, &cr, self.body_brush());
        }
        let fonts = self.fonts.borrow().clone();
        if fonts.len() < 4 {
            return;
        }
        let s = |v| self.scale(v);
        let scroll = self.scroll.get();
        let left = s(28);
        let right = cr.right - s(28);
        let colors = self.colors.get();
        let fluent = colors.style == InterfaceStyle::Fluent;
        let groups = self.groups.borrow().clone();
        for &(group_id, title, header, top, bottom) in &groups {
            let hdr_y = s(header) - scroll;
            let hdr_h = s(if fluent { 28 } else { 24 });
            if hdr_y + hdr_h >= 0 && hdr_y <= cr.bottom {
                group_icon(
                    dc,
                    group_id,
                    left,
                    hdr_y + (hdr_h - s(16)) / 2,
                    s(16),
                    if fluent {
                        colors.accent
                    } else {
                        colors.secondary
                    },
                );
                self.draw_label_glass(
                    dc,
                    rect(left + s(24), hdr_y, right - left - s(24), hdr_h),
                    title,
                    fonts[3],
                    colors.ink,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );
            }
            if !fluent {
                rounded(
                    dc,
                    rect(left, s(top) - scroll, right - left, s(bottom - top)),
                    s(10),
                    colors.surface,
                    colors.line,
                );
            }
        }
        let placements = self.placements.borrow().clone();
        let base_row_h = if fluent { 60 } else { 48 };
        let (card_fill_glass, card_border_glass) = self.glass_card_colors();
        for p in &placements {
            let top = s(p.y) - scroll;
            let row_h = s(p.height);
            if top + row_h < 0 || top > cr.bottom {
                continue;
            }
            // Vertically center the 2-line title+description block inside Fluent SettingsCards.
            let label_top = if fluent && p.height <= 64 {
                top + (row_h - s(38)) / 2
            } else if fluent {
                top + s(11)
            } else {
                top + s(4)
            };
            if fluent {
                let card_rect = rect(left, top + s(2), right - left, row_h - s(4));
                if glass {
                    let _ = crate::antialias::shape_alpha(
                        dc,
                        card_rect,
                        s(6) as f32,
                        Some(card_fill_glass),
                        Some(card_border_glass),
                    );
                } else if !crate::antialias::shape(
                    dc,
                    card_rect,
                    s(6) as f32,
                    Some(colors.surface),
                    Some(colors.line),
                    false,
                ) {
                    rounded(dc, card_rect, s(12), colors.surface, colors.line);
                }
            }
            if let RowKind::TogglePair(items) = &p.row.kind {
                let start = left + s(16);
                let end = right - s(16);
                let half = (end - start) / 2;
                for (index, (_, title, desc)) in items.iter().enumerate() {
                    let x = start + half * index as i32;
                    let width = half - s(if index == 0 { 96 } else { 80 });
                    self.draw_label_glass(
                        dc,
                        rect(x, label_top, width, s(20)),
                        title,
                        fonts[0],
                        colors.ink,
                        DT_LEFT | DT_SINGLELINE,
                    );
                    self.draw_label_glass(
                        dc,
                        rect(x, label_top + s(20), width, s(18)),
                        desc,
                        fonts[1],
                        colors.secondary,
                        DT_LEFT | DT_SINGLELINE,
                    );
                }
            } else if let RowKind::Display(index) = p.row.kind {
                let readings = self.display_readings.borrow();
                let reading = &readings[index];
                let editable = reading.percent.is_some()
                    && self.control(display_control(index).0) != HWND::default();
                let title_width = if editable {
                    s(172)
                } else {
                    right - left - s(106)
                };
                for (value, offset, style, color) in [
                    (&reading.name, 0, fonts[0], colors.ink),
                    (&reading.detail, 20, fonts[1], colors.secondary),
                ] {
                    self.draw_label_glass(
                        dc,
                        rect(left + s(16), label_top + s(offset), title_width, s(20)),
                        value,
                        style,
                        color,
                        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );
                }
                let readout = if editable {
                    "%".into()
                } else {
                    reading
                        .percent
                        .map_or_else(|| "—".into(), |value| format!("{value}%"))
                };
                self.draw_label_glass(
                    dc,
                    rect(right - s(92), top, s(76), row_h),
                    &readout,
                    fonts[0],
                    colors.secondary,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                );
            } else if matches!(p.row.kind, RowKind::DisplayStatus) {
                self.draw_label_glass(
                    dc,
                    rect(left + s(16), top, right - left - s(32), row_h),
                    &self.display_status.borrow(),
                    fonts[1],
                    colors.secondary,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            } else {
                self.draw_label_glass(
                    dc,
                    rect(left + s(16), label_top, p.text_width, s(20)),
                    p.row.title,
                    fonts[0],
                    colors.ink,
                    DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
                self.draw_label_glass(
                    dc,
                    rect(left + s(16), label_top + s(20), p.text_width, s(18)),
                    p.row.desc,
                    fonts[1],
                    colors.secondary,
                    DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
            if !fluent {
                let pen = CreatePen(PS_SOLID, 1, colors.line);
                let old = SelectObject(dc, pen);
                let _ = MoveToEx(dc, left + s(16), top, None);
                let _ = LineTo(dc, right - s(16), top);
                SelectObject(dc, old);
                let _ = DeleteObject(pen);
            }
            let _ = base_row_h;
        }
        // Subtle WinUI 3 thin scrollbar pill indicator on the right edge when scrollable.
        let total = self.total.get();
        if fluent && total > cr.bottom && cr.bottom > s(48) {
            let track_pad = s(6);
            let track_h = (cr.bottom - track_pad * 2).max(1);
            let thumb_h = ((cr.bottom as i64 * track_h as i64) / total as i64)
                .clamp(s(28) as i64, track_h as i64) as i32;
            let max_scroll = (total - cr.bottom).max(1);
            let thumb_y = track_pad
                + (((track_h - thumb_h) as i64 * scroll as i64) / max_scroll as i64) as i32;
            let thumb_w = s(4).max(3);
            let thumb_rect = rect(cr.right - s(10), thumb_y, thumb_w, thumb_h);
            let _ = crate::antialias::shape(
                dc,
                thumb_rect,
                thumb_w as f32 * 0.5,
                Some(colors.track),
                None,
                false,
            );
        }
    }
    unsafe fn paint_root(&self, hwnd: HWND) {
        let paint = Paint::begin(self);
        let dc = paint.dc;
        let glass = self.backdrop_ready.get();
        let mut cr = RECT::default();
        let _ = GetClientRect(hwnd, &mut cr);
        if !glass {
            FillRect(dc, &cr, self.background.get());
        }
        let colors = self.colors.get();
        let fluent = colors.style == InterfaceStyle::Fluent;
        let fonts = self.fonts.borrow().clone();
        let s = |v| self.scale(v);
        let nav_w = self.nav_pane_width(cr.right);
        let content_sheet = rect(
            nav_w,
            s(FLUENT_TITLEBAR_H),
            (cr.right - nav_w).max(1),
            (cr.bottom - s(FLUENT_TITLEBAR_H)).max(1),
        );
        let sheet_radius = s(8);
        if fluent {
            // WinUI 3 elevated content sheet (LayerFillColorDefault) with rounded
            // top-left corner; uses translucent alpha over live Mica/Acrylic/MicaAlt.
            if glass {
                let (sheet_fill, sheet_border) = self.glass_layer_colors();
                let _ = crate::antialias::rounded_top_left_layer_alpha(
                    dc,
                    content_sheet,
                    sheet_radius as f32,
                    sheet_fill,
                    sheet_border,
                );
            } else if !crate::antialias::rounded_top_left_layer(
                dc,
                content_sheet,
                sheet_radius as f32,
                colors.layer,
                colors.layer_border,
            ) {
                FillRect(dc, &content_sheet, self.layer_brush.get());
            }
            // Subtle horizontal divider above the bottom-pinned Settings item in NavigationView.
            let settings_btn = self.control(NAV_SETTINGS);
            if !settings_btn.0.is_null() {
                let srect = window_rect_in(settings_btn, hwnd);
                let div_y = srect.top - s(8);
                if div_y > s(FLUENT_TITLEBAR_H + 16) {
                    if glass {
                        let _ = crate::antialias::line_alpha(
                            dc,
                            (s(14) as f32, div_y as f32),
                            ((nav_w - s(14)).max(s(16)) as f32, div_y as f32),
                            if colors.dark {
                                theme::rgb(255, 255, 255)
                            } else {
                                theme::rgb(0, 0, 0)
                            },
                            if colors.dark { 22 } else { 18 },
                            1.0,
                        );
                    } else {
                        let pen = CreatePen(PS_SOLID, 1, colors.line);
                        let old = SelectObject(dc, pen);
                        let _ = MoveToEx(dc, s(14), div_y, None);
                        let _ = LineTo(dc, (nav_w - s(14)).max(s(16)), div_y);
                        SelectObject(dc, old);
                        let _ = DeleteObject(pen);
                    }
                }
            }
        }
        if fonts.len() >= 5 {
            if fluent {
                // Crisp vector brand monitor icon (zero DPI resampling blur).
                let _ = crate::antialias::fluent_icon(
                    dc,
                    crate::antialias::FluentIcon::BrandMonitor,
                    s(23) as f32,
                    s(FLUENT_TITLEBAR_H / 2) as f32,
                    s(18) as f32,
                    colors.ink,
                    Some(colors.accent),
                );
                self.draw_label_glass(
                    dc,
                    rect(s(40), 0, s(260), s(FLUENT_TITLEBAR_H)),
                    "ShyDisplay",
                    fonts[4],
                    colors.ink,
                    DT_SINGLELINE | DT_VCENTER,
                );
            } else {
                let _ = DrawIconEx(
                    dc,
                    s(16),
                    s(12),
                    icon(s(16)),
                    s(16),
                    s(16),
                    0,
                    None,
                    DI_NORMAL,
                );
                label(
                    dc,
                    rect(s(42), 0, s(300), s(40)),
                    "ShyDisplay",
                    fonts[4],
                    colors.ink,
                    DT_SINGLELINE | DT_VCENTER,
                );
            }
            let locale = self.locale.get();
            let title_x = nav_w + s(28);
            let title_w = if fluent {
                let theme_btn = self.control(HEADER_THEME_TOGGLE);
                let right_limit = if !theme_btn.0.is_null() {
                    window_rect_in(theme_btn, hwnd).left - s(16)
                } else {
                    cr.right - s(380)
                };
                (right_limit - title_x).max(s(100))
            } else {
                (cr.right - s(444)).max(s(120))
            };
            self.draw_label_glass(
                dc,
                rect(title_x, s(54), title_w, s(34)),
                match self.page.get() {
                    Page::Overview => tr(locale, "概览", "Overview"),
                    Page::Displays => tr(locale, "显示器", "Displays"),
                    Page::ScreenOff => tr(locale, "一键熄屏", "Screen Off"),
                    Page::Triggers => tr(locale, "快捷键与触发", "Triggers"),
                    Page::Automation => tr(locale, "自动化", "Automation"),
                    Page::Appearance => tr(locale, "外观与托盘", "Appearance & Tray"),
                    Page::Settings => tr(locale, "系统设置", "Settings"),
                },
                fonts[2],
                colors.ink,
                DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            self.draw_label_glass(
                dc,
                rect(
                    title_x,
                    s(if fluent { 92 } else { 96 }),
                    (cr.right - title_x - s(28)).max(s(120)),
                    s(18),
                ),
                match self.page.get() {
                    Page::Overview => tr(
                        locale,
                        "多屏实时调光、预设与快捷熄屏",
                        "Live per-display brightness, presets and quick screen-off",
                    ),
                    Page::Displays => tr(
                        locale,
                        "显示器管理、HDR 白级、DDC/CI 属性与软件压暗",
                        "Display management, HDR white level, VCP controls and gamma dim",
                    ),
                    Page::ScreenOff => tr(
                        locale,
                        "模拟熄屏范围、时序策略与物理电源控制",
                        "Simulated screen-off scope, timing and physical monitor power",
                    ),
                    Page::Triggers => tr(
                        locale,
                        "熄屏热键、桌面触发与亮度/属性快捷键",
                        "Screen-off hotkeys, desktop trigger and brightness shortcuts",
                    ),
                    Page::Automation => tr(
                        locale,
                        "定时规则、环境光调光、空闲压暗与亮度恢复",
                        "Schedules, ambient light, idle dimming and brightness restore",
                    ),
                    Page::Appearance => tr(
                        locale,
                        "主题风格、托盘图标、浮层交互、滚轮与 OSD",
                        "Themes, tray icon, flyout, tray scroll and brightness OSD",
                    ),
                    Page::Settings => tr(
                        locale,
                        "开机行为、局域网 UDP、配置迁移、诊断与更新",
                        "Startup, LAN UDP, migration, diagnostics and updates",
                    ),
                },
                fonts[1],
                colors.secondary,
                DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
        let footer_y = cr.bottom - s(self.footer.get());
        if glass {
            let _ = crate::antialias::line_alpha(
                dc,
                ((nav_w + s(28)) as f32, footer_y as f32),
                ((cr.right - s(28)) as f32, footer_y as f32),
                if colors.dark {
                    theme::rgb(255, 255, 255)
                } else {
                    theme::rgb(0, 0, 0)
                },
                if colors.dark { 22 } else { 18 },
                1.0,
            );
        } else {
            let pen = CreatePen(PS_SOLID, 1, colors.line);
            let old = SelectObject(dc, pen);
            let _ = MoveToEx(dc, nav_w + s(28), footer_y, None);
            let _ = LineTo(dc, cr.right - s(28), footer_y);
            SelectObject(dc, old);
            let _ = DeleteObject(pen);
        }
        if !self.ready.get() {
            return;
        }
        let body = window_rect_in(self.body.get(), hwnd);
        let saved = SaveDC(dc);
        IntersectClipRect(dc, body.left, body.top, body.right, body.bottom);
        let _ = OffsetViewportOrgEx(dc, body.left, body.top, None);
        self.draw_body(
            dc,
            rect(0, 0, body.right - body.left, body.bottom - body.top),
        );
        let _ = RestoreDC(dc, saved);
        // Do not hold the controls RefCell across native queries or rendering:
        // a native EDIT/trackbar can synchronously notify its parent.
        let controls = self.controls.borrow().clone();
        let mut opaque_edits: Vec<RECT> = Vec::new();
        for (id, h) in controls {
            if !IsWindowVisible(h).as_bool() {
                continue;
            }
            let area = window_rect_in(h, hwnd);
            let in_body = GetParent(h).ok() == Some(self.body.get());
            let mut visible_area = area;
            if in_body {
                let mut clipped = RECT::default();
                if !IntersectRect(&mut clipped, &visible_area, &body).as_bool() {
                    continue;
                }
                visible_area = clipped;
            }
            let mut dirty = RECT::default();
            if !IntersectRect(&mut dirty, &visible_area, &paint.ps.rcPaint).as_bool() {
                continue;
            }
            let saved = SaveDC(dc);
            if in_body {
                IntersectClipRect(dc, body.left, body.top, body.right, body.bottom);
            }
            IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
            let _ = OffsetViewportOrgEx(dc, area.left, area.top, None);
            let local = rect(0, 0, area.right - area.left, area.bottom - area.top);
            match id {
                id if edit_control(id) => {
                    if !glass {
                        FillRect(dc, &local, self.surface.get());
                    }
                    let focused = GetFocus() == h;
                    if fluent {
                        if !crate::antialias::textbox_frame(
                            dc,
                            local,
                            s(4) as f32,
                            colors.control,
                            colors.border,
                            if focused {
                                colors.accent
                            } else {
                                colors.input_bottom
                            },
                            focused,
                            self.dpi.get(),
                        ) {
                            rounded(dc, local, s(8), colors.control, colors.border);
                        }
                    } else {
                        rounded(dc, local, s(8), colors.surface, colors.border);
                    }
                    if !self.edit_uses_native_paint(h) {
                        // Composite unfocused EDITs (and all EDITs during resize/page
                        // switches) into the single offscreen buffer so every control
                        // commits in one atomic frame without stale-pixel cutouts.
                        let saved = SaveDC(dc);
                        let mut client = RECT::default();
                        let _ = GetClientRect(h, &mut client);
                        let mut origin = POINT::default();
                        let _ = ClientToScreen(h, &mut origin);
                        let _ = ScreenToClient(hwnd, &mut origin);
                        let x = origin.x - area.left;
                        let y = origin.y - area.top;
                        IntersectClipRect(dc, x, y, x + client.right, y + client.bottom);
                        let _ = OffsetViewportOrgEx(dc, x, y, None);
                        let inner = rect(0, 0, client.right, client.bottom);
                        FillRect(
                            dc,
                            &inner,
                            if fluent {
                                self.control_brush.get()
                            } else {
                                self.surface.get()
                            },
                        );
                        SendMessageW(
                            h,
                            WM_PRINTCLIENT,
                            WPARAM(dc.0 as usize),
                            LPARAM((PRF_CLIENT | PRF_ERASEBKGND) as isize),
                        );
                        if glass {
                            let mut clipped_inner = RECT::default();
                            let edit_root = rect(origin.x, origin.y, client.right, client.bottom);
                            if IntersectRect(&mut clipped_inner, &edit_root, &visible_area)
                                .as_bool()
                            {
                                opaque_edits.push(clipped_inner);
                            }
                        }
                        let _ = RestoreDC(dc, saved);
                    }
                }
                id if id == SLIDER || brightness_slider(id) => draw_slider(self, h, dc),
                STATUS => {
                    self.draw_label_glass(
                        dc,
                        local,
                        &text(h),
                        fonts[1],
                        colors.secondary,
                        DT_LEFT | DT_WORDBREAK,
                    );
                }
                _ => draw_button(self, h, dc),
            }
            let _ = RestoreDC(dc, saved);
        }
        if glass {
            if let Some(buffer) = paint.buffer.as_ref() {
                // Only mark GDI-rendered EDIT client rectangles opaque so the
                // entire right content sheet and cards preserve real Mica/Acrylic alpha.
                for edit_rect in opaque_edits {
                    buffer.mark_opaque(edit_rect);
                }
            }
        }
    }
}

unsafe fn draw_theme_text_clipped(
    htheme: HTHEME,
    dc: HDC,
    mut area: RECT,
    utf16: &[u16],
    f: HFONT,
    color: COLORREF,
    flags: DRAW_TEXT_FORMAT,
) -> bool {
    if utf16.is_empty() || area.right <= area.left || area.bottom <= area.top {
        return true;
    }
    let opts = DTTOPTS {
        dwSize: size_of::<DTTOPTS>() as u32,
        dwFlags: DTT_COMPOSITED | DTT_TEXTCOLOR,
        crText: color,
        ..Default::default()
    };
    let mut clip = RECT::default();
    let clip_kind = GetClipBox(dc, &mut clip);
    if clip_kind == NULLREGION {
        return true;
    }
    if clip_kind == SIMPLEREGION || clip_kind == COMPLEXREGION {
        let mut clipped = RECT::default();
        if !IntersectRect(&mut clipped, &area, &clip).as_bool() {
            return true;
        }
        // UxTheme `DrawThemeTextEx(DTT_COMPOSITED)` can bypass GDI
        // `IntersectClipRect` on buffered-paint DIBs with `OffsetViewportOrgEx`,
        // bleeding scrolled labels into the header/footer outside the viewport.
        // Only draw directly when strictly inside a simple clip box with margin.
        let safe_inside = clip_kind == SIMPLEREGION
            && area.left >= clip.left.saturating_add(2)
            && area.top >= clip.top.saturating_add(2)
            && area.right <= clip.right.saturating_sub(2)
            && area.bottom <= clip.bottom.saturating_sub(2);
        if !safe_inside {
            let w = area.right - area.left;
            let h = area.bottom - area.top;
            let cw = clipped.right - clipped.left;
            let ch = clipped.bottom - clipped.top;
            let Some(byte_len) = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(4))
            else {
                return false;
            };
            let mem_dc = CreateCompatibleDC(dc);
            if mem_dc.0.is_null() {
                return false;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(mem_dc);
                return false;
            };
            if !bits.is_null() {
                std::ptr::write_bytes(bits.cast::<u8>(), 0, byte_len);
            }
            let old_bmp = SelectObject(mem_dc, bmp);
            let old_font = SelectObject(mem_dc, f);
            let mut local = rect(0, 0, w, h);
            let drawn =
                DrawThemeTextEx(htheme, mem_dc, 0, 0, utf16, flags, &mut local, Some(&opts))
                    .is_ok();
            let ok = if drawn {
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                GdiAlphaBlend(
                    dc,
                    clipped.left,
                    clipped.top,
                    cw,
                    ch,
                    mem_dc,
                    clipped.left - area.left,
                    clipped.top - area.top,
                    cw,
                    ch,
                    blend,
                )
                .as_bool()
            } else {
                false
            };
            SelectObject(mem_dc, old_font);
            SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem_dc);
            return ok;
        }
    }
    let old = SelectObject(dc, f);
    let ok = DrawThemeTextEx(htheme, dc, 0, 0, utf16, flags, &mut area, Some(&opts)).is_ok();
    SelectObject(dc, old);
    ok
}

unsafe fn data(hwnd: HWND) -> Option<&'static Panel> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Panel).as_ref()
}
pub(crate) fn test_workarea(test_mode: bool) -> Result<Option<RECT>, String> {
    if !test_mode {
        return Ok(None);
    }
    let Ok(value) = std::env::var("SOG_TEST_WORKAREA") else {
        return Ok(None);
    };
    let numbers: Vec<i32> = value
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .map_err(|_| "测试屏幕坐标无效")?;
    let [left, top, right, bottom] = numbers.as_slice() else {
        return Err("测试屏幕需要四个坐标".into());
    };
    let area = RECT {
        left: *left,
        top: *top,
        right: *right,
        bottom: *bottom,
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if area.right <= area.left
            || area.bottom <= area.top
            || !GetMonitorInfoW(MonitorFromRect(&area, MONITOR_DEFAULTTONULL), &mut info).as_bool()
            || info.rcWork != area
        {
            return Err("指定的测试屏幕工作区已变化".into());
        }
    }
    Ok(Some(area))
}
pub unsafe fn create(
    owner: HWND,
    config: &Config,
    test_mode: bool,
    system_dark: bool,
) -> Result<HWND, String> {
    create_with_show(owner, config, test_mode, system_dark, true)
}

unsafe fn create_with_show(
    owner: HWND,
    config: &Config,
    test_mode: bool,
    system_dark: bool,
    show: bool,
) -> Result<HWND, String> {
    let target = test_workarea(test_mode)?;
    let initial = target.map(|area| {
        rect(
            area.left + 24,
            area.top + 24,
            800.min(area.right - area.left - 48),
            1000.min(area.bottom - area.top - 48),
        )
    });
    let locale = i18n::set_language(config.language);
    let colors = theme::palette_for(
        config.theme.is_dark(system_dark),
        config.interface_style,
        test_mode,
    );
    let bg = CreateSolidBrush(colors.bg);
    let surface = CreateSolidBrush(colors.surface);
    let layer_brush = CreateSolidBrush(colors.layer);
    let control_brush = CreateSolidBrush(colors.control);
    register("SOGRustSettings", Some(root_proc), HBRUSH::default())?;
    register("SOGRustSettingsBody", Some(body_proc), HBRUSH::default())?;
    let p = Box::new(Panel {
        owner,
        root: Cell::new(HWND::default()),
        body: Cell::new(HWND::default()),
        status: Cell::new(HWND::default()),
        syncing: Cell::new(false),
        ready: Cell::new(false),
        sizing: Cell::new(false),
        switching: Cell::new(false),
        dpi: Cell::new(96),
        scroll: Cell::new(0),
        total: Cell::new(0),
        layout_bounds: Cell::new((0, 0, 0, 0)),
        fonts: RefCell::new(vec![]),
        controls: RefCell::new(vec![]),
        placements: RefCell::new(vec![]),
        groups: RefCell::new(vec![]),
        last_values: RefCell::new(vec![]),
        footer: Cell::new(FOOTER_H),
        surface: Cell::new(surface),
        background: Cell::new(bg),
        layer_brush: Cell::new(layer_brush),
        control_brush: Cell::new(control_brush),
        colors: Cell::new(colors),
        theme: Cell::new(config.theme),
        material: Cell::new(config.panel_material),
        backdrop_ready: Cell::new(false),
        glass_theme: Cell::new(HTHEME::default()),
        locale: Cell::new(locale),
        dark_state: Cell::new(false),
        update_checking: Cell::new(false),
        system_dark: Cell::new(system_dark),
        system_theme_pending: Cell::new(false),
        capturing: Cell::new(0),
        capture_focus_pending: Cell::new(false),
        page: Cell::new(if test_mode {
            Page::Settings
        } else {
            Page::Overview
        }),
        disclosure: Cell::new(DisclosureFlags::from_config(config)),
        display_readings: RefCell::new(vec![]),
        display_status: RefCell::new(
            tr(locale, "等待读取显示器…", "Waiting for display scan…").into(),
        ),
        display_interactive: Cell::new(false),
        pending_display_targets: RefCell::new(BTreeMap::new()),
        test_mode,
        buffered: BufferedPaintInit().is_ok(),
    });
    let hwnd = CreateWindowExW(
        WS_EX_APPWINDOW,
        w!("SOGRustSettings"),
        PCWSTR(
            wide(if test_mode {
                tr(
                    locale,
                    "ShyDisplay · 设置（交互测试）",
                    "ShyDisplay · Settings (UI Test)",
                )
            } else {
                tr(locale, "ShyDisplay · 设置", "ShyDisplay · Settings")
            })
            .as_ptr(),
        ),
        WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
        initial.map_or(CW_USEDEFAULT, |r| r.left),
        initial.map_or(CW_USEDEFAULT, |r| r.top),
        initial.map_or(800, |r| r.right - r.left),
        initial.map_or(1000, |r| r.bottom - r.top),
        None,
        None,
        instance(),
        None,
    )
    .map_err(|e| e.to_string())?;
    p.root.set(hwnd);
    let raw = Box::into_raw(p);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
    let p = data(hwnd).ok_or("窗口状态未初始化")?;
    let corner = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
        size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
    );
    p.dpi.set(GetDpiForWindow(hwnd).max(96));
    let init = (|| -> Result<(), String> {
        let body = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            w!("SOGRustSettingsBody"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            10,
            10,
            hwnd,
            None,
            instance(),
            Some(raw.cast()),
        )
        .map_err(|e| e.to_string())?;
        p.body.set(body);
        p.populate()?;
        p.window_theme();
        sync(hwnd, config, true);
        let work = match target {
            Some(target) => target,
            None => window_work_area(hwnd).unwrap_or_else(|_| {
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
        let work_w = (work.right - work.left).max(1);
        let work_h = (work.bottom - work.top).max(1);
        let preferred_w = if p.is_fluent() { 860 } else { 724 };
        let preferred_h = if p.is_fluent() { 760 } else { 1040 };
        let width = p
            .scale(preferred_w)
            .min((work_w - p.scale(32)).max(work_w.min(p.scale(480))));
        let height = p
            .scale(preferred_h)
            .min((work_h - p.scale(48)).max(work_h.min(p.scale(400))));
        let pos_flags = if show {
            SWP_NOZORDER | SWP_FRAMECHANGED
        } else {
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED
        };
        let _ = SetWindowPos(
            hwnd,
            None,
            work.left + (work_w - width) / 2,
            work.top + (work_h - height) / 2,
            width,
            height,
            pos_flags,
        );
        p.layout();
        Ok(())
    })();
    if let Err(error) = init {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    if show {
        let _ = ShowWindow(
            hwnd,
            if target.is_some() {
                SW_SHOWNOACTIVATE
            } else {
                SW_SHOW
            },
        );
        let _ = RedrawWindow(
            hwnd,
            None,
            None,
            RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
    }
    Ok(hwnd)
}
pub unsafe fn control(hwnd: HWND, id: i32) -> HWND {
    data(hwnd).map(|p| p.control(id)).unwrap_or_default()
}
pub unsafe fn value(hwnd: HWND, id: i32) -> String {
    text(control(hwnd, id))
}
pub unsafe fn status(hwnd: HWND, message: &str) {
    if let Some(p) = data(hwnd) {
        let expanded = message.chars().count() > 56
            || ["保存失败", "尚未保存", "无法读取", "配置版本不受支持"]
                .iter()
                .any(|word| message.contains(word));
        let height = if expanded { 72 } else { FOOTER_H };
        // An edit can still own focus while the delayed validation timer
        // reports an invalid or incomplete draft. `layout()` hides every
        // body child before placing the current page again, which makes that
        // edit lose focus and drops the native caret. Keep the current
        // geometry until the user actually leaves the edit. The following
        // focus transition will run the normal EN_KILLFOCUS path and allow a
        // later status update to reflow the footer.
        let focus = GetFocus();
        let editing = !focus.0.is_null()
            && edit_control(GetDlgCtrlID(focus))
            && GetParent(focus).ok() == Some(p.body.get());
        let reflow = p.footer.get() != height && !editing;
        let changed = text(p.status.get()) != message;
        if !changed && !reflow {
            return;
        }
        if changed {
            set_text(p.status.get(), message);
        }
        if reflow {
            let switching = p.switching.replace(true);
            p.footer.set(height);
            p.layout();
            let _ = RedrawWindow(
                p.root.get(),
                None,
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
            );
            p.switching.set(switching);
        }
    }
}
pub unsafe fn set_capture(hwnd: HWND, target_id: i32, capturing: bool, label: &str) {
    if !is_hotkey_id(target_id) {
        return;
    }
    if let Some(p) = data(hwnd) {
        p.capturing.set(if capturing { target_id } else { 0 });
        p.capture_focus_pending.set(capturing);
        set_text(p.control(target_id), label);
        p.layout();
        if capturing {
            let _ = SetFocus(p.control(target_id));
            p.capture_focus_pending.set(false);
            let _ = PostMessageW(
                p.owner,
                app::WM_CAPTURE_FOCUS,
                WPARAM(target_id as usize),
                LPARAM(0),
            );
        }
    }
}
pub unsafe fn system_theme_changed(hwnd: HWND, dark: bool) {
    if let Some(p) = data(hwnd) {
        p.system_dark.set(dark);
        p.sync_system_theme_buttons();
        p.apply_appearance(p.theme.get(), p.material.get());
        p.sync_header_theme_button();
    }
}
pub unsafe fn set_system_theme_pending(hwnd: HWND, pending: bool) {
    if let Some(p) = data(hwnd) {
        p.system_theme_pending.set(pending);
        for id in [SYSTEM_THEME_LIGHT, SYSTEM_THEME_DARK] {
            let button = p.control(id);
            if IsWindowEnabled(button).as_bool() == pending {
                let _ = EnableWindow(button, !pending);
            }
        }
        p.sync_header_theme_button();
    }
}
pub unsafe fn effective_dark(hwnd: HWND) -> Option<bool> {
    data(hwnd).map(|p| p.colors.get().dark)
}
pub unsafe fn effective_style(hwnd: HWND) -> Option<InterfaceStyle> {
    data(hwnd).map(|p| p.colors.get().style)
}
pub unsafe fn current_page(hwnd: HWND) -> Option<Page> {
    data(hwnd).map(|p| p.page.get())
}
pub unsafe fn page_title(hwnd: HWND) -> Option<&'static str> {
    data(hwnd).map(|p| match p.page.get() {
        Page::Overview => "overview",
        Page::Displays => "displays",
        Page::ScreenOff => "screen_off",
        Page::Triggers => "triggers",
        Page::Automation => "automation",
        Page::Appearance => "appearance",
        Page::Settings => "settings",
    })
}
pub unsafe fn set_page(hwnd: HWND, page: Page) {
    if let Some(p) = data(hwnd) {
        if p.page.replace(page) != page {
            // Release keyboard focus from any control on the outgoing page so
            // hidden EDITs cannot retain caret ownership across page switches.
            let focus = GetFocus();
            if !focus.0.is_null() && GetParent(focus).ok() == Some(p.body.get()) {
                let _ = SetFocus(p.root.get());
            }
            p.scroll.set(0);
            let switching = p.switching.replace(true);
            p.layout();
            // Commit the entire new page (including all EDIT boxes) in one
            // synchronous atomic offscreen frame with zero stale-pixel lag.
            let _ = RedrawWindow(
                p.root.get(),
                None,
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
            );
            p.switching.set(switching);
        }
    }
}
pub unsafe fn sync(hwnd: HWND, cfg: &Config, force: bool) {
    let Some(p) = data(hwnd) else {
        return;
    };
    let locale = i18n::set_language(cfg.language);
    let locale_changed = p.locale.get() != locale;
    p.syncing.set(true);
    p.apply_locale(locale);
    p.apply_appearance(cfg.theme, cfg.panel_material);
    p.sync_system_theme_buttons();
    for (id, on) in [
        (EXT, cfg.dim_external),
        (INT, cfg.dim_internal),
        (HDR, cfg.hdr_off),
        (HDR_AUTO_SDR, cfg.hdr_auto_sdr),
        (AUTOSTART, cfg.autostart),
        (PANEL_IDLE_RELEASE, cfg.panel_idle_release),
        (AUTO_CHECK_UPDATES, cfg.auto_check_updates),
        (AUTO_INSTALL_UPDATES, cfg.auto_install_updates),
        (
            UPDATE_CHANNEL_STABLE,
            cfg.update_channel == UpdateChannel::Stable,
        ),
        (
            UPDATE_CHANNEL_PREVIEW,
            cfg.update_channel == UpdateChannel::Preview,
        ),
        (LANGUAGE_SYSTEM, cfg.language == Language::System),
        (LANGUAGE_ZH, cfg.language == Language::ZhCn),
        (LANGUAGE_EN, cfg.language == Language::EnUs),
        (SCHEDULE, cfg.schedule_enabled),
        (AUTOMATION_RULES, cfg.automation_rules_enabled),
        (
            AUTOMATION_INTERPOLATION,
            cfg.automation_interpolation_enabled,
        ),
        (IDLE_DIM, cfg.idle.enabled),
        (IDLE_FULLSCREEN, cfg.idle.pause_fullscreen),
        (IDLE_MEDIA, cfg.idle.pause_media),
        (RESTORE_AT_STARTUP, cfg.restore_brightness_at_startup),
        (RESTORE_ON_RESUME, cfg.restore_brightness_on_resume),
        (RESTORE_ON_RECONNECT, cfg.restore_brightness_on_reconnect),
        (TRAY_WHEEL, cfg.tray_wheel_enabled),
        (TRAY_WHEEL_REVERSE, cfg.tray_wheel_reverse),
        (BRIGHTNESS_OSD, cfg.brightness_osd),
        (INTERFACE_MOTION, cfg.interface_motion),
        (MATERIAL_SYSTEM, cfg.tray_material == TrayMaterial::System),
        (MATERIAL_SOLID, cfg.tray_material == TrayMaterial::Solid),
        (TRAY_ICON_BRAND, cfg.tray_icon == TrayIconStyle::Brand),
        (
            TRAY_ICON_BRIGHTNESS,
            cfg.tray_icon == TrayIconStyle::Brightness,
        ),
        (HOTKEY_DOUBLE, cfg.hotkey_double_click),
        (PHYSICAL_DOUBLE, cfg.physical_double_click),
        (
            PHYSICAL_DDC_POWER_OFF,
            cfg.physical_ddc_off_mode == DdcOffMode::PowerOff,
        ),
        (
            PHYSICAL_DDC_DPMS_OFF,
            cfg.physical_ddc_off_mode == DdcOffMode::DpmsOff,
        ),
        (DESKTOP_ENABLED, cfg.desktop_trigger_enabled),
        (DESKTOP_DOUBLE, cfg.desktop_double_click),
        (BRIGHTNESS_LINK, cfg.brightness_linked),
        (
            BRIGHTNESS_CYCLE_MODE,
            cfg.brightness_hotkeys.cycle_by_trigger,
        ),
        (BLACK, cfg.dim_order == DimOrder::BlackFirst),
        (DIM, cfg.dim_order == DimOrder::DimFirst),
        (FADE, cfg.dim_order == DimOrder::Fade),
        (READY, cfg.restore_mode == RestoreMode::Ready),
        (DELAY_MODE, cfg.restore_mode == RestoreMode::Delay),
        (CUR_AUTO, cfg.cursor_mode == CursorMode::Auto),
        (CUR_HIDE, cfg.cursor_mode == CursorMode::Hide),
        (CUR_KEEP, cfg.cursor_mode == CursorMode::Keep),
        (CLOSE_HIDE, cfg.close_action == CloseAction::Hide),
        (CLOSE_EXIT, cfg.close_action == CloseAction::Exit),
        (THEME_LIGHT, cfg.theme == Theme::Light),
        (THEME_DARK, cfg.theme == Theme::Dark),
        (THEME_SYSTEM, cfg.theme == Theme::System),
        (
            PANEL_MATERIAL_SOLID,
            cfg.panel_material == PanelMaterial::Solid,
        ),
        (
            PANEL_MATERIAL_ACRYLIC,
            cfg.panel_material == PanelMaterial::Acrylic,
        ),
        (
            PANEL_MATERIAL_MICA,
            cfg.panel_material == PanelMaterial::Mica,
        ),
        (
            PANEL_MATERIAL_MICA_ALT,
            cfg.panel_material == PanelMaterial::MicaAlt,
        ),
        (TRAY_INLINE_CONTROLS, cfg.tray_inline_controls),
        (GAMMA_DIM_ENABLED, cfg.gamma_dim.enabled),
        (ALS_ENABLED, cfg.ambient_light.enabled),
        (
            ALS_SOURCE_WINDOWS,
            cfg.ambient_light.source != AmbientSource::YoctoHttp,
        ),
        (
            ALS_SOURCE_YOCTO,
            cfg.ambient_light.source == AmbientSource::YoctoHttp,
        ),
        (UDP_ENABLED, cfg.udp_server.enabled),
        (UDP_ALLOW_LAN, cfg.udp_server.allow_lan),
    ] {
        let ctrl = p.control(id);
        let current = SendMessageW(ctrl, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
        if current != on {
            SendMessageW(ctrl, BM_SETCHECK, WPARAM(usize::from(on)), LPARAM(0));
            p.invalidate_window(ctrl);
        }
    }
    let l = |zh: &'static str, en: &'static str| tr(locale, zh, en);
    let selected_label =
        |selected: Option<&Vec<String>>, all_zh: &'static str, all_en: &'static str| {
            selected.map_or_else(
                || l(all_zh, all_en).to_string(),
                |ids| match locale {
                    Locale::Zh => format!("已选 {} 块屏幕", ids.len()),
                    Locale::En => format!("{} selected", ids.len()),
                },
            )
        };
    let mut values = vec![
        (HOTKEY, cfg.hotkey.label()),
        (DESKTOP_HOTKEY, cfg.desktop_hotkey.label()),
        (
            PHYSICAL_HOTKEY,
            cfg.physical_hotkey
                .map_or_else(|| l("未设置", "Not set").into(), Hotkey::label),
        ),
        (PHYSICAL_CLEAR, l("清除绑定", "Clear").into()),
        (
            PHYSICAL_SCREENS,
            selected_label(
                cfg.physical_selected_displays.as_ref(),
                "全部屏幕",
                "All displays",
            ),
        ),
        (PRESETS, l("选择预设", "Choose preset").into()),
        (PRESET_EDITOR, l("管理预设", "Manage presets").into()),
        (APP_PROFILES, l("管理应用规则", "Manage apps").into()),
        (AUTOMATION_VIEW, l("管理定时规则", "Manage rules").into()),
        (REFRESH_DISPLAYS, l("刷新", "Refresh").into()),
        (IDENTIFY_DISPLAYS, l("显示屏幕编号", "Identify").into()),
        (TWINKLE_IMPORT, l("导入设置", "Import…").into()),
        (DISPLAY_DIAGNOSTICS, l("查看诊断", "Diagnostics").into()),
        (
            CHECK_UPDATES,
            if p.update_checking.get() {
                l("检查中…", "Checking…")
            } else {
                l("立即检查", "Check now")
            }
            .into(),
        ),
        (DISPLAY_SETTINGS, l("编辑显示器", "Configure").into()),
        (DISPLAY_VCP, l("打开", "Open").into()),
        (DISPLAY_SDR, l("打开", "Open").into()),
        (
            SCREENS,
            selected_label(cfg.selected_displays.as_ref(), "所有屏幕", "All displays"),
        ),
        (DELAY, cfg.delay_ms.to_string()),
        (DARK_TIME, cfg.dark_at.label()),
        (LIGHT_TIME, cfg.light_at.label()),
        (
            AUTOMATION_TRANSITION,
            cfg.automation_transition_ms.to_string(),
        ),
        (IDLE_SECONDS, cfg.idle.after_seconds.to_string()),
        (TRAY_WHEEL_STEP, cfg.tray_wheel_step.to_string()),
        (
            BRIGHTNESS_KEY_SCOPE,
            selected_label(
                cfg.brightness_hotkeys.selected_displays.as_ref(),
                "全部屏幕",
                "All displays",
            ),
        ),
        (
            BRIGHTNESS_SET_PERCENT,
            cfg.brightness_hotkeys.set_percent.to_string(),
        ),
        (
            BRIGHTNESS_STEP_PERCENT,
            cfg.brightness_hotkeys.step_percent.to_string(),
        ),
        (
            BRIGHTNESS_CYCLE_PERCENTAGES,
            cfg.brightness_hotkeys
                .cycle_percentages
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (
            BRIGHTNESS_CYCLE_MODE,
            if cfg.brightness_hotkeys.cycle_by_trigger {
                l("按触发次序", "Trigger order")
            } else {
                l("按当前亮度", "Current level")
            }
            .into(),
        ),
        (BRIGHTNESS_SEQUENCES, l("查看序列", "View sequences").into()),
        (VCP_HOTKEYS, l("管理热键", "Manage hotkeys").into()),
        (GAMMA_DIM_PERCENT, cfg.gamma_dim.dim_percent.to_string()),
        (
            ALS_POLL_SECS,
            cfg.ambient_light.poll_interval_secs.to_string(),
        ),
        (ALS_YOCTO_URL, cfg.ambient_light.yocto_url.clone()),
        (UDP_PORT, cfg.udp_server.port.to_string()),
        (UDP_KEY, cfg.udp_server.key.clone()),
    ];
    values.extend(
        BRIGHTNESS_KEYS
            .into_iter()
            .zip(cfg.brightness_hotkeys.keys)
            .map(|(id, key)| {
                (
                    id,
                    key.map_or_else(|| l("未设置", "Not set").into(), Hotkey::label),
                )
            }),
    );
    for (id, value) in &values {
        let previous = p
            .last_values
            .borrow()
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, text)| text.clone());
        if p.capturing.get() != *id
            && (force
                || locale_changed
                || is_hotkey_id(*id)
                || previous.as_ref() == Some(&text(p.control(*id))))
        {
            set_text(p.control(*id), value);
        }
    }
    *p.last_values.borrow_mut() = values;
    let slider = p.control(SLIDER);
    if SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 != cfg.delay_ms as isize {
        // The native control recomputes its thumb/hit rectangle on a redraw
        // request. Our WM_PAINT still owns presentation inside the body buffer.
        SendMessageW(slider, TBM_SETPOS, WPARAM(1), LPARAM(cfg.delay_ms as isize));
        p.invalidate_window(slider);
    }
    let disclosure_changed = p.disclosure.replace(DisclosureFlags::from_config(cfg))
        != DisclosureFlags::from_config(cfg);
    p.syncing.set(false);
    if disclosure_changed && p.ready.get() {
        let switching = p.switching.replace(true);
        p.layout();
        let _ = RedrawWindow(
            p.root.get(),
            None,
            None,
            RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
        );
        p.switching.set(switching);
    }
}
pub unsafe fn is_edit(hwnd: HWND, target: HWND) -> bool {
    let id = GetDlgCtrlID(target);
    edit_control(id) && control(hwnd, id) == target
}
pub fn is_hotkey_id(id: i32) -> bool {
    matches!(id, HOTKEY | DESKTOP_HOTKEY | PHYSICAL_HOTKEY) || BRIGHTNESS_KEYS.contains(&id)
}
pub unsafe fn set_dark(hwnd: HWND, dark: bool) {
    let locale = if let Some(p) = data(hwnd) {
        p.dark_state.set(dark);
        p.locale.get()
    } else {
        i18n::current()
    };
    set_text(
        control(hwnd, TOGGLE),
        if dark {
            tr(locale, "恢复模拟熄屏", "Restore screen")
        } else {
            tr(locale, "模拟熄屏", "Dim screens")
        },
    );
}
pub unsafe fn set_update_checking(hwnd: HWND, checking: bool) {
    let Some(p) = data(hwnd) else { return };
    p.update_checking.set(checking);
    let button = p.control(CHECK_UPDATES);
    let locale = p.locale.get();
    set_text(
        button,
        if checking {
            tr(locale, "检查中…", "Checking…")
        } else {
            tr(locale, "立即检查", "Check now")
        },
    );
    let _ = EnableWindow(button, !checking);
    p.invalidate_window(button);
}
pub unsafe fn set_display_readings(
    hwnd: HWND,
    readings: Vec<DisplayReading>,
    message: &str,
    interactive: bool,
) {
    let Some(p) = data(hwnd) else { return };
    let previous_readings = p.display_readings.borrow().clone();
    let topology_changed = previous_readings
        .iter()
        .map(|r| &r.device_id)
        .ne(readings.iter().map(|r| &r.device_id));
    let rebuild = topology_changed
        || readings.iter().enumerate().any(|(index, reading)| {
            reading.percent.is_some() != (p.control(display_control(index).0) != HWND::default())
        });
    let status_changed = *p.display_status.borrow() != message;
    let interactive_changed = p.display_interactive.get() != interactive;
    let mut changed_indices = Vec::new();
    let mut labels_changed = false;
    if !rebuild {
        for (index, reading) in readings.iter().enumerate() {
            match previous_readings.get(index) {
                Some(prev) if prev == reading => {}
                Some(prev) => {
                    changed_indices.push(index);
                    if prev.name != reading.name || prev.detail != reading.detail {
                        labels_changed = true;
                    }
                }
                None => {
                    changed_indices.push(index);
                    labels_changed = true;
                }
            }
        }
    }
    if topology_changed {
        p.pending_display_targets.borrow_mut().clear();
    }
    let pending_targets = p.pending_display_targets.borrow().clone();
    let reflow = rebuild || (p.display_status.borrow().is_empty() != message.is_empty());
    p.syncing.set(true);
    if rebuild {
        let remove = p
            .controls
            .borrow()
            .iter()
            .filter(|(id, _)| display_index(*id).is_some())
            .map(|(_, h)| *h)
            .collect::<Vec<_>>();
        p.controls
            .borrow_mut()
            .retain(|(id, _)| display_index(*id).is_none());
        for control in remove {
            let _ = DestroyWindow(control);
        }
    }
    let mut failure = None;
    for (index, reading) in readings.iter().enumerate() {
        let Some(percent) = reading.percent else {
            continue;
        };
        let (slider_id, edit_id) = display_control(index);
        let (slider, edit) = if rebuild {
            let slider = p.make_control(
                p.body.get(),
                slider_id,
                TRACKBAR_CLASSW,
                &reading.name,
                TBS_HORZ | TBS_NOTICKS | TBS_FIXEDLENGTH,
                false,
            );
            let edit = p.make_control(
                p.body.get(),
                edit_id,
                w!("EDIT"),
                "",
                (ES_CENTER | ES_NUMBER) as u32,
                false,
            );
            match (slider, edit) {
                (Ok(slider), Ok(edit)) => {
                    SendMessageW(slider, TBM_SETRANGE, WPARAM(1), LPARAM(100 << 16));
                    SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
                    (slider, edit)
                }
                (slider, edit) => {
                    for control in slider.into_iter().chain(edit) {
                        let _ = DestroyWindow(control);
                    }
                    p.controls
                        .borrow_mut()
                        .retain(|(id, _)| *id != slider_id && *id != edit_id);
                    failure = Some("无法创建部分显示器控件");
                    continue;
                }
            }
        } else {
            (p.control(slider_id), p.control(edit_id))
        };
        if IsWindowEnabled(slider).as_bool() != interactive {
            let _ = EnableWindow(slider, interactive);
        }
        if IsWindowEnabled(edit).as_bool() != interactive {
            let _ = EnableWindow(edit, interactive);
        }
        if GetCapture() != slider {
            let pending = reading
                .device_id
                .as_deref()
                .and_then(|id| pending_targets.get(id).copied());
            if pending.is_none()
                && SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 != percent as isize
            {
                SendMessageW(slider, TBM_SETPOS, WPARAM(1), LPARAM(percent as isize));
            }
        }
        if GetFocus() != edit {
            set_text(edit, &percent.to_string());
        }
    }
    let message = failure.unwrap_or(message);
    *p.display_readings.borrow_mut() = readings;
    *p.display_status.borrow_mut() = message.into();
    p.display_interactive.set(interactive);
    p.syncing.set(false);
    if reflow || failure.is_some() {
        let switching = p.switching.replace(true);
        p.layout();
        if p.page.get().has_brightness_controls() {
            let _ = RedrawWindow(
                p.root.get(),
                None,
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
            );
        }
        p.switching.set(switching);
    } else if p.page.get().has_brightness_controls() {
        if status_changed || interactive_changed || labels_changed {
            p.invalidate_window(p.body.get());
        } else {
            for index in changed_indices {
                let (slider_id, edit_id) = display_control(index);
                let slider = p.control(slider_id);
                let edit = p.control(edit_id);
                if !slider.0.is_null() {
                    p.invalidate_window(slider);
                }
                if !edit.0.is_null() {
                    p.invalidate_window(edit);
                }
            }
        }
    }
}

pub unsafe fn set_brightness_value(hwnd: HWND, device_id: &str, value: u32) {
    let id = if device_id == "sim-external" || device_id.starts_with("ddc:") {
        BRIGHTNESS_EXT_VALUE
    } else if device_id == "sim-internal" || device_id.starts_with("wmi:") {
        BRIGHTNESS_INT_VALUE
    } else {
        return;
    };
    let edit = control(hwnd, id);
    if edit.0.is_null() {
        return;
    }
    set_text(edit, &value.min(100).to_string());
    let slider = control(
        hwnd,
        if id == BRIGHTNESS_EXT_VALUE {
            BRIGHTNESS_EXT_SLIDER
        } else {
            BRIGHTNESS_INT_SLIDER
        },
    );
    SendMessageW(
        slider,
        TBM_SETPOS,
        WPARAM(1),
        LPARAM(value.min(100) as isize),
    );
    let _ = InvalidateRect(slider, None, false);
}

pub unsafe fn confirm_display_brightness(
    hwnd: HWND,
    writes: &[BrightnessWrite],
    queued_references: &[String],
) {
    let Some(p) = data(hwnd) else { return };
    if writes.is_empty() && queued_references.is_empty() {
        p.pending_display_targets.borrow_mut().clear();
    }
    let mut readings = p.display_readings.borrow().clone();
    let message = p.display_status.borrow().clone();
    for write in writes {
        if queued_references
            .iter()
            .any(|id| same_brightness_display(id, write.device_id.as_str()))
        {
            continue;
        }
        if let Some(reading) = readings.iter_mut().find(|reading| {
            reading
                .device_id
                .as_deref()
                .is_some_and(|id| same_brightness_display(id, &write.device_id))
        }) {
            if let Some(percent) = write.confirmed_percent {
                reading.percent = Some(percent);
                if let Some(device_id) = reading.device_id.as_deref() {
                    p.pending_display_targets.borrow_mut().remove(device_id);
                }
            }
        }
    }
    for (index, reading) in readings.iter_mut().enumerate() {
        if !reading.device_id.as_ref().is_some_and(|id| {
            queued_references
                .iter()
                .any(|queued| same_brightness_display(queued, id))
        }) {
            continue;
        }
        let slider = control(hwnd, display_control(index).0);
        if slider.0.is_null() {
            continue;
        }
        let value = SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0;
        if (0..=100).contains(&value) {
            reading.percent = Some(value as u32);
        }
    }
    set_display_readings(hwnd, readings, &message, p.display_interactive.get());
}

pub unsafe fn mark_display_brightness_target(hwnd: HWND, source: HWND, value: u32) {
    let Some(p) = data(hwnd) else { return };
    let id = GetDlgCtrlID(source);
    let Some(index) = display_index(id).filter(|_| brightness_slider(id)) else {
        return;
    };
    if p.control(id) != source || !p.display_interactive.get() {
        return;
    }
    if let Some(device_id) = p
        .display_readings
        .borrow()
        .get(index)
        .and_then(|reading| reading.device_id.clone())
    {
        p.pending_display_targets
            .borrow_mut()
            .insert(device_id, value.min(100));
    }
}

pub unsafe fn display_brightness_intent(
    hwnd: HWND,
    source: HWND,
    committed_slider_percent: Option<u32>,
) -> Option<(String, u32)> {
    let p = data(hwnd)?;
    if !p.page.get().has_brightness_controls()
        || !p.display_interactive.get()
        || source == HWND::default()
    {
        return None;
    }
    let id = GetDlgCtrlID(source);
    let index = display_index(id)?;
    if p.control(id) != source {
        return None;
    }
    let reading = p.display_readings.borrow().get(index)?.clone();
    let device_id = reading.device_id?;
    if brightness_slider(id) {
        // The previous write can finish before the posted message arrives.
        let value = committed_slider_percent?;
        mark_display_brightness_target(hwnd, source, value);
        return Some((device_id, value));
    }
    let value = text(source).parse::<u32>().ok().filter(|n| *n <= 100);
    if value.is_none() {
        p.syncing.set(true);
        set_text(source, &reading.percent?.to_string());
        p.syncing.set(false);
    }
    let value = value?;
    (reading.percent != Some(value)).then_some((device_id, value))
}

pub unsafe fn set_busy(hwnd: HWND, busy: bool, can_use_physical: bool) {
    let measure = control(hwnd, MEASURE);
    if !measure.0.is_null() && IsWindowEnabled(measure).as_bool() != !busy {
        let _ = EnableWindow(measure, !busy);
    }
    let physical = control(hwnd, PHYSICAL_POWER);
    if !physical.0.is_null() && IsWindowEnabled(physical).as_bool() != can_use_physical {
        let _ = EnableWindow(physical, can_use_physical);
    }
}
pub unsafe fn set_retry(hwnd: HWND, visible: bool) {
    let _ = ShowWindow(
        control(hwnd, RETRY),
        if visible { SW_SHOW } else { SW_HIDE },
    );
}
pub unsafe fn ensure_focus(hwnd: HWND) {
    let Some(p) = data(hwnd) else {
        return;
    };
    let focus = GetFocus();
    if focus.0.is_null()
        || !IsWindowVisible(focus).as_bool()
        || GetParent(focus).ok() != Some(p.body.get())
    {
        return;
    }
    let mut r = RECT::default();
    let _ = GetWindowRect(focus, &mut r);
    let mut point = POINT {
        x: r.left,
        y: r.top,
    };
    let _ = ScreenToClient(p.body.get(), &mut point);
    let mut body = RECT::default();
    let _ = GetClientRect(p.body.get(), &mut body);
    if point.y < 0 {
        p.scroll_by(p.scroll.get() + point.y - p.scale(8));
    } else if point.y + r.bottom - r.top > body.bottom {
        p.scroll_by(p.scroll.get() + point.y + r.bottom - r.top - body.bottom + p.scale(8));
    }
}

unsafe extern "system" fn root_proc(h: HWND, m: u32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_NCDESTROY {
        let raw = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Panel;
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        if !raw.is_null() {
            drop(Box::from_raw(raw));
        }
        return DefWindowProcW(h, m, wparam, l);
    }
    if m == WM_NCCREATE {
        if l.0 != 0 {
            let cs = &*(l.0 as *const CREATESTRUCTW);
            let p = cs.lpCreateParams as *mut Panel;
            if !p.is_null() {
                SetWindowLongPtrW(h, GWLP_USERDATA, p as isize);
                (*p).root.set(h);
            }
        }
        return DefWindowProcW(h, m, wparam, l);
    }
    if m == WM_NCCALCSIZE {
        // The scene is size-dependent. Preserving the old top-left-aligned
        // client bitmap can expose clipped right-anchored controls before the
        // new scene is committed (especially when dragging the left edge).
        return LRESULT(if wparam.0 != 0 {
            WVR_REDRAW as isize
        } else {
            0
        });
    }
    let Some(p) = data(h) else {
        return DefWindowProcW(h, m, wparam, l);
    };
    match m {
        WM_NOTIFY => custom_draw(p, l).unwrap_or_else(|| DefWindowProcW(h, m, wparam, l)),
        WM_LBUTTONDOWN => {
            let _ = SetFocus(h);
            LRESULT(0)
        }
        WM_KEYDOWN if [VK_PRIOR.0, VK_NEXT.0, VK_HOME.0, VK_END.0].contains(&(wparam.0 as u16)) => {
            SendMessageW(p.body.get(), WM_KEYDOWN, wparam, l)
        }
        WM_MOUSEWHEEL => SendMessageW(p.body.get(), m, wparam, l),
        WM_NCPAINT => LRESULT(0),
        WM_NCACTIVATE => LRESULT(1),
        WM_ERASEBKGND => LRESULT(1),
        // Deterministic layout scaling without changing the user's Windows display settings.
        value if value == WM_APP + 30 && p.test_mode => {
            if [96, 120, 144, 192].contains(&(wparam.0 as u32)) {
                p.dpi.set(wparam.0 as u32);
                p.fonts();
                p.layout();
            }
            LRESULT(0)
        }
        WM_PAINT => {
            p.paint_root(h);
            LRESULT(0)
        }
        WM_WINDOWPOSCHANGING => {
            let result = DefWindowProcW(h, m, wparam, l);
            if l.0 != 0 {
                let position = &mut *(l.0 as *mut WINDOWPOS);
                if !position.flags.contains(SWP_NOSIZE) {
                    // No old client bitmap is valid for this size-dependent scene.
                    // Inhibit SetWindowPos's copy as well as invalidating via WVR.
                    position.flags |= SWP_NOCOPYBITS;
                }
            }
            result
        }
        WM_SIZE => {
            if wparam.0 != SIZE_MINIMIZED as usize {
                let sizing = p.sizing.replace(true);
                if p.ready.get() {
                    set_text(
                        p.control(MAXIMIZE),
                        if IsZoomed(h).as_bool() {
                            "还原"
                        } else {
                            "最大化"
                        },
                    );
                }
                p.layout();
                // A resize can publish the old client bitmap as soon as this
                // callback returns. Commit the composed scene and native edit
                // clients now, rather than waiting for an idle WM_PAINT.
                let _ = RedrawWindow(
                    h,
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
                p.sizing.set(sizing);
            }
            LRESULT(0)
        }
        WM_ENTERSIZEMOVE => {
            p.sizing.set(true);
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            p.sizing.set(false);
            let _ = RedrawWindow(
                h,
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let old_dpi = p.dpi.get().max(96);
            let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
            p.dpi.set(new_dpi);
            let scaled_scroll =
                (i64::from(p.scroll.get()) * i64::from(new_dpi) / i64::from(old_dpi)) as i32;
            p.scroll.set(scaled_scroll.max(0));
            p.fonts();
            if l.0 != 0 {
                let r = &*(l.0 as *const RECT);
                let _ = SetWindowPos(
                    h,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let controls = p.controls.borrow().clone();
            for (id, edit) in controls {
                if edit_control(id) {
                    let _ = SetWindowPos(
                        edit,
                        None,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                }
            }
            p.layout();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            if l.0 != 0 {
                let info = &mut *(l.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: p.scale(640),
                    y: p.scale(480),
                };
                let mut monitor = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut monitor)
                    .as_bool()
                {
                    info.ptMaxPosition = POINT {
                        x: monitor.rcWork.left - monitor.rcMonitor.left,
                        y: monitor.rcWork.top - monitor.rcMonitor.top,
                    };
                    info.ptMaxSize = POINT {
                        x: monitor.rcWork.right - monitor.rcWork.left,
                        y: monitor.rcWork.bottom - monitor.rcWork.top,
                    };
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let x = l.0 as u16 as i16 as i32 - r.left;
            let y = (l.0 >> 16) as u16 as i16 as i32 - r.top;
            let b = p.scale(7);
            let left = x < b;
            let right = x >= r.right - r.left - b;
            let top = y < b;
            let bottom = y >= r.bottom - r.top - b;
            let code = if !IsZoomed(h).as_bool() && top && left {
                HTTOPLEFT
            } else if !IsZoomed(h).as_bool() && top && right {
                HTTOPRIGHT
            } else if !IsZoomed(h).as_bool() && bottom && left {
                HTBOTTOMLEFT
            } else if !IsZoomed(h).as_bool() && bottom && right {
                HTBOTTOMRIGHT
            } else if !IsZoomed(h).as_bool() && left {
                HTLEFT
            } else if !IsZoomed(h).as_bool() && right {
                HTRIGHT
            } else if !IsZoomed(h).as_bool() && top {
                HTTOP
            } else if !IsZoomed(h).as_bool() && bottom {
                HTBOTTOM
            } else if y < p.scale(44) && x < r.right - r.left - p.scale(204) {
                HTCAPTION
            } else {
                HTCLIENT
            };
            LRESULT(code as isize)
        }
        WM_COMMAND => {
            if p.ready.get() && !p.syncing.get() {
                let _ = PostMessageW(p.owner, app::WM_PANEL, wparam, l);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = PostMessageW(p.owner, app::WM_PANEL, WPARAM(CLOSE as usize), LPARAM(0));
            LRESULT(0)
        }
        WM_SYSCOMMAND if wparam.0 & 0xfff0 == SC_MINIMIZE as usize => {
            let _ = PostMessageW(p.owner, app::WM_PANEL, WPARAM(MINIMIZE as usize), LPARAM(0));
            LRESULT(0)
        }
        WM_ENABLE => {
            if wparam.0 != 0 && p.ready.get() {
                let switching = p.switching.replace(true);
                let _ = RedrawWindow(
                    h,
                    None,
                    None,
                    RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
                );
                p.switching.set(switching);
            }
            DefWindowProcW(h, m, wparam, l)
        }
        WM_ACTIVATE => {
            let margins = p.dwm_margins();
            let _ = DwmExtendFrameIntoClientArea(h, &margins);
            if wparam.0 & 0xffff == WA_INACTIVE as usize {
                let _ = PostMessageW(p.owner, app::WM_CANCEL_CAPTURE, WPARAM(0), LPARAM(0));
            } else if p.ready.get() {
                let _ = RedrawWindow(h, None, None, RDW_INVALIDATE | RDW_NOCHILDREN);
            }
            DefWindowProcW(h, m, wparam, l)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.get().secondary);
            SetBkColor(dc, p.body_bg_color());
            LRESULT(p.body_brush().0 as isize)
        }
        _ => DefWindowProcW(h, m, wparam, l),
    }
}
unsafe extern "system" fn body_proc(h: HWND, m: u32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_NCDESTROY {
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        return DefWindowProcW(h, m, wparam, l);
    }
    if m == WM_NCCREATE {
        let cs = &*(l.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(h, GWLP_USERDATA, cs.lpCreateParams as isize);
        return LRESULT(1);
    }
    let Some(p) = data(h) else {
        return DefWindowProcW(h, m, wparam, l);
    };
    match m {
        WM_NOTIFY => custom_draw(p, l).unwrap_or_else(|| DefWindowProcW(h, m, wparam, l)),
        WM_KEYDOWN if [VK_PRIOR.0, VK_NEXT.0, VK_HOME.0, VK_END.0].contains(&(wparam.0 as u16)) => {
            let command = if wparam.0 == usize::from(VK_PRIOR.0) {
                2
            } else if wparam.0 == usize::from(VK_NEXT.0) {
                3
            } else if wparam.0 == usize::from(VK_HOME.0) {
                6
            } else {
                7
            };
            SendMessageW(h, WM_VSCROLL, WPARAM(command), LPARAM(0))
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(h);
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let code = SendMessageW(p.root.get(), m, wparam, l).0;
            if (HTLEFT as isize..=HTBOTTOMRIGHT as isize).contains(&code) {
                LRESULT(HTTRANSPARENT as isize)
            } else {
                DefWindowProcW(h, m, wparam, l)
            }
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PRINTCLIENT => LRESULT(0),
        WM_PAINT => {
            validate_surface(p, h);
            LRESULT(0)
        }
        WM_COMMAND => {
            if p.ready.get() && !p.syncing.get() {
                let _ = PostMessageW(p.owner, app::WM_PANEL, wparam, l);
            }
            LRESULT(0)
        }
        WM_HSCROLL => {
            if p.ready.get() && !p.syncing.get() {
                let source = HWND(l.0 as *mut _);
                let source_id = GetDlgCtrlID(source);
                p.invalidate_window(source);
                let value = SendMessageW(source, WM_USER, WPARAM(0), LPARAM(0)).0;
                let device_slider = brightness_slider(source_id);
                let value_id = if device_slider {
                    let (_, edit) = display_control(display_index(source_id).unwrap());
                    edit
                } else {
                    DELAY
                };
                p.syncing.set(true);
                set_text(p.control(value_id), &value.to_string());
                p.syncing.set(false);
                let code = wparam.0 & 0xffff;
                if device_slider && code == TB_ENDTRACK {
                    mark_display_brightness_target(h, source, value as u32);
                    let _ =
                        PostMessageW(p.owner, app::WM_PANEL_BRIGHTNESS, WPARAM(value as usize), l);
                } else if source_id == SLIDER && matches!(code, TB_ENDTRACK | TB_THUMBPOSITION) {
                    let _ = PostMessageW(
                        p.owner,
                        app::WM_PANEL,
                        WPARAM(value_id as usize | ((EN_KILLFOCUS as usize) << 16)),
                        LPARAM(0),
                    );
                }
            }
            LRESULT(0)
        }
        WM_VSCROLL => {
            let mut client = RECT::default();
            let _ = GetClientRect(h, &mut client);
            let position = p.scroll.get();
            let pos = match wparam.0 as u16 as u32 {
                0 => position - p.scale(40),
                1 => position + p.scale(40),
                2 => position - client.bottom,
                3 => position + client.bottom,
                4 | 5 => (wparam.0 >> 16) as i32,
                6 => 0,
                7 => p.total.get(),
                _ => position,
            };
            p.scroll_by(pos);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = (wparam.0 >> 16) as u16 as i16 as i32;
            p.scroll_by(p.scroll.get() - delta * p.scale(96) / 120);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            let colors = p.colors.get();
            SetTextColor(dc, colors.ink);
            if p.is_fluent() {
                SetBkColor(dc, colors.control);
                LRESULT(p.control_brush.get().0 as isize)
            } else {
                SetBkColor(dc, colors.surface);
                LRESULT(p.surface.get().0 as isize)
            }
        }
        WM_CTLCOLORBTN | WM_CTLCOLORSTATIC => {
            let dc = HDC(wparam.0 as *mut _);
            SetTextColor(dc, p.colors.get().ink);
            SetBkColor(dc, p.colors.get().surface);
            LRESULT(p.surface.get().0 as isize)
        }
        _ => DefWindowProcW(h, m, wparam, l),
    }
}
unsafe fn draw_toggle(p: &Panel, h: HWND, dc: HDC) {
    let mut r = RECT::default();
    let _ = GetClientRect(h, &mut r);
    let on = SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
    let enabled = IsWindowEnabled(h).as_bool();
    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    let _ = ScreenToClient(h, &mut point);
    let hot = enabled && point.x >= 0 && point.y >= 0 && point.x < r.right && point.y < r.bottom;
    let down = enabled && (SendMessageW(h, BM_GETSTATE, WPARAM(0), LPARAM(0)).0 & 4 != 0);
    let colors = p.colors.get();
    let fluent = colors.style == InterfaceStyle::Fluent;
    let s = |v| p.scale(v);
    let track_h = ((s(20).max(12) + 1) / 2) * 2;
    let track_w = s(40).max(track_h * 2);
    let x = (r.right - track_w) / 2;
    let y = (r.bottom - track_h) / 2;
    let (track_fill, track_border) = if !enabled {
        (colors.surface, colors.line)
    } else if on {
        let fill = if down {
            colors.primary_pressed
        } else if hot {
            colors.primary_hover
        } else {
            colors.primary
        };
        (fill, fill)
    } else {
        let fill = if down {
            colors.pressed
        } else if hot {
            colors.hover
        } else if fluent {
            colors.control
        } else {
            colors.surface
        };
        let border = if hot { colors.ink } else { colors.off };
        (fill, border)
    };
    if !crate::antialias::shape(
        dc,
        rect(x, y, track_w, track_h),
        track_h as f32 * 0.5,
        Some(track_fill),
        Some(track_border),
        false,
    ) {
        rounded(
            dc,
            rect(x, y, track_w, track_h),
            track_h,
            track_fill,
            track_border,
        );
    }
    let dot = if !enabled {
        colors.disabled
    } else if on {
        colors.primary_ink
    } else if hot {
        colors.ink
    } else {
        colors.off
    };
    let rest_r = ((track_h - s(8).max(4)) / 2).max(3) as f32;
    let dot_r = if fluent && hot && !down {
        (rest_r + s(1).max(1) as f32).min(track_h as f32 * 0.5 - 2.0)
    } else {
        rest_r
    };
    let dot_cy = (y + track_h / 2) as f32;
    if fluent && down {
        // WinUI 3 ToggleSwitch tactile pill stretch when pressed.
        let pill_h = (dot_r * 2.0).round() as i32;
        let pill_w = (pill_h + s(3).max(2)).min(track_w - s(6));
        let pill_x = if on {
            x + track_w - s(4) - pill_w
        } else {
            x + s(4)
        };
        let pill_y = y + (track_h - pill_h) / 2;
        if !crate::antialias::shape(
            dc,
            rect(pill_x, pill_y, pill_w, pill_h),
            pill_h as f32 * 0.5,
            Some(dot),
            None,
            false,
        ) {
            concentric_circle(
                dc,
                if on {
                    (x + track_w - track_h / 2) as f32
                } else {
                    (x + track_h / 2) as f32
                },
                dot_cy,
                dot_r,
                Some(dot),
                None,
            );
        }
    } else {
        let dot_cx = if on {
            (x + track_w - track_h / 2) as f32
        } else {
            (x + track_h / 2) as f32
        };
        concentric_circle(dc, dot_cx, dot_cy, dot_r, Some(dot), None);
    }
}

unsafe fn concentric_circle(
    dc: HDC,
    cx: f32,
    cy: f32,
    radius: f32,
    fill: Option<COLORREF>,
    border: Option<COLORREF>,
) {
    if crate::antialias::circle(dc, cx, cy, radius, fill, border) {
        return;
    }
    let r = radius.round().max(1.0) as i32;
    let ix = cx.round() as i32;
    let iy = cy.round() as i32;
    ellipse(dc, rect(ix - r, iy - r, r * 2, r * 2), fill, border);
}

unsafe fn rounded(dc: HDC, area: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    #[cfg(feature = "direct2d")]
    if crate::d2d::shape(dc, area, radius as f32 / 2., fill, border, false) {
        return;
    }
    if crate::antialias::shape(
        dc,
        area,
        radius as f32 / 2.,
        Some(fill),
        Some(border),
        false,
    ) {
        return;
    }
    let brush = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let oldb = SelectObject(dc, brush);
    let oldp = SelectObject(dc, pen);
    let _ = RoundRect(
        dc,
        area.left,
        area.top,
        area.right,
        area.bottom,
        radius,
        radius,
    );
    SelectObject(dc, oldb);
    SelectObject(dc, oldp);
    let _ = DeleteObject(brush);
    let _ = DeleteObject(pen);
}
unsafe fn ellipse(dc: HDC, area: RECT, fill: Option<COLORREF>, border: Option<COLORREF>) {
    if crate::antialias::shape(dc, area, 0., fill, border, true) {
        return;
    }
    let brush = fill.map(|color| CreateSolidBrush(color));
    let pen = border.map(|color| CreatePen(PS_SOLID, 1, color));
    let oldb = SelectObject(
        dc,
        brush
            .map(|b| HGDIOBJ(b.0))
            .unwrap_or(GetStockObject(NULL_BRUSH)),
    );
    let oldp = SelectObject(
        dc,
        pen.map(|p| HGDIOBJ(p.0))
            .unwrap_or(GetStockObject(NULL_PEN)),
    );
    let _ = Ellipse(dc, area.left, area.top, area.right, area.bottom);
    SelectObject(dc, oldb);
    SelectObject(dc, oldp);
    if let Some(brush) = brush {
        let _ = DeleteObject(brush);
    }
    if let Some(pen) = pen {
        let _ = DeleteObject(pen);
    }
}
unsafe fn group_icon(dc: HDC, group_id: usize, x: i32, y: i32, size: i32, color: COLORREF) {
    use crate::antialias::FluentIcon;
    let kind = match group_id {
        0 | 8 => FluentIcon::Keyboard,
        1 => FluentIcon::DesktopMouse,
        2 => FluentIcon::Palette,
        3 => FluentIcon::Display,
        4 | 9 => FluentIcon::Timer,
        5 => FluentIcon::Automation,
        6 => FluentIcon::Power,
        7 => FluentIcon::Startup,
        10 => FluentIcon::RestoreHistory,
        11 => FluentIcon::Import,
        12 => FluentIcon::Shield,
        13 => FluentIcon::PictureSliders,
        14 | 18 => FluentIcon::SparkleSensor,
        15 => FluentIcon::Moon,
        16 => FluentIcon::Network,
        17 => FluentIcon::Power,
        19 => FluentIcon::Display,
        20 => FluentIcon::DesktopMouse,
        _ => FluentIcon::Settings,
    };
    let cx = x as f32 + size as f32 * 0.5;
    let cy = y as f32 + size as f32 * 0.5;
    let _ = crate::antialias::fluent_icon(dc, kind, cx, cy, size as f32, color, None);
}
unsafe fn draw_slider(p: &Panel, h: HWND, dc: HDC) {
    let colors = p.colors.get();
    if colors.style == InterfaceStyle::Classic {
        let mut client = RECT::default();
        let _ = GetClientRect(h, &mut client);
        FillRect(dc, &client, p.surface.get());
    }
    // These pointer messages stay within the window's own thread/process.
    let (mut channel, mut thumb) = (RECT::default(), RECT::default());
    SendMessageW(
        h,
        TBM_GETCHANNELRECT,
        WPARAM(0),
        LPARAM((&mut channel as *mut RECT) as isize),
    );
    SendMessageW(
        h,
        TBM_GETTHUMBRECT,
        WPARAM(0),
        LPARAM((&mut thumb as *mut RECT) as isize),
    );
    let s = |v| p.scale(v);
    let enabled = IsWindowEnabled(h).as_bool();
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let _ = ScreenToClient(h, &mut cursor);
    let mut client = RECT::default();
    let _ = GetClientRect(h, &mut client);
    let dragging = enabled && GetCapture() == h;
    let hot = enabled
        && !dragging
        && cursor.x >= 0
        && cursor.y >= 0
        && cursor.x < client.right
        && cursor.y < client.bottom;
    let accent = if !enabled {
        colors.disabled
    } else if dragging {
        colors.primary_pressed
    } else if hot {
        colors.primary_hover
    } else {
        colors.accent
    };
    let cy = (channel.top + channel.bottom) / 2;
    let cx = (thumb.left + thumb.right) / 2;
    let rail_h = ((s(4).max(2) + 1) / 2) * 2;
    let rail_top = cy - rail_h / 2;
    if !crate::antialias::shape(
        dc,
        rect(channel.left, rail_top, channel.right - channel.left, rail_h),
        rail_h as f32 * 0.5,
        Some(colors.track),
        None,
        false,
    ) {
        rounded(
            dc,
            rect(channel.left, rail_top, channel.right - channel.left, rail_h),
            rail_h,
            colors.track,
            colors.track,
        );
    }
    if cx > channel.left {
        let active_rect = rect(channel.left, rail_top, cx - channel.left, rail_h);
        if !crate::antialias::shape(
            dc,
            active_rect,
            rail_h as f32 * 0.5,
            Some(accent),
            None,
            false,
        ) {
            rounded(dc, active_rect, rail_h, accent, accent);
        }
    }
    if colors.style == InterfaceStyle::Fluent {
        let center_x = cx as f32;
        let center_y = cy as f32;
        let outer_r = s(10).max(6) as f32;
        // WinUI 3 Slider thumb inner dot scales smoothly on hover & press.
        let inner_r = if dragging {
            (outer_r * 0.44).max(3.0)
        } else if hot {
            (outer_r * 0.66).max(4.0)
        } else {
            (outer_r * 0.54).max(3.5)
        };
        let outer_fill = if colors.dark {
            colors.control
        } else {
            colors.surface
        };
        let outer_border = if enabled {
            colors.border_elevation
        } else {
            colors.line
        };
        concentric_circle(
            dc,
            center_x,
            center_y,
            outer_r,
            Some(outer_fill),
            Some(outer_border),
        );
        concentric_circle(dc, center_x, center_y, inner_r, Some(accent), None);
    } else {
        rounded(
            dc,
            rect(cx - s(9), cy - s(12), s(18), s(24)),
            s(6),
            colors.surface,
            if enabled { colors.border } else { colors.off },
        );
    }
}

unsafe fn set_slider_from_channel_click(h: HWND, lparam: LPARAM) -> bool {
    let x = signed_lparam_x(lparam);
    let mut thumb = RECT::default();
    SendMessageW(
        h,
        TBM_GETTHUMBRECT,
        WPARAM(0),
        LPARAM((&mut thumb as *mut RECT) as isize),
    );
    if x >= thumb.left && x < thumb.right {
        return false;
    }
    let mut channel = RECT::default();
    SendMessageW(
        h,
        TBM_GETCHANNELRECT,
        WPARAM(0),
        LPARAM((&mut channel as *mut RECT) as isize),
    );
    let min = SendMessageW(h, TBM_GETRANGEMIN, WPARAM(0), LPARAM(0)).0 as i32;
    let max = SendMessageW(h, TBM_GETRANGEMAX, WPARAM(0), LPARAM(0)).0 as i32;
    let Some(value) = trackbar_click_value(x, channel, thumb, min, max) else {
        return false;
    };
    SendMessageW(h, TBM_SETPOS, WPARAM(1), LPARAM(value as isize));
    true
}
unsafe fn draw_button(p: &Panel, h: HWND, dc: HDC) {
    let control_id = GetDlgCtrlID(h);
    if matches!(
        control_id,
        EXT | INT
            | HDR
            | SCHEDULE
            | AUTOMATION_RULES
            | AUTOMATION_INTERPOLATION
            | IDLE_DIM
            | IDLE_FULLSCREEN
            | IDLE_MEDIA
            | RESTORE_AT_STARTUP
            | RESTORE_ON_RESUME
            | RESTORE_ON_RECONNECT
            | TRAY_WHEEL
            | TRAY_WHEEL_REVERSE
            | BRIGHTNESS_OSD
            | INTERFACE_MOTION
            | AUTOSTART
            | PANEL_IDLE_RELEASE
            | AUTO_CHECK_UPDATES
            | AUTO_INSTALL_UPDATES
            | HOTKEY_DOUBLE
            | PHYSICAL_DOUBLE
            | DESKTOP_ENABLED
            | DESKTOP_DOUBLE
            | BRIGHTNESS_LINK
            | BRIGHTNESS_CYCLE_MODE
            | TRAY_INLINE_CONTROLS
            | HDR_AUTO_SDR
            | GAMMA_DIM_ENABLED
            | ALS_ENABLED
            | UDP_ENABLED
            | UDP_ALLOW_LAN
    ) {
        draw_toggle(p, h, dc);
        return;
    }
    let s = |v| p.scale(v);
    let mut r = RECT::default();
    let _ = GetClientRect(h, &mut r);
    let colors = p.colors.get();
    let fluent = colors.style == InterfaceStyle::Fluent;
    let caption = matches!(control_id, ABOUT | MINIMIZE | MAXIMIZE | CLOSE);
    let is_nav = matches!(
        control_id,
        NAV_OVERVIEW
            | NAV_DISPLAYS
            | NAV_SCREEN_OFF
            | NAV_TRIGGERS
            | NAV_AUTOMATION
            | NAV_APPEARANCE
            | NAV_SETTINGS
    );
    let in_body = GetParent(h).ok() == Some(p.body.get());
    let glass = p.backdrop_ready.get();
    let on_glass = glass && (caption || is_nav);
    if !in_body && !glass {
        FillRect(
            dc,
            &r,
            if caption || is_nav {
                p.background.get()
            } else if fluent {
                p.layer_brush.get()
            } else {
                p.surface.get()
            },
        );
    }
    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    let _ = ScreenToClient(h, &mut point);
    let hot = point.x >= 0 && point.y >= 0 && point.x < r.right && point.y < r.bottom;
    let down = SendMessageW(h, BM_GETSTATE, WPARAM(0), LPARAM(0)).0 & 4 != 0;
    let enabled = IsWindowEnabled(h).as_bool();
    let color = if !enabled {
        colors.disabled
    } else {
        colors.ink
    };
    let fonts = p.fonts.borrow().clone();
    let Some(&font_body) = fonts.first() else {
        return;
    };
    let font_strong = fonts.get(3).copied().unwrap_or(font_body);
    let font_caption = fonts.get(4).copied().unwrap_or(font_body);
    if is_nav {
        let active = matches!(
            (p.page.get(), control_id),
            (Page::Overview, NAV_OVERVIEW)
                | (Page::Displays, NAV_DISPLAYS)
                | (Page::ScreenOff, NAV_SCREEN_OFF)
                | (Page::Triggers, NAV_TRIGGERS)
                | (Page::Automation, NAV_AUTOMATION)
                | (Page::Appearance, NAV_APPEARANCE)
                | (Page::Settings, NAV_SETTINGS)
        );
        if fluent {
            use crate::antialias::FluentIcon;
            // WinUI 3 NavigationViewItem: subtle translucent pill + 3dp left accent bar + Fluent icon.
            let pill_fill = if active {
                Some(if down {
                    colors.subtle_pressed
                } else {
                    colors.subtle_selected
                })
            } else if down {
                Some(colors.subtle_pressed)
            } else if hot {
                Some(colors.subtle_hover)
            } else {
                None
            };
            if on_glass {
                let tint = if colors.dark {
                    theme::rgb(255, 255, 255)
                } else {
                    theme::rgb(0, 0, 0)
                };
                let alpha = if active {
                    if down {
                        if colors.dark {
                            14
                        } else {
                            12
                        }
                    } else if colors.dark {
                        22
                    } else {
                        16
                    }
                } else if down {
                    if colors.dark {
                        12
                    } else {
                        10
                    }
                } else if hot {
                    if colors.dark {
                        16
                    } else {
                        11
                    }
                } else {
                    0
                };
                if alpha > 0 {
                    let _ = crate::antialias::shape_alpha(
                        dc,
                        r,
                        s(5) as f32,
                        Some((tint, alpha)),
                        None,
                    );
                }
            } else if let Some(fill) = pill_fill {
                let _ = crate::antialias::shape(dc, r, s(5) as f32, Some(fill), None, false);
            }
            if active {
                let ind_w = s(3).max(3);
                let ind_h = s(16).max(12);
                let ind_y = (r.bottom - ind_h) / 2;
                let _ = crate::antialias::shape(
                    dc,
                    rect(0, ind_y, ind_w, ind_h),
                    ind_w as f32 * 0.5,
                    Some(colors.accent),
                    None,
                    false,
                );
            }
            let nav_icon = match control_id {
                NAV_OVERVIEW => FluentIcon::NavOverview,
                NAV_DISPLAYS => FluentIcon::Display,
                NAV_SCREEN_OFF => FluentIcon::Moon,
                NAV_TRIGGERS => FluentIcon::Keyboard,
                NAV_AUTOMATION => FluentIcon::Automation,
                NAV_APPEARANCE => FluentIcon::Palette,
                _ => FluentIcon::Settings,
            };
            let icon_color = if active { colors.accent } else { colors.ink };
            let compact = r.right < s(84);
            let icon_size = s(16) as f32;
            let icon_cx = if compact {
                r.right as f32 * 0.5
            } else {
                s(22) as f32
            };
            let icon_cy = r.bottom as f32 * 0.5;
            let _ = crate::antialias::fluent_icon(
                dc, nav_icon, icon_cx, icon_cy, icon_size, icon_color, None,
            );
            if !compact {
                let text_left = s(42);
                p.draw_label_glass(
                    dc,
                    rect(text_left, 0, (r.right - text_left - s(8)).max(1), r.bottom),
                    &text(h),
                    if active { font_strong } else { font_body },
                    colors.ink,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
        } else {
            let fill = if active {
                colors.primary
            } else if hot {
                colors.hover
            } else {
                colors.surface
            };
            rounded(dc, r, s(6), fill, if active { fill } else { colors.border });
            let ink = if active {
                colors.primary_ink
            } else {
                colors.ink
            };
            label(
                dc,
                r,
                &text(h),
                font_body,
                ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
        return;
    }
    if matches!(
        control_id,
        CUR_AUTO
            | CUR_HIDE
            | CUR_KEEP
            | BLACK
            | DIM
            | FADE
            | READY
            | DELAY_MODE
            | CLOSE_HIDE
            | CLOSE_EXIT
            | THEME_LIGHT
            | THEME_DARK
            | THEME_SYSTEM
            | SYSTEM_THEME_LIGHT
            | SYSTEM_THEME_DARK
            | PANEL_MATERIAL_SOLID
            | PANEL_MATERIAL_ACRYLIC
            | PANEL_MATERIAL_MICA
            | PANEL_MATERIAL_MICA_ALT
            | MATERIAL_SYSTEM
            | MATERIAL_SOLID
            | TRAY_ICON_BRAND
            | TRAY_ICON_BRIGHTNESS
            | PHYSICAL_DDC_POWER_OFF
            | PHYSICAL_DDC_DPMS_OFF
            | LANGUAGE_SYSTEM
            | LANGUAGE_ZH
            | LANGUAGE_EN
            | UPDATE_CHANNEL_STABLE
            | UPDATE_CHANNEL_PREVIEW
            | ALS_SOURCE_WINDOWS
            | ALS_SOURCE_YOCTO
    ) {
        let on = SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
        let outer_r = s(if fluent { 10 } else { 9 }).max(5) as f32;
        let cx = outer_r + 0.5;
        let cy = (r.bottom as f32) * 0.5;
        if fluent {
            if on {
                // Authentic WinUI 3 RadioButton: solid Accent outer circle + contrasting inner donut dot.
                let outer_fill = if !enabled {
                    colors.disabled
                } else if down {
                    colors.primary_pressed
                } else if hot {
                    colors.primary_hover
                } else {
                    colors.primary
                };
                let hole_r = if down {
                    (outer_r * 0.34).max(2.2)
                } else if hot {
                    (outer_r * 0.52).max(3.2)
                } else {
                    (outer_r * 0.42).max(2.6)
                };
                concentric_circle(dc, cx, cy, outer_r, Some(outer_fill), None);
                concentric_circle(dc, cx, cy, hole_r, Some(colors.primary_ink), None);
            } else {
                let outer_fill = if !enabled {
                    colors.surface
                } else if down {
                    colors.pressed
                } else if hot {
                    colors.hover
                } else {
                    colors.control
                };
                let outer_border = if !enabled {
                    colors.line
                } else if hot {
                    colors.ink
                } else {
                    colors.off
                };
                concentric_circle(dc, cx, cy, outer_r, Some(outer_fill), Some(outer_border));
            }
        } else {
            let inner_r = s(4).max(2) as f32;
            concentric_circle(
                dc,
                cx,
                cy,
                outer_r,
                Some(if hot { colors.hover } else { colors.surface }),
                Some(if on { colors.accent } else { colors.off }),
            );
            if on {
                concentric_circle(dc, cx, cy, inner_r, Some(colors.accent), None);
            }
        }
        p.draw_label_glass(
            dc,
            rect(s(26), 0, r.right - s(26), r.bottom),
            &text(h),
            fonts[0],
            color,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        if matches!(control_id, SYSTEM_THEME_LIGHT | SYSTEM_THEME_DARK)
            && GetFocus() == h
            && SendMessageW(h, WM_QUERYUISTATE, WPARAM(0), LPARAM(0)).0 as u32 & UISF_HIDEFOCUS == 0
        {
            let focus = rect(s(23), r.bottom / 2 - s(11), s(43), s(23));
            let _ = DrawFocusRect(dc, &focus);
        }
    } else {
        // In WinUI 3 Fluent mode, only the primary CTA (TOGGLE) uses AccentButtonStyle;
        // PHYSICAL_POWER and HEADER_THEME_TOGGLE use elevated DefaultButtonStyle with Fluent icons.
        let primary = if fluent {
            control_id == TOGGLE
        } else {
            matches!(control_id, TOGGLE | PHYSICAL_POWER)
        };
        let fill = if caption {
            if hot {
                if control_id == CLOSE {
                    theme::rgb(0xC4, 0x2B, 0x1C)
                } else {
                    colors.caption_hover
                }
            } else {
                colors.bg
            }
        } else if primary {
            if !enabled {
                colors.surface
            } else if down {
                colors.primary_pressed
            } else if hot {
                colors.primary_hover
            } else {
                colors.primary
            }
        } else if down {
            colors.pressed
        } else if hot {
            colors.hover
        } else if fluent {
            colors.control
        } else {
            colors.surface
        };
        let capture = is_hotkey_id(control_id) && p.capturing.get() == control_id;
        // A continuous outer accent ring indicates recording, not ordinary
        // keyboard focus. Keep normal buttons/edits free of focus adornments.
        if capture {
            let _ = crate::antialias::shape(
                dc,
                r,
                s(5) as f32,
                Some(colors.accent),
                Some(colors.accent),
                false,
            );
        }
        let mut face = r;
        if capture {
            let _ = InflateRect(&mut face, -s(2), -s(2));
        }
        if caption {
            if on_glass {
                if hot {
                    if control_id == CLOSE {
                        let _ = crate::antialias::shape_alpha(
                            dc,
                            face,
                            0.0,
                            Some((theme::rgb(0xC4, 0x2B, 0x1C), 255)),
                            None,
                        );
                    } else {
                        let tint = if colors.dark {
                            theme::rgb(255, 255, 255)
                        } else {
                            theme::rgb(0, 0, 0)
                        };
                        let _ = crate::antialias::shape_alpha(
                            dc,
                            face,
                            0.0,
                            Some((tint, if colors.dark { 22 } else { 14 })),
                            None,
                        );
                    }
                }
            } else if fill != colors.bg {
                let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
                SetDCBrushColor(dc, fill);
                FillRect(dc, &face, brush);
            }
        } else if fluent && !capture {
            let radius = s(5) as f32;
            if primary && enabled {
                if !crate::antialias::shape(dc, face, radius, Some(fill), Some(fill), false) {
                    rounded(dc, face, s(10), fill, fill);
                }
            } else if !crate::antialias::elevated_rounded_rect(
                dc,
                face,
                radius,
                fill,
                if enabled { colors.border } else { colors.line },
                if enabled && !down {
                    colors.border_elevation
                } else {
                    colors.border
                },
                colors.dark,
            ) {
                rounded(dc, face, s(8), fill, colors.border);
            }
        } else {
            rounded(
                dc,
                face,
                if capture { s(6) } else { s(8) },
                fill,
                if (primary && enabled) || capture {
                    fill
                } else {
                    colors.border
                },
            );
        }
        let ink = if primary {
            if enabled {
                colors.primary_ink
            } else {
                colors.disabled
            }
        } else if caption && control_id == CLOSE && hot {
            COLORREF(0xFFFFFF)
        } else {
            color
        };
        let leading_icon = if control_id == HEADER_THEME_TOGGLE {
            Some(if colors.dark {
                crate::antialias::FluentIcon::Sun
            } else {
                crate::antialias::FluentIcon::Moon
            })
        } else if fluent && control_id == PHYSICAL_POWER {
            Some(crate::antialias::FluentIcon::Power)
        } else if fluent && control_id == TOGGLE {
            Some(crate::antialias::FluentIcon::Moon)
        } else {
            None
        };
        if let Some(icon_kind) = leading_icon {
            let caption_text = text(h);
            let icon_size = s(15) as f32;
            let gap = s(6);
            let wide_text: Vec<u16> = caption_text.encode_utf16().collect();
            let old_font = SelectObject(dc, font_body);
            let mut text_size = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &wide_text, &mut text_size);
            SelectObject(dc, old_font);
            let total_w = (icon_size.round() as i32 + gap + text_size.cx).min(r.right - s(12));
            let start_x = ((r.right - total_w) / 2).max(s(8));
            let icon_cx = start_x as f32 + icon_size * 0.5;
            let icon_cy = (r.bottom as f32) * 0.5;
            let _ = crate::antialias::fluent_icon(
                dc, icon_kind, icon_cx, icon_cy, icon_size, ink, None,
            );
            let text_left = start_x + icon_size.round() as i32 + gap;
            p.draw_label_glass(
                dc,
                rect(text_left, 0, (r.right - text_left - s(6)).max(1), r.bottom),
                &caption_text,
                font_body,
                ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else if matches!(control_id, MINIMIZE | MAXIMIZE | CLOSE) {
            use crate::antialias::FluentIcon;
            let kind = match control_id {
                MINIMIZE => FluentIcon::CaptionMinimize,
                MAXIMIZE => {
                    if IsZoomed(p.root.get()).as_bool() {
                        FluentIcon::CaptionRestore
                    } else {
                        FluentIcon::CaptionMaximize
                    }
                }
                _ => FluentIcon::CaptionClose,
            };
            let _ = crate::antialias::fluent_icon(
                dc,
                kind,
                r.right as f32 * 0.5,
                r.bottom as f32 * 0.5,
                s(14) as f32,
                ink,
                None,
            );
        } else {
            p.draw_label_glass(
                dc,
                r,
                &text(h),
                if caption { font_caption } else { font_body },
                ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }
}
unsafe fn custom_draw(p: &Panel, l: LPARAM) -> Option<LRESULT> {
    if l.0 == 0 {
        return None;
    }
    let notification = &*(l.0 as *const NMHDR);
    if notification.code != NM_CUSTOMDRAW {
        return None;
    }
    let id = GetDlgCtrlID(notification.hwndFrom);
    if p.control(id) != notification.hwndFrom {
        return None;
    }
    let draw = &*(l.0 as *const NMCUSTOMDRAW);
    if draw.dwDrawStage == CDDS_PREPAINT || draw.dwDrawStage == CDDS_PREERASE {
        // Native controls still own interaction/state, but never publish their
        // themed bitmap independently of the retained root scene.
        p.invalidate_window(notification.hwndFrom);
        Some(LRESULT(CDRF_SKIPDEFAULT as isize))
    } else {
        Some(LRESULT(CDRF_DODEFAULT as isize))
    }
}
unsafe extern "system" fn widget_proc(
    h: HWND,
    m: u32,
    wparam: WPARAM,
    l: LPARAM,
    id: usize,
    root: usize,
) -> LRESULT {
    if m == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(h, Some(widget_proc), id);
        return DefSubclassProc(h, m, wparam, l);
    }
    let Some(p) = data(HWND(root as *mut _)) else {
        return DefSubclassProc(h, m, wparam, l);
    };
    let control_id = GetDlgCtrlID(h);
    let edit = edit_control(control_id);
    let visible = IsWindowVisible(h).as_bool();
    if (!edit || !p.edit_uses_native_paint(h)) && m == WM_PAINT {
        validate_surface(p, h);
        return LRESULT(0);
    }
    if (!edit || !p.edit_uses_native_paint(h)) && m == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if !edit && m == WM_PRINTCLIENT {
        return LRESULT(0);
    }
    if (!edit || !p.edit_uses_native_paint(h)) && m == WM_UPDATEUISTATE {
        let result = DefWindowProcW(h, m, wparam, l);
        if visible {
            p.invalidate_window(h);
        }
        return result;
    }
    if edit && m == WM_ERASEBKGND {
        let dc = HDC(wparam.0 as *mut _);
        if !dc.0.is_null() {
            let mut client = RECT::default();
            if GetClientRect(h, &mut client).is_ok() {
                FillRect(
                    dc,
                    &client,
                    if p.is_fluent() {
                        p.control_brush.get()
                    } else {
                        p.surface.get()
                    },
                );
            }
        }
        return LRESULT(1);
    }
    if edit && m == WM_SETFOCUS {
        let result = DefSubclassProc(h, m, wparam, l);
        let _ = InvalidateRect(h, None, true);
        p.invalidate_window(h);
        return result;
    }
    if !edit && m == WM_SETTEXT {
        // BUTTON/STATIC WM_SETTEXT can erase through GetDC before custom draw.
        // The base window stores the caption; presentation belongs to the root.
        let result = DefWindowProcW(h, m, wparam, l);
        if visible {
            p.invalidate_window(h);
        }
        return result;
    }
    if edit && !p.edit_uses_native_paint(h) && m == WM_SETTEXT {
        if !visible {
            return DefSubclassProc(h, m, wparam, l);
        }
        // Silence native EDIT direct GetDC repaints when updating brightness
        // percentages from tray drags while unfocused; root paints atomically.
        SendMessageW(h, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        let result = DefSubclassProc(h, m, wparam, l);
        SendMessageW(h, WM_SETREDRAW, WPARAM(1), LPARAM(0));
        p.invalidate_window(h);
        return result;
    }
    if is_hotkey_id(control_id) && m == WM_KILLFOCUS && p.capturing.get() == control_id {
        if p.capture_focus_pending.replace(false) {
            return DefSubclassProc(h, m, wparam, l);
        }
        let _ = PostMessageW(
            p.owner,
            app::WM_CANCEL_CAPTURE,
            WPARAM(control_id as usize),
            LPARAM(0),
        );
    }
    if m == WM_MOUSEWHEEL {
        // Settings pages scroll under the pointer; a focused native trackbar
        // must not consume wheel input and silently change the saved delay.
        return SendMessageW(p.body.get(), m, wparam, l);
    }
    if m == WM_KEYDOWN
        && !edit
        && control_id != SLIDER
        && !brightness_slider(control_id)
        && [VK_PRIOR.0, VK_NEXT.0, VK_HOME.0, VK_END.0].contains(&(wparam.0 as u16))
    {
        return SendMessageW(p.body.get(), m, wparam, l);
    }
    if m == WM_NCHITTEST {
        let code = SendMessageW(p.root.get(), m, wparam, l).0;
        if (HTLEFT as isize..=HTBOTTOMRIGHT as isize).contains(&code) {
            return LRESULT(HTTRANSPARENT as isize);
        }
    }
    if control_id == SLIDER || brightness_slider(control_id) {
        if m == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if m == WM_MOUSEMOVE {
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                ..Default::default()
            };
            let _ = TrackMouseEvent(&mut tracking);
        }
        if m == WM_LBUTTONDOWN && set_slider_from_channel_click(h, l) {
            let _ = SetFocus(h);
            let parent = GetParent(h).unwrap_or_default();
            if !parent.0.is_null() {
                let _ = PostMessageW(
                    parent,
                    WM_HSCROLL,
                    WPARAM(TB_ENDTRACK),
                    LPARAM(h.0 as isize),
                );
            }
            p.invalidate_window(h);
            return LRESULT(0);
        }
        let result = DefSubclassProc(h, m, wparam, l);
        if visible
            && matches!(
                m,
                TBM_SETPOS
                    | WM_SETFOCUS
                    | WM_KILLFOCUS
                    | WM_MOUSEMOVE
                    | WM_MOUSELEAVE
                    | WM_LBUTTONDOWN
                    | WM_LBUTTONUP
                    | WM_KEYDOWN
                    | WM_KEYUP
                    | WM_ENABLE
            )
        {
            p.invalidate_window(h);
        }
        return result;
    }
    let s = |v| p.scale(v);
    if edit && m == WM_NCCALCSIZE {
        let area = if wparam.0 != 0 {
            &mut (*(l.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0]
        } else {
            &mut *(l.0 as *mut RECT)
        };
        let total_h = area.bottom - area.top;
        let pad_x = s(8);
        let text_h = p
            .fonts
            .borrow()
            .first()
            .copied()
            .and_then(|f| {
                let dc = CreateCompatibleDC(None);
                if dc.0.is_null() {
                    return None;
                }
                let prev = SelectObject(dc, f);
                let mut tm = TEXTMETRICW::default();
                let ok = GetTextMetricsW(dc, &mut tm).as_bool();
                SelectObject(dc, prev);
                let _ = DeleteDC(dc);
                (ok && tm.tmHeight > 0).then_some(tm.tmHeight)
            })
            .unwrap_or_else(|| s(18));
        let pad_top = ((total_h - text_h) / 2).max(s(4));
        let pad_bottom = (total_h - text_h - pad_top).max(s(4));
        if total_h > pad_top + pad_bottom + 2 && area.right - area.left > pad_x * 2 + 2 {
            area.left += pad_x;
            area.right -= pad_x;
            area.top += pad_top;
            area.bottom -= pad_bottom;
        }
        return LRESULT(0);
    }
    if m == WM_NCPAINT {
        p.invalidate_window(h);
        return LRESULT(0);
    }
    if m == WM_MOUSEMOVE {
        let mut tracking = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: h,
            ..Default::default()
        };
        let _ = TrackMouseEvent(&mut tracking);
    }
    let result = DefSubclassProc(h, m, wparam, l);
    if visible
        && matches!(
            m,
            WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_SETTEXT
                | WM_UPDATEUISTATE
                | BM_SETSTATE
                | BM_SETSTYLE
                | WM_MOUSEMOVE
                | WM_MOUSELEAVE
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_KEYDOWN
                | WM_KEYUP
                | BM_SETCHECK
                | WM_ENABLE
        )
    {
        p.invalidate_window(h);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{
        control, create_with_show, display_control, set_display_readings, set_page,
        trackbar_click_value, DisplayReading, Page, DELAY,
    };
    use crate::win::{rect, set_text, text};
    use sog::config::Config;
    use std::mem::size_of;
    use windows::Win32::{
        Foundation::HWND,
        UI::{
            Controls::{InitCommonControlsEx, ICC_BAR_CLASSES, INITCOMMONCONTROLSEX},
            WindowsAndMessaging::{DestroyWindow, GetWindowLongW, GWL_STYLE, WS_VISIBLE},
        },
    };

    #[test]
    fn channel_click_maps_endpoints_and_midpoint() {
        assert_eq!(
            trackbar_click_value(10, rect(10, 0, 160, 8), rect(90, 0, 20, 20), 0, 100),
            Some(0)
        );
        assert_eq!(
            trackbar_click_value(90, rect(10, 0, 160, 8), rect(-100, 0, 20, 20), 0, 100),
            Some(50)
        );
        assert_eq!(
            trackbar_click_value(170, rect(10, 0, 160, 8), rect(90, 0, 20, 20), 0, 100),
            Some(100)
        );
        assert_eq!(
            trackbar_click_value(-20, rect(10, 0, 160, 8), rect(90, 0, 20, 20), 0, 100),
            Some(0)
        );
        assert_eq!(
            trackbar_click_value(220, rect(10, 0, 160, 8), rect(90, 0, 20, 20), 0, 100),
            Some(100)
        );
    }

    #[test]
    fn channel_click_is_monotonic_for_non_default_ranges() {
        let values: Vec<_> = (0..=10)
            .map(|step| {
                trackbar_click_value(
                    17 + step * 13,
                    rect(17, 0, 130, 8),
                    rect(-100, 0, 20, 20),
                    20,
                    80,
                )
            })
            .collect();
        assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(values.first().copied(), Some(Some(20)));
        assert_eq!(values.last().copied(), Some(Some(80)));
    }

    #[test]
    fn hidden_edit_wm_settext_does_not_flip_ws_visible() {
        struct WindowGuard(HWND);
        impl Drop for WindowGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }

        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            assert!(InitCommonControlsEx(&icc).as_bool());

            let panel_hwnd =
                create_with_show(HWND::default(), &Config::default(), true, false, false)
                    .expect("create hidden test panel");
            let _guard = WindowGuard(panel_hwnd);

            set_page(panel_hwnd, Page::Automation);
            let readings = vec![DisplayReading {
                name: "Test Display".into(),
                detail: "DDC/CI".into(),
                device_id: Some("sim-external".into()),
                percent: Some(50),
            }];
            set_display_readings(panel_hwnd, readings.clone(), "", true);

            let (slider_id, edit_id) = display_control(0);
            let slider = control(panel_hwnd, slider_id);
            let edit = control(panel_hwnd, edit_id);
            assert!(!slider.0.is_null());
            assert!(!edit.0.is_null());
            assert_eq!(
                GetWindowLongW(slider, GWL_STYLE) as u32 & WS_VISIBLE.0,
                0,
                "display slider created on inactive page must stay hidden"
            );
            assert_eq!(
                GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VISIBLE.0,
                0,
                "display edit created on inactive page must stay hidden"
            );
            assert_eq!(text(edit), "50");

            // Background brightness update while on Automation updates text without showing the EDIT.
            let mut updated = readings;
            updated[0].percent = Some(88);
            set_display_readings(panel_hwnd, updated, "", true);
            assert_eq!(text(edit), "88");
            assert_eq!(
                GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VISIBLE.0,
                0,
                "WM_SETTEXT on hidden display EDIT must not set WS_VISIBLE"
            );

            // Updating another hidden page's EDIT also preserves hidden visibility.
            let delay_edit = control(panel_hwnd, DELAY);
            assert_eq!(
                GetWindowLongW(delay_edit, GWL_STYLE) as u32 & WS_VISIBLE.0,
                0
            );
            set_text(delay_edit, "250");
            assert_eq!(text(delay_edit), "250");
            assert_eq!(
                GetWindowLongW(delay_edit, GWL_STYLE) as u32 & WS_VISIBLE.0,
                0,
                "WM_SETTEXT on hidden DELAY EDIT must not set WS_VISIBLE"
            );

            // Switching to Overview reveals the display controls with their updated value.
            set_page(panel_hwnd, Page::Overview);
            assert_ne!(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
            assert_eq!(text(edit), "88");

            // Switching back to Automation hides the edit again and subsequent updates stay hidden.
            set_page(panel_hwnd, Page::Automation);
            assert_eq!(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
            set_text(edit, "64");
            assert_eq!(text(edit), "64");
            assert_eq!(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
        }
    }

    #[test]
    fn plan_a_six_plus_one_pages_and_conditional_disclosure_work_cleanly() {
        use super::*;
        struct WindowGuard(HWND);
        impl Drop for WindowGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }

        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            assert!(InitCommonControlsEx(&icc).as_bool());

            let mut cfg = Config::default();
            let panel_hwnd = create_with_show(HWND::default(), &cfg, true, false, false)
                .expect("create hidden test panel");
            let _guard = WindowGuard(panel_hwnd);

            let is_vis = |id: i32| {
                let h = control(panel_hwnd, id);
                !h.0.is_null() && (GetWindowLongW(h, GWL_STYLE) as u32 & WS_VISIBLE.0) != 0
            };

            set_page(panel_hwnd, Page::ScreenOff);
            assert_eq!(page_title(panel_hwnd), Some("screen_off"));
            assert!(is_vis(SCREENS));
            assert!(is_vis(PHYSICAL_SCREENS));
            assert!(is_vis(BLACK));
            assert!(!is_vis(DELAY), "DELAY stays folded in Ready restore mode");

            cfg.restore_mode = RestoreMode::Delay;
            sync(panel_hwnd, &cfg, false);
            assert!(is_vis(DELAY), "DELAY reveals when switching to Fixed Delay");

            set_page(panel_hwnd, Page::Automation);
            assert!(is_vis(ALS_ENABLED));
            assert!(!is_vis(ALS_POLL_SECS));
            assert!(!is_vis(DARK_TIME));
            assert!(!is_vis(IDLE_SECONDS));

            cfg.ambient_light.enabled = true;
            cfg.schedule_enabled = true;
            cfg.idle.enabled = true;
            sync(panel_hwnd, &cfg, false);
            assert!(is_vis(ALS_POLL_SECS));
            assert!(is_vis(DARK_TIME));
            assert!(is_vis(IDLE_SECONDS));

            set_page(panel_hwnd, Page::Appearance);
            assert_eq!(page_title(panel_hwnd), Some("appearance"));
            assert!(is_vis(THEME_SYSTEM));
            assert!(is_vis(TRAY_INLINE_CONTROLS));
            assert!(is_vis(BRIGHTNESS_OSD));
            assert!(is_vis(TRAY_WHEEL));
            assert!(!is_vis(TRAY_WHEEL_STEP));

            cfg.tray_wheel_enabled = true;
            sync(panel_hwnd, &cfg, false);
            assert!(is_vis(TRAY_WHEEL_STEP));

            set_page(panel_hwnd, Page::Settings);
            assert!(is_vis(UDP_ENABLED));
            assert!(!is_vis(UDP_PORT));
            cfg.udp_server.enabled = true;
            sync(panel_hwnd, &cfg, false);
            assert!(is_vis(UDP_PORT));

            set_page(panel_hwnd, Page::Displays);
            assert!(is_vis(HDR_AUTO_SDR));
            assert!(is_vis(GAMMA_DIM_ENABLED));
            assert!(!is_vis(GAMMA_DIM_PERCENT));
            cfg.gamma_dim.enabled = true;
            sync(panel_hwnd, &cfg, false);
            assert!(is_vis(GAMMA_DIM_PERCENT));

            set_page(panel_hwnd, Page::Triggers);
            assert_eq!(text(control(panel_hwnd, HOTKEY)), "Ctrl + Alt + S");
            assert_eq!(text(control(panel_hwnd, PHYSICAL_HOTKEY)), "Ctrl + Alt + D");
            assert_eq!(
                SendMessageW(
                    control(panel_hwnd, HOTKEY_DOUBLE),
                    BM_GETCHECK,
                    WPARAM(0),
                    LPARAM(0),
                )
                .0,
                1
            );
            assert_eq!(
                SendMessageW(
                    control(panel_hwnd, PHYSICAL_DOUBLE),
                    BM_GETCHECK,
                    WPARAM(0),
                    LPARAM(0),
                )
                .0,
                1
            );
        }
    }

    #[test]
    fn glass_theme_text_never_bleeds_past_clip_rect_with_viewport_offset() {
        use super::*;
        unsafe {
            let w = 160i32;
            let h = 80i32;
            let clip_top = 12i32;
            let clip_bottom = 42i32;
            let screen_dc = GetDC(HWND::default());
            let dc = CreateCompatibleDC(screen_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            assert!(!dc.0.is_null());

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let bytes = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (w * h * 4) as usize);
            bytes.fill(0);
            let old_bmp = SelectObject(dc, bmp);

            let htheme = OpenThemeData(HWND::default(), w!("Window"));
            let f = font(18, 600);
            if !htheme.is_invalid() {
                let saved = SaveDC(dc);
                IntersectClipRect(dc, 0, clip_top, w, clip_bottom);
                let _ = OffsetViewportOrgEx(dc, 0, clip_top, None);

                let utf16: Vec<u16> = "空闲压暗".encode_utf16().collect();
                // Straddle bottom clip edge (body y = 20..48 -> root y = 32..60, crossing 42).
                assert!(draw_theme_text_clipped(
                    htheme,
                    dc,
                    rect(8, 20, 140, 28),
                    &utf16,
                    f,
                    theme::rgb(32, 32, 32),
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                ));
                // Straddle top clip edge (body y = -16..12 -> root y = -4..24, crossing 12).
                assert!(draw_theme_text_clipped(
                    htheme,
                    dc,
                    rect(8, -16, 140, 28),
                    &utf16,
                    f,
                    theme::rgb(32, 32, 32),
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                ));

                let _ = RestoreDC(dc, saved);
                let _ = CloseThemeData(htheme);

                let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), (w * h) as usize);
                let mut inside_non_zero = 0usize;
                let mut outside_non_zero = 0usize;
                for y in 0..h {
                    for x in 0..w {
                        let px = pixels[(y * w + x) as usize];
                        if px != 0 {
                            if (clip_top..clip_bottom).contains(&y) {
                                inside_non_zero += 1;
                            } else {
                                outside_non_zero += 1;
                            }
                        }
                    }
                }
                assert!(
                    inside_non_zero > 0,
                    "clipped glass text should still render pixels inside viewport"
                );
                assert_eq!(
                    outside_non_zero, 0,
                    "clipped glass text must never bleed pixels outside clip rect"
                );
            }

            let _ = DeleteObject(f);
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
        }
    }
}
