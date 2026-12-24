use crate::{app, theme, win::*};
#[path = "tray_icon.rs"]
mod tray_icon;
use sog::{
    brightness::{BrightnessAction, BrightnessCommand, BrightnessWrite},
    config::{same_brightness_display, Config, InterfaceStyle, Theme, TrayMaterial},
    i18n::{self, t, tr, Locale},
    preset::BrightnessPreset,
};
use std::time::{Duration, Instant};
pub(crate) use tray_icon::notification_icon;
use windows::{
    core::{w, GUID, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::Threading::GetCurrentThreadId,
        UI::{
            Controls::*,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                EnableWindow, GetActiveWindow, GetCapture, GetDoubleClickTime, GetFocus,
                GetKeyState, IsWindowEnabled, SetFocus, TrackMouseEvent, TME_LEAVE,
                TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
            },
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
};

const LINK: i32 = 3;
pub const TOGGLE: i32 = 4;
pub const PHYSICAL: i32 = 5;
pub const SETTINGS: i32 = 6;
pub const PRESETS: i32 = 7;
pub const SYSTEM_THEME: i32 = 8;
pub const SECOND_PRESET: i32 = 9;
pub const THIRD_PRESET: i32 = 10;
pub const FOURTH_PRESET: i32 = 11;
pub const AUTOMATION: i32 = 12;
pub const VCP_PANEL: i32 = 13;
pub const SDR_PANEL: i32 = 14;
pub const GAMMA_TOGGLE: i32 = 15;
pub const HDR_TOGGLE: i32 = 16;
const DETAIL_BACK: i32 = 20;
const DETAIL_OPEN_FULL: i32 = 21;
const DETAIL_CONTRAST: i32 = 22;
const DETAIL_VOLUME: i32 = 23;
const DETAIL_INPUT_BASE: i32 = 24;
const DETAIL_INPUT_COUNT: usize = 6;
const DETAIL_HDR: i32 = 30;
const DETAIL_SDR: i32 = 31;
const DETAIL_REFRESH: i32 = 32;
const DETAIL_RECOVER: i32 = 33;
const PRESET_ACTIONS: usize = 5;
const NAMED_PRESET_ACTIONS: usize = 4;
const INLINE_ACTIONS: [(i32, &str); 4] = [
    (VCP_PANEL, "高级属性"),
    (SDR_PANEL, "SDR"),
    (HDR_TOGGLE, "HDR"),
    (GAMMA_TOGGLE, "极暗"),
];
const INLINE_ROW: i32 = 42;
const ACTIONS: [(i32, &str); 9] = [
    (AUTOMATION, "自动化"),
    (PRESETS, ""),
    (SECOND_PRESET, ""),
    (THIRD_PRESET, ""),
    (FOURTH_PRESET, ""),
    (TOGGLE, "模拟熄屏"),
    (PHYSICAL, "物理熄屏"),
    (SYSTEM_THEME, "深色模式"),
    (SETTINGS, "设置"),
];
const SLIDER_BASE: i32 = 100;
const DETAIL_BASE: i32 = 300;
const WIDTH: i32 = 380;
const MIN_WIDTH: i32 = 304;
// Reserve a separate status baseline so long write messages cannot collide
// with the title on dark mode or at non-96 DPI scales.
const TITLE_TOP: i32 = 2;
const TITLE_HEIGHT: i32 = 24;
const STATUS_TOP: i32 = 28;
const STATUS_HEIGHT: i32 = 18;
const TOP: i32 = 53;
const DISPLAY_PANEL_TOP: i32 = 50;
const ROW: i32 = 54;
const FOOTER: i32 = 61;
const PRESET_ROW: i32 = 50;
const WORK_MARGIN: i32 = 6;
const ANCHOR_GAP: i32 = 8;
const STATUS_RESERVE_RIGHT: i32 = 100;
const TBM_GETPOS: u32 = WM_USER;
const TBM_GETRANGEMAX: u32 = WM_USER + 2;
const TBM_SETPOS: u32 = WM_USER + 5;
const TBM_SETRANGE: u32 = WM_USER + 6;
const TB_THUMBPOSITION: usize = 4;
const TB_THUMBTRACK: usize = 5;
const TB_ENDTRACK: usize = 8;
const WM_KEYBOARD_DISMISS: u32 = WM_APP + 1;
const WM_CHECK_ACTIVATION: u32 = WM_APP + 2;
const WM_DETAIL_BACK: u32 = WM_APP + 3;
const TIMER_OPEN: usize = 1;
const TIMER_CHECK_ACTIVATION: usize = 2;
const TIMER_ARMED_INPUT: usize = 3;
const ACTIVATION_SETTLE_MS: u32 = 32;
const OPEN_DURATION: Duration = Duration::from_millis(220);
const OPEN_FADE_DURATION: Duration = Duration::from_millis(135);
const OPEN_TRAVEL_DIP: i32 = 26;
const OPEN_TICK_MS: u32 = 10;
const INPUT_ARM_TIMEOUT: Duration = Duration::from_secs(5);

struct Row {
    display: Display,
    slider: HWND,
    detail_btn: HWND,
}

#[derive(Clone)]
pub(crate) struct Display {
    pub id: String,
    pub name: String,
    pub channel: String,
    pub percent: u32,
    pub can_vcp: bool,
    pub hdr_supported: bool,
    pub hdr_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VcpSliderState {
    pub code: u8,
    pub current: u32,
    pub maximum: u32,
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InputSourceState {
    pub current: Option<u32>,
    pub options: Vec<(u32, String)>,
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MonitorDetailState {
    pub device_id: String,
    pub display_name: String,
    pub channel: String,
    pub loading: bool,
    pub busy: bool,
    pub can_vcp: bool,
    pub hdr_supported: bool,
    pub hdr_enabled: bool,
    pub hdr_pending: bool,
    pub contrast: Option<VcpSliderState>,
    pub volume: Option<VcpSliderState>,
    pub input_source: Option<InputSourceState>,
    pub pending_recovery: bool,
    pub status: String,
}

enum PopupView {
    Main,
    Detail {
        state: MonitorDetailState,
        armed_input: Option<(u32, Instant)>,
        scroll: i32,
    },
}

#[derive(Default, Clone, Copy)]
struct DetailControls {
    back: HWND,
    open_full: HWND,
    contrast: HWND,
    volume: HWND,
    inputs: [HWND; DETAIL_INPUT_COUNT],
    hdr: HWND,
    sdr: HWND,
    refresh: HWND,
    recover: HWND,
}

impl DetailControls {
    fn all(self) -> [HWND; 14] {
        [
            self.back,
            self.open_full,
            self.contrast,
            self.volume,
            self.inputs[0],
            self.inputs[1],
            self.inputs[2],
            self.inputs[3],
            self.inputs[4],
            self.inputs[5],
            self.hdr,
            self.sdr,
            self.refresh,
            self.recover,
        ]
    }

    fn with_ids(self) -> [(i32, HWND); 14] {
        [
            (DETAIL_BACK, self.back),
            (DETAIL_OPEN_FULL, self.open_full),
            (DETAIL_CONTRAST, self.contrast),
            (DETAIL_VOLUME, self.volume),
            (DETAIL_INPUT_BASE, self.inputs[0]),
            (DETAIL_INPUT_BASE + 1, self.inputs[1]),
            (DETAIL_INPUT_BASE + 2, self.inputs[2]),
            (DETAIL_INPUT_BASE + 3, self.inputs[3]),
            (DETAIL_INPUT_BASE + 4, self.inputs[4]),
            (DETAIL_INPUT_BASE + 5, self.inputs[5]),
            (DETAIL_HDR, self.hdr),
            (DETAIL_SDR, self.sdr),
            (DETAIL_REFRESH, self.refresh),
            (DETAIL_RECOVER, self.recover),
        ]
    }
}

fn is_slider_ctrl(id: i32) -> bool {
    (SLIDER_BASE..DETAIL_BASE).contains(&id) || matches!(id, DETAIL_CONTRAST | DETAIL_VOLUME)
}

fn active_tile_state(
    id: i32,
    automation_enabled: bool,
    gamma_dim_enabled: bool,
    hdr_enabled: bool,
    detail: Option<&MonitorDetailState>,
) -> bool {
    match id {
        AUTOMATION => automation_enabled,
        GAMMA_TOGGLE => gamma_dim_enabled,
        HDR_TOGGLE => hdr_enabled,
        DETAIL_HDR => detail.is_some_and(|state| state.hdr_enabled),
        id if (DETAIL_INPUT_BASE..DETAIL_INPUT_BASE + DETAIL_INPUT_COUNT as i32).contains(&id) => {
            let idx = (id - DETAIL_INPUT_BASE) as usize;
            detail.is_some_and(|state| {
                state.input_source.as_ref().is_some_and(|input| {
                    input
                        .options
                        .get(idx)
                        .is_some_and(|(code, _)| input.current == Some(*code))
                })
            })
        }
        _ => false,
    }
}

fn active_footer_state(id: i32, simulated_dark: bool, windows_dark: bool) -> bool {
    match id {
        TOGGLE => simulated_dark,
        SYSTEM_THEME => windows_dark,
        _ => false,
    }
}

fn same_detail_device(a: &str, b: &str) -> bool {
    fn strip(id: &str) -> &str {
        if let Some((prefix, rest)) = id.split_once(':') {
            if prefix.eq_ignore_ascii_case("ddc") || prefix.eq_ignore_ascii_case("hdr") {
                return rest;
            }
        }
        id
    }
    let a = strip(a);
    let b = strip(b);
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

impl Display {
    fn confirm(&mut self, writes: &[BrightnessWrite]) {
        if let Some(percent) = writes
            .iter()
            .find(|write| write.confirmed && same_brightness_display(&self.id, &write.device_id))
            .and_then(|write| write.confirmed_percent)
        {
            self.percent = percent;
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Contents {
    pub displays: Vec<Display>,
    pub message: String,
}

pub(crate) struct Opening<'a> {
    pub contents: &'a Contents,
    pub presets: &'a [BrightnessPreset],
    pub automation_enabled: bool,
    pub inline_controls: bool,
    pub gamma_dim_enabled: bool,
    pub hdr_supported: bool,
    pub hdr_enabled: bool,
    pub hdr_pending: bool,
    pub simulated_dark: bool,
    pub windows_dark: bool,
    pub theme_pending: bool,
    pub wheel_step: u32,
    pub wheel_reverse: bool,
}

impl Contents {
    pub fn confirm(&mut self, writes: &[BrightnessWrite]) {
        for display in &mut self.displays {
            display.confirm(writes);
        }
    }
}
struct Popup {
    owner: HWND,
    guid: GUID,
    link: HWND,
    buttons: [HWND; ACTIONS.len()],
    inline_buttons: [HWND; INLINE_ACTIONS.len()],
    detail_controls: DetailControls,
    view: PopupView,
    presets: Vec<(String, String)>,
    rows: Vec<Row>,
    first: usize,
    visible: usize,
    colors: theme::Palette,
    bg_brush: HBRUSH,
    fonts: [HFONT; 2],
    monitor: RECT,
    area: RECT,
    anchor: RECT,
    dpi: u32,
    backdrop_inset: i32,
    message: String,
    brightness_message: String,
    theme_message: String,
    automation_enabled: bool,
    inline_controls: bool,
    gamma_dim_enabled: bool,
    hdr_supported: bool,
    hdr_enabled: bool,
    hdr_pending: bool,
    simulated_dark: bool,
    windows_dark: bool,
    theme_pending: bool,
    wheel_step: u32,
    wheel_reverse: bool,
    restore_window: HWND,
    restore_focus: HWND,
    placed: Option<Placement>,
    open_started: Option<Instant>,
    hot_control: Option<HWND>,
    buffered: bool,
    test_mode: bool,
}
const NARROW_WIDTH: i32 = 340;

fn inline_action_label(id: i32, hdr_pending: bool, narrow: bool, locale: Locale) -> &'static str {
    match id {
        VCP_PANEL => tr(
            locale,
            "高级属性",
            if narrow { "Props" } else { "Advanced" },
        ),
        SDR_PANEL => "SDR",
        HDR_TOGGLE => {
            if hdr_pending {
                "HDR…"
            } else {
                "HDR"
            }
        }
        GAMMA_TOGGLE => tr(locale, "极暗", if narrow { "Dim+" } else { "Ultra Dim" }),
        _ => "",
    }
}

fn theme_action_label(pending: bool, narrow: bool, locale: Locale) -> &'static str {
    if pending {
        tr(
            locale,
            "切换中…",
            if narrow { "Wait…" } else { "Switching…" },
        )
    } else {
        tr(
            locale,
            "深色模式",
            if narrow { "Dark" } else { "Dark mode" },
        )
    }
}

impl Popup {
    fn is_narrow(&self) -> bool {
        self.placed.is_some_and(|place| {
            place.bounds.right - place.bounds.left < pixels(NARROW_WIDTH, self.dpi)
        })
    }

    fn automation_button_text(&self) -> &'static str {
        t("自动化", "Auto")
    }

    fn gamma_button_text(&self) -> &'static str {
        inline_action_label(
            GAMMA_TOGGLE,
            self.hdr_pending,
            self.is_narrow(),
            i18n::current(),
        )
    }

    fn hdr_button_text(&self) -> &'static str {
        inline_action_label(
            HDR_TOGGLE,
            self.hdr_pending,
            self.is_narrow(),
            i18n::current(),
        )
    }

    fn inline_action_text(&self, id: i32, fallback: &'static str) -> &'static str {
        let text = inline_action_label(id, self.hdr_pending, self.is_narrow(), i18n::current());
        if text.is_empty() {
            fallback
        } else {
            text
        }
    }

    fn theme_button_text(&self) -> &'static str {
        theme_action_label(self.theme_pending, self.is_narrow(), i18n::current())
    }

    fn action_text(&self, id: i32, fallback: &'static str) -> &'static str {
        match id {
            AUTOMATION => self.automation_button_text(),
            SYSTEM_THEME => self.theme_button_text(),
            TOGGLE => t("模拟熄屏", "Dim"),
            PHYSICAL => t("物理熄屏", "Power off"),
            SETTINGS => t("设置", "Settings"),
            _ => fallback,
        }
    }

    fn is_active_toggle_tile(&self, id: i32) -> bool {
        let detail = match &self.view {
            PopupView::Detail { state, .. } => Some(state),
            PopupView::Main => None,
        };
        active_tile_state(
            id,
            self.automation_enabled,
            self.gamma_dim_enabled,
            self.hdr_enabled,
            detail,
        )
    }

    fn is_armed_input_pill(&self, id: i32) -> bool {
        if !(DETAIL_INPUT_BASE..DETAIL_INPUT_BASE + DETAIL_INPUT_COUNT as i32).contains(&id) {
            return false;
        }
        let idx = (id - DETAIL_INPUT_BASE) as usize;
        matches!(
            &self.view,
            PopupView::Detail {
                state,
                armed_input: Some((armed_code, at)),
                ..
            } if at.elapsed() <= INPUT_ARM_TIMEOUT
                && state
                    .input_source
                    .as_ref()
                    .and_then(|input| input.options.get(idx))
                    .is_some_and(|(code, _)| *code == *armed_code)
        )
    }

    fn is_active_footer_button(&self, id: i32) -> bool {
        active_footer_state(id, self.simulated_dark, self.windows_dark)
    }
}
impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.bg_brush);
            for font in self.fonts {
                let _ = DeleteObject(font);
            }
            if self.buffered {
                let _ = BufferedPaintUnInit();
            }
        }
    }
}

unsafe fn window_rect_in(child: HWND, parent: HWND) -> RECT {
    let mut area = RECT::default();
    let _ = GetWindowRect(child, &mut area);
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

unsafe fn invalidate_child(root: HWND, child: HWND) {
    if !IsWindow(root).as_bool() || !IsWindow(child).as_bool() {
        return;
    }
    let area = window_rect_in(child, root);
    if area.right > area.left && area.bottom > area.top {
        let _ = RedrawWindow(
            root,
            Some(&area),
            None,
            RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
        );
    }
}

unsafe fn validate_child(root: HWND, child: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let _ = BeginPaint(child, &mut ps);
    let _ = EndPaint(child, &ps);
    if ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top {
        invalidate_child(root, child);
    }
}

unsafe fn popup_ptr(hwnd: HWND) -> *mut Popup {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Popup
}

fn pixels(dip: i32, dpi: u32) -> i32 {
    (dip * dpi as i32 + 48) / 96
}

fn action_areas(
    width: i32,
    top: i32,
    dpi: u32,
    preset_count: usize,
) -> [Option<RECT>; ACTIONS.len()] {
    let margin = pixels(14, dpi);
    let gap = pixels(6, dpi);
    let height = pixels(44, dpi);
    let right = width - margin;
    let available = right - margin;
    let count = (preset_count.min(NAMED_PRESET_ACTIONS) + 1).min(PRESET_ACTIONS);
    let row = |position: usize, total: usize, available, y| {
        let index = position as i32;
        let total = total as i32;
        let usable = available - gap * (total - 1);
        let x = margin + gap * index + usable * index / total;
        let span = usable * (index + 1) / total - usable * index / total;
        rect(x, y, span, height)
    };
    let mut areas = [None; ACTIONS.len()];
    if count == PRESET_ACTIONS {
        let auto_w = pixels(86, dpi).min(available / 3);
        areas[0] = Some(rect(margin, top, auto_w, height));
        let rest_start = margin + auto_w + gap;
        let rest_avail = (right - rest_start).max(1);
        let rest_total = (count - 1) as i32;
        let rest_usable = (rest_avail - gap * (rest_total - 1)).max(1);
        for (i, area) in areas[1..count].iter_mut().enumerate() {
            let idx = i as i32;
            let x = rest_start + gap * idx + rest_usable * idx / rest_total;
            let span = rest_usable * (idx + 1) / rest_total - rest_usable * idx / rest_total;
            *area = Some(rect(x, top, span.max(1), height));
        }
    } else {
        for (index, area) in areas[..count].iter_mut().enumerate() {
            *area = Some(row(index, count, available, top));
        }
    }
    let settings_width = pixels(
        if i18n::current() == Locale::En {
            68
        } else {
            52
        },
        dpi,
    );
    let bottom = top
        + if count > 0 {
            pixels(PRESET_ROW, dpi)
        } else {
            0
        };
    for (index, area) in areas[PRESET_ACTIONS..PRESET_ACTIONS + 3]
        .iter_mut()
        .enumerate()
    {
        *area = Some(row(index, 3, available - settings_width - gap, bottom));
    }
    areas[ACTIONS.len() - 1] = Some(rect(right - settings_width, bottom, settings_width, height));
    areas
}

fn available_presets(presets: &[BrightnessPreset]) -> Vec<(String, String)> {
    presets
        .iter()
        .filter(|preset| preset.is_available())
        .take(NAMED_PRESET_ACTIONS)
        .map(|preset| (preset.id.clone(), preset.name.clone()))
        .collect()
}

#[derive(Clone, Copy)]
enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

impl Edge {
    fn placement_order(self) -> [Self; 4] {
        match self {
            Self::Bottom => [Self::Bottom, Self::Top, Self::Left, Self::Right],
            Self::Top => [Self::Top, Self::Bottom, Self::Left, Self::Right],
            Self::Left => [Self::Left, Self::Right, Self::Bottom, Self::Top],
            Self::Right => [Self::Right, Self::Left, Self::Bottom, Self::Top],
        }
    }

    fn inward(self, mut work: RECT, anchor: RECT, gap: i32) -> RECT {
        match self {
            Self::Bottom => work.bottom = work.bottom.min(anchor.top - gap),
            Self::Top => work.top = work.top.max(anchor.bottom + gap),
            Self::Left => work.left = work.left.max(anchor.right + gap),
            Self::Right => work.right = work.right.min(anchor.left - gap),
        }
        work
    }

    fn toward_anchor(self, offset: i32) -> (i32, i32) {
        match self {
            Self::Bottom => (0, offset),
            Self::Top => (0, -offset),
            Self::Left => (-offset, 0),
            Self::Right => (offset, 0),
        }
    }
}

#[derive(Clone, Copy)]
struct Placement {
    bounds: RECT,
    visible_rows: usize,
    edge: Edge,
}

impl Placement {
    fn opening_bounds(self, area: RECT, dpi: u32, elapsed: Duration) -> RECT {
        let progress = (elapsed.as_secs_f32() / OPEN_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        // WinUI 3 exponential-like decelerate (quartic ease-out): brisk emergence
        // from the taskbar edge with a long, cushioned settle into final bounds.
        let remaining = (1.0 - progress).powi(4);
        let offset = (pixels(OPEN_TRAVEL_DIP, dpi) as f32 * remaining).round() as i32;
        let (dx, dy) = self.edge.toward_anchor(offset);
        let width = self.bounds.right - self.bounds.left;
        let height = self.bounds.bottom - self.bounds.top;
        rect(
            (self.bounds.left + dx).clamp(area.left, area.right - width),
            (self.bounds.top + dy).clamp(area.top, area.bottom - height),
            width,
            height,
        )
    }
}

fn opening_alpha(elapsed: Duration) -> u8 {
    let progress = (elapsed.as_secs_f32() / OPEN_FADE_DURATION.as_secs_f32()).clamp(0.0, 1.0);
    // Smooth ease-out opacity ramp starting from subtle translucency (24 -> 255).
    let eased = 1.0 - (1.0 - progress).powi(2);
    (24.0 + eased * 231.0).round().clamp(0.0, 255.0) as u8
}

unsafe fn set_open_layered(hwnd: HWND, alpha: Option<u8>) {
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    match alpha {
        Some(value) => {
            if ex & WS_EX_LAYERED.0 == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as isize);
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), value, LWA_ALPHA);
        }
        None => {
            if ex & WS_EX_LAYERED.0 != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED.0) as isize);
            }
        }
    }
}

fn tray_edge(monitor: RECT, area: RECT, x: i32, y: i32) -> Edge {
    let edges = [
        (
            Edge::Bottom,
            monitor.bottom - y,
            monitor.bottom - area.bottom,
        ),
        (Edge::Top, y - monitor.top, area.top - monitor.top),
        (Edge::Left, x - monitor.left, area.left - monitor.left),
        (Edge::Right, monitor.right - x, monitor.right - area.right),
    ];
    // Prefer a reserved taskbar strip containing the icon. An autohidden bar
    // does not necessarily reduce the work area, so use the nearest edge then.
    edges
        .into_iter()
        .min_by_key(|(_, distance, inset)| (!(*inset > 0 && *distance <= *inset), *distance))
        .expect("monitor has four edges")
        .0
}

fn placement(
    monitor: RECT,
    area: RECT,
    anchor: RECT,
    dpi: u32,
    rows: usize,
    footer: i32,
) -> Option<Placement> {
    let px = |value| pixels(value, dpi);
    let margin = px(WORK_MARGIN);
    let gap = px(ANCHOR_GAP);
    let work = RECT {
        left: area.left + margin,
        top: area.top + margin,
        right: area.right - margin,
        bottom: area.bottom - margin,
    };
    let chrome = px(TOP) + footer;
    let row_height = px(ROW);
    let fits = |area: RECT, height| {
        area.right - area.left >= px(MIN_WIDTH) && area.bottom - area.top >= height
    };
    if !fits(work, chrome) {
        return None;
    }

    let center_x = anchor.left + (anchor.right - anchor.left) / 2;
    let center_y = anchor.top + (anchor.bottom - anchor.top) / 2;
    let edge = tray_edge(monitor, area, center_x, center_y);
    let minimum_height = chrome + if rows > 0 { row_height } else { 0 };
    let slots = edge
        .placement_order()
        .map(|side| (side, side.inward(work, anchor, gap)));
    let (side, area) = slots
        .into_iter()
        .find(|(_, area)| fits(*area, minimum_height))
        .or_else(|| slots.into_iter().find(|(_, area)| fits(*area, chrome)))
        // With a cursor fallback deep inside a very small work area, an
        // overlapping panel is preferable to losing the available controls.
        .unwrap_or((edge, work));
    let width = px(WIDTH).min(area.right - area.left);
    let visible_rows = rows.min(((area.bottom - area.top - chrome) / row_height) as usize);
    let height = chrome + visible_rows as i32 * row_height;
    let (left, top) = match side {
        Edge::Bottom => (center_x - width / 2, area.bottom - height),
        Edge::Top => (center_x - width / 2, area.top),
        Edge::Left => (area.left, center_y - height / 2),
        Edge::Right => (area.right - width, center_y - height / 2),
    };
    Some(Placement {
        bounds: rect(
            left.clamp(area.left, area.right - width),
            top.clamp(area.top, area.bottom - height),
            width,
            height,
        ),
        visible_rows,
        edge: side,
    })
}

fn placement_for_height(
    monitor: RECT,
    area: RECT,
    anchor: RECT,
    dpi: u32,
    content_height: i32,
) -> Option<Placement> {
    let px = |value| pixels(value, dpi);
    let margin = px(WORK_MARGIN);
    let gap = px(ANCHOR_GAP);
    let work = RECT {
        left: area.left + margin,
        top: area.top + margin,
        right: area.right - margin,
        bottom: area.bottom - margin,
    };
    let work_w = work.right - work.left;
    let work_h = work.bottom - work.top;
    if work_w < px(MIN_WIDTH) || work_h < px(120) {
        return None;
    }
    let center_x = anchor.left + (anchor.right - anchor.left) / 2;
    let center_y = anchor.top + (anchor.bottom - anchor.top) / 2;
    let edge = tray_edge(monitor, area, center_x, center_y);
    let desired_h = content_height.min(work_h);
    let fits = |slot: RECT, min_h: i32| {
        slot.right - slot.left >= px(MIN_WIDTH) && slot.bottom - slot.top >= min_h
    };
    let slots = edge
        .placement_order()
        .map(|side| (side, side.inward(work, anchor, gap)));
    let (side, slot) = slots
        .into_iter()
        .find(|(_, slot)| fits(*slot, desired_h))
        .or_else(|| slots.into_iter().find(|(_, slot)| fits(*slot, px(160))))
        .unwrap_or((edge, work));
    let width = px(WIDTH).min(slot.right - slot.left);
    let height = content_height.min(slot.bottom - slot.top);
    let (left, top) = match side {
        Edge::Bottom => (center_x - width / 2, slot.bottom - height),
        Edge::Top => (center_x - width / 2, slot.top),
        Edge::Left => (slot.left, center_y - height / 2),
        Edge::Right => (slot.right - width, center_y - height / 2),
    };
    Some(Placement {
        bounds: rect(
            left.clamp(slot.left, slot.right - width),
            top.clamp(slot.top, slot.bottom - height),
            width,
            height,
        ),
        visible_rows: 0,
        edge: side,
    })
}

fn inline_action_areas(width: i32, y: i32, dpi: u32) -> [RECT; INLINE_ACTIONS.len()] {
    const CUMULATIVE_WEIGHTS: [i32; INLINE_ACTIONS.len() + 1] = [0, 30, 50, 70, 100];
    const WEIGHT_SUM: i32 = 100;
    let px = |value| pixels(value, dpi);
    let margin = px(14);
    let gap = px(6);
    let available = (width - margin * 2).max(1);
    let total = INLINE_ACTIONS.len() as i32;
    let usable = (available - gap * (total - 1)).max(1);
    let h = px(34);
    std::array::from_fn(|idx| {
        let i = idx as i32;
        let start = usable * CUMULATIVE_WEIGHTS[idx] / WEIGHT_SUM;
        let end = usable * CUMULATIVE_WEIGHTS[idx + 1] / WEIGHT_SUM;
        let x = margin + gap * i + start;
        let w = (end - start).max(1);
        rect(x, y, w, h)
    })
}

struct DetailLayout {
    total_height: i32,
    scroll: i32,
    max_scroll: i32,
    back: RECT,
    open_full: Option<RECT>,
    title: RECT,
    subtitle: RECT,
    card: RECT,
    card_viewport: RECT,
    contrast_label: Option<RECT>,
    contrast_value: Option<RECT>,
    contrast_slider: Option<RECT>,
    volume_label: Option<RECT>,
    volume_value: Option<RECT>,
    volume_slider: Option<RECT>,
    input_label: Option<RECT>,
    input_pills: [Option<RECT>; DETAIL_INPUT_COUNT],
    hdr_label: Option<RECT>,
    hdr_btn: Option<RECT>,
    sdr_btn: Option<RECT>,
    empty_rect: Option<RECT>,
    status_rect: RECT,
    footer_top: Option<i32>,
    refresh_btn: Option<RECT>,
    recover_btn: Option<RECT>,
}

fn detail_layout(width: i32, dpi: u32, detail: &MonitorDetailState) -> DetailLayout {
    detail_layout_for_viewport(width, None, dpi, detail, 0)
}

fn detail_layout_for_viewport(
    width: i32,
    max_height: Option<i32>,
    dpi: u32,
    detail: &MonitorDetailState,
    scroll: i32,
) -> DetailLayout {
    let px = |value| pixels(value, dpi);
    let back = rect(px(12), px(10), px(30), px(30));
    let full_w = px(if i18n::current() == Locale::En {
        52
    } else {
        72
    });
    let open_full = detail.can_vcp.then(|| {
        rect(
            (width - px(12) - full_w).max(px(48)),
            px(10),
            full_w,
            px(28),
        )
    });
    let title_right = open_full.map(|r| r.left - px(8)).unwrap_or(width - px(14));
    let title_w = (title_right - px(48)).max(1);
    let title = rect(px(48), px(6), title_w, px(20));
    let subtitle = rect(px(48), px(26), title_w, px(16));

    let card_top = px(50);
    let card_left = px(12);
    let card_w = (width - px(24)).max(1);
    let inner_left = card_left + px(12);
    let inner_w = (card_w - px(24)).max(1);
    let mut y = card_top + px(10);
    let mut any_section = false;

    let (contrast_label, contrast_value, contrast_slider) = if detail.contrast.is_some() {
        any_section = true;
        let lbl = rect(inner_left, y, (inner_w - px(74)).max(1), px(18));
        let val = rect(inner_left + inner_w - px(72), y, px(72), px(18));
        let sld = rect(inner_left, y + px(19), inner_w, px(28));
        y += px(52);
        (Some(lbl), Some(val), Some(sld))
    } else {
        (None, None, None)
    };

    let (volume_label, volume_value, volume_slider) = if detail.volume.is_some() {
        any_section = true;
        let lbl = rect(inner_left, y, (inner_w - px(74)).max(1), px(18));
        let val = rect(inner_left + inner_w - px(72), y, px(72), px(18));
        let sld = rect(inner_left, y + px(19), inner_w, px(28));
        y += px(52);
        (Some(lbl), Some(val), Some(sld))
    } else {
        (None, None, None)
    };

    let mut input_label = None;
    let mut input_pills = [None; DETAIL_INPUT_COUNT];
    if let Some(input) = detail
        .input_source
        .as_ref()
        .filter(|input| !input.options.is_empty())
    {
        any_section = true;
        input_label = Some(rect(inner_left, y, inner_w, px(18)));
        y += px(22);
        let count = input.options.len().min(DETAIL_INPUT_COUNT);
        let gap = px(6);
        let pill_h = px(30);
        let rows_needed = count.div_ceil(3);
        for row_idx in 0..rows_needed {
            let start = row_idx * 3;
            let row_count = (count - start).min(3) as i32;
            let usable = (inner_w - gap * (row_count - 1)).max(1);
            for col in 0..row_count {
                let x = inner_left + gap * col + usable * col / row_count;
                let w = (usable * (col + 1) / row_count - usable * col / row_count).max(1);
                input_pills[start + col as usize] = Some(rect(x, y, w, pill_h));
            }
            y += pill_h
                + if row_idx + 1 < rows_needed {
                    gap
                } else {
                    px(8)
                };
        }
    }

    let (hdr_label, hdr_btn, sdr_btn) = if detail.hdr_supported {
        any_section = true;
        let lbl = rect(inner_left, y, inner_w, px(18));
        y += px(22);
        let gap = px(6);
        let btn_h = px(32);
        let w_left = ((inner_w - gap) / 2).max(1);
        let w_right = (inner_w - gap - w_left).max(1);
        let hdr = rect(inner_left, y, w_left, btn_h);
        let sdr = rect(inner_left + w_left + gap, y, w_right, btn_h);
        y += btn_h + px(8);
        (Some(lbl), Some(hdr), Some(sdr))
    } else {
        (None, None, None)
    };

    let empty_rect = if !any_section {
        let r = rect(inner_left, y, inner_w, px(34));
        y += px(40);
        Some(r)
    } else {
        None
    };

    let content_h = (y + px(4) - card_top).max(px(44));
    let below_card_h = if detail.can_vcp {
        px(6) + px(18) + px(6) + px(48)
    } else {
        px(6) + px(18) + px(12)
    };
    let card_h = match max_height {
        Some(limit) => (limit - card_top - below_card_h).clamp(px(44), content_h),
        None => content_h,
    };
    let max_scroll = (content_h - card_h).max(0);
    let clamped_scroll = scroll.clamp(0, max_scroll);
    let shift = |r: RECT| RECT {
        left: r.left,
        top: r.top - clamped_scroll,
        right: r.right,
        bottom: r.bottom - clamped_scroll,
    };

    let card = rect(card_left, card_top, card_w, card_h);
    let card_viewport = RECT {
        left: card.left + 1,
        top: card.top + 1,
        right: (card.right - 1).max(card.left + 1),
        bottom: (card.bottom - 1).max(card.top + 1),
    };
    let status_rect = rect(px(15), card.bottom + px(6), (width - px(30)).max(1), px(18));

    let (footer_top, refresh_btn, recover_btn, total_height) = if detail.can_vcp {
        let f_top = status_rect.bottom + px(6);
        let margin = px(14);
        let gap = px(6);
        let avail = (width - margin * 2).max(1);
        let w_left = ((avail - gap) / 2).max(1);
        let w_right = (avail - gap - w_left).max(1);
        let btn_y = f_top + px(7);
        let btn_h = px(34);
        let refresh = rect(margin, btn_y, w_left, btn_h);
        let recover = rect(margin + w_left + gap, btn_y, w_right, btn_h);
        (Some(f_top), Some(refresh), Some(recover), f_top + px(48))
    } else {
        (None, None, None, status_rect.bottom + px(12))
    };

    DetailLayout {
        total_height,
        scroll: clamped_scroll,
        max_scroll,
        back,
        open_full,
        title,
        subtitle,
        card,
        card_viewport,
        contrast_label: contrast_label.map(shift),
        contrast_value: contrast_value.map(shift),
        contrast_slider: contrast_slider.map(shift),
        volume_label: volume_label.map(shift),
        volume_value: volume_value.map(shift),
        volume_slider: volume_slider.map(shift),
        input_label: input_label.map(shift),
        input_pills: input_pills.map(|r| r.map(shift)),
        hdr_label: hdr_label.map(shift),
        hdr_btn: hdr_btn.map(shift),
        sdr_btn: sdr_btn.map(shift),
        empty_rect: empty_rect.map(shift),
        status_rect,
        footer_top,
        refresh_btn,
        recover_btn,
    }
}

fn footer_height(dpi: u32, _presets: bool) -> i32 {
    // The automation toggle always occupies the preset action row even when no
    // named presets exist, so the footer must reserve both button rows.
    pixels(FOOTER, dpi) + pixels(PRESET_ROW, dpi)
}

unsafe fn layout(hwnd: HWND) -> Result<(), String> {
    let is_detail = popup_ptr(hwnd)
        .as_ref()
        .is_some_and(|popup| matches!(popup.view, PopupView::Detail { .. }));
    if is_detail {
        return layout_detail(hwnd);
    }
    let (
        first,
        visible,
        rows,
        buttons,
        inline_buttons,
        inline_controls,
        detail_controls,
        link,
        dpi,
        preset_count,
        preset_titles,
        bounds,
    ) = {
        let raw = popup_ptr(hwnd);
        let Some(popup) = raw.as_mut() else {
            return Ok(());
        };
        let extra_inline = if popup.inline_controls {
            pixels(INLINE_ROW, popup.dpi)
        } else {
            0
        };
        let place = placement(
            popup.monitor,
            popup.area,
            popup.anchor,
            popup.dpi,
            popup.rows.len(),
            footer_height(popup.dpi, !popup.presets.is_empty()) + extra_inline,
        )
        .ok_or("当前工作区过小，无法完整显示托盘亮度面板")?;
        popup.visible = place.visible_rows;
        popup.first = popup.first.min(popup.rows.len() - popup.visible);
        let first = popup.first;
        let visible = popup.visible;
        let rows = popup
            .rows
            .iter()
            .map(|row| {
                (
                    row.slider,
                    row.detail_btn,
                    row.display.can_vcp || row.display.hdr_supported,
                )
            })
            .collect::<Vec<_>>();
        let buttons = popup.buttons;
        let inline_buttons = popup.inline_buttons;
        let inline_controls = popup.inline_controls;
        let detail_controls = popup.detail_controls;
        let link = popup.link;
        let dpi = popup.dpi;
        let preset_count = popup.presets.len();
        let preset_titles: Vec<_> = std::iter::once(popup.automation_button_text().to_string())
            .chain(popup.presets.iter().map(|(_, name)| name.clone()))
            .collect();
        let bounds = match popup.open_started {
            Some(start) => place.opening_bounds(popup.monitor, dpi, start.elapsed()),
            None => place.bounds,
        };
        popup.placed = Some(place);
        (
            first,
            visible,
            rows,
            buttons,
            inline_buttons,
            inline_controls,
            detail_controls,
            link,
            dpi,
            preset_count,
            preset_titles,
            bounds,
        )
    };
    let px = |value| pixels(value, dpi);
    let foot = px(TOP) + visible as i32 * px(ROW);
    SetWindowPos(
        hwnd,
        None,
        bounds.left,
        bounds.top,
        bounds.right - bounds.left,
        bounds.bottom - bounds.top,
        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
    )
    .map_err(|error| format!("无法放置托盘亮度面板：{error}"))?;
    let mut client = RECT::default();
    GetClientRect(hwnd, &mut client).map_err(|error| format!("无法读取托盘内容区域：{error}"))?;
    let width = client.right;
    let mut positions = Vec::with_capacity(
        rows.len() * 2 + buttons.len() + inline_buttons.len() + detail_controls.all().len() + 1,
    );
    let fluent = popup_ptr(hwnd)
        .as_ref()
        .is_some_and(|popup| popup.colors.style == InterfaceStyle::Fluent);
    for control in detail_controls.all() {
        if !control.0.is_null() {
            positions.push((control, RECT::default(), false));
        }
    }
    for (index, (slider, detail_btn, has_detail)) in rows.into_iter().enumerate() {
        if (first..first + visible).contains(&index) {
            let y = px(TOP) + (index - first) as i32 * px(ROW) + px(22);
            let (sx, sw, btn_rect) = row_slider_geometry(width, y, dpi, fluent, has_detail);
            positions.push((slider, rect(sx, y, sw, px(29)), true));
            if let Some(btn_rect) = btn_rect {
                positions.push((detail_btn, btn_rect, true));
            } else {
                positions.push((detail_btn, RECT::default(), false));
            }
        } else {
            positions.push((slider, RECT::default(), false));
            positions.push((detail_btn, RECT::default(), false));
        }
    }
    let inline_offset = if inline_controls {
        let areas = inline_action_areas(width, foot + px(5), dpi);
        let labels = popup_ptr(hwnd).as_ref().map(|popup| {
            INLINE_ACTIONS.map(|(id, fallback)| popup.inline_action_text(id, fallback))
        });
        for (idx, (button, area)) in inline_buttons.into_iter().zip(areas).enumerate() {
            if let Some(labels) = &labels {
                set_text(button, labels[idx]);
            }
            positions.push((button, area, true));
        }
        px(INLINE_ROW)
    } else {
        for button in inline_buttons {
            positions.push((button, RECT::default(), false));
        }
        0
    };
    let theme_label = popup_ptr(hwnd)
        .as_ref()
        .map(|popup| popup.theme_button_text());
    let button_top = foot + px(5) + inline_offset;
    let areas = action_areas(width, button_top, dpi, preset_count);
    for (index, (button, action)) in buttons.into_iter().zip(areas).enumerate() {
        let Some(action) = action else {
            positions.push((button, RECT::default(), false));
            continue;
        };
        if let Some(title) = preset_titles.get(index) {
            set_text(button, title);
        } else if ACTIONS[index].0 == SYSTEM_THEME {
            if let Some(title) = theme_label {
                set_text(button, title);
            }
        }
        positions.push((button, action, true));
    }
    positions.push((
        link,
        rect((width - px(80)).max(px(14)), px(4), px(65), px(30)),
        true,
    ));
    move_controls_batch(&positions);
    let thumb_length = px(20);
    for row_index in first..first + visible {
        if let Some(slider) = popup_ptr(hwnd)
            .as_ref()
            .and_then(|popup| popup.rows.get(row_index))
            .map(|row| row.slider)
        {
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
        }
    }
    let _ = RedrawWindow(
        hwnd,
        None,
        None,
        RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
    );
    Ok(())
}

fn row_slider_geometry(
    width: i32,
    y: i32,
    dpi: u32,
    fluent: bool,
    has_detail: bool,
) -> (i32, i32, Option<RECT>) {
    let px = |value| pixels(value, dpi);
    if fluent {
        if has_detail {
            (
                px(40),
                (width - px(90)).max(1),
                Some(rect(width - px(46), y, px(30), px(28))),
            )
        } else {
            (px(40), (width - px(58)).max(1), None)
        }
    } else if has_detail {
        (
            px(13),
            (width - px(56)).max(1),
            Some(rect(width - px(40), y, px(28), px(28))),
        )
    } else {
        (px(13), (width - px(33)).max(1), None)
    }
}

unsafe fn layout_detail(hwnd: HWND) -> Result<(), String> {
    let (detail, scroll, rows, buttons, inline_buttons, detail_controls, link, dpi, bounds) = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return Ok(());
        };
        let PopupView::Detail { state, scroll, .. } = &popup.view else {
            return Ok(());
        };
        let width_est = pixels(WIDTH, popup.dpi)
            .min(popup.area.right - popup.area.left - 2 * pixels(WORK_MARGIN, popup.dpi));
        let layout_est = detail_layout(
            width_est.max(pixels(MIN_WIDTH, popup.dpi)),
            popup.dpi,
            state,
        );
        let place = placement_for_height(
            popup.monitor,
            popup.area,
            popup.anchor,
            popup.dpi,
            layout_est.total_height,
        )
        .ok_or("当前工作区过小，无法完整显示显示器快捷属性")?;
        popup.placed = Some(place);
        let rows = popup
            .rows
            .iter()
            .map(|row| (row.slider, row.detail_btn))
            .collect::<Vec<_>>();
        (
            state.clone(),
            *scroll,
            rows,
            popup.buttons,
            popup.inline_buttons,
            popup.detail_controls,
            popup.link,
            popup.dpi,
            place.bounds,
        )
    };
    SetWindowPos(
        hwnd,
        None,
        bounds.left,
        bounds.top,
        bounds.right - bounds.left,
        bounds.bottom - bounds.top,
        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
    )
    .map_err(|error| format!("无法放置显示器快捷属性面板：{error}"))?;
    let mut client = RECT::default();
    GetClientRect(hwnd, &mut client).map_err(|error| format!("无法读取托盘内容区域：{error}"))?;
    let dl = detail_layout_for_viewport(client.right, Some(client.bottom), dpi, &detail, scroll);
    if let Some(popup) = popup_ptr(hwnd).as_mut() {
        if let PopupView::Detail { scroll: active, .. } = &mut popup.view {
            *active = dl.scroll;
        }
    }
    let card_visible =
        |r: RECT| r.top >= dl.card_viewport.top && r.bottom <= dl.card_viewport.bottom;
    let mut positions = Vec::with_capacity(
        rows.len() * 2 + buttons.len() + inline_buttons.len() + detail_controls.all().len() + 1,
    );
    positions.push((link, RECT::default(), false));
    for (slider, detail_btn) in rows {
        positions.push((slider, RECT::default(), false));
        positions.push((detail_btn, RECT::default(), false));
    }
    for btn in buttons {
        positions.push((btn, RECT::default(), false));
    }
    for btn in inline_buttons {
        positions.push((btn, RECT::default(), false));
    }
    positions.push((detail_controls.back, dl.back, true));
    match dl.open_full {
        Some(r) => positions.push((detail_controls.open_full, r, true)),
        None => positions.push((detail_controls.open_full, RECT::default(), false)),
    }
    match dl.contrast_slider.filter(|&r| card_visible(r)) {
        Some(r) => positions.push((detail_controls.contrast, r, true)),
        None => positions.push((detail_controls.contrast, RECT::default(), false)),
    }
    match dl.volume_slider.filter(|&r| card_visible(r)) {
        Some(r) => positions.push((detail_controls.volume, r, true)),
        None => positions.push((detail_controls.volume, RECT::default(), false)),
    }
    for (btn, maybe_r) in detail_controls.inputs.into_iter().zip(dl.input_pills) {
        match maybe_r.filter(|&r| card_visible(r)) {
            Some(r) => positions.push((btn, r, true)),
            None => positions.push((btn, RECT::default(), false)),
        }
    }
    match dl.hdr_btn.filter(|&r| card_visible(r)) {
        Some(r) => positions.push((detail_controls.hdr, r, true)),
        None => positions.push((detail_controls.hdr, RECT::default(), false)),
    }
    match dl.sdr_btn.filter(|&r| card_visible(r)) {
        Some(r) => positions.push((detail_controls.sdr, r, true)),
        None => positions.push((detail_controls.sdr, RECT::default(), false)),
    }
    match dl.refresh_btn {
        Some(r) => positions.push((detail_controls.refresh, r, true)),
        None => positions.push((detail_controls.refresh, RECT::default(), false)),
    }
    match dl.recover_btn {
        Some(r) => positions.push((detail_controls.recover, r, true)),
        None => positions.push((detail_controls.recover, RECT::default(), false)),
    }
    move_controls_batch(&positions);
    let thumb_length = pixels(20, dpi);
    for slider in [detail_controls.contrast, detail_controls.volume] {
        if !slider.0.is_null()
            && SendMessageW(slider, TBM_GETTHUMBLENGTH, WPARAM(0), LPARAM(0)).0
                != thumb_length as isize
        {
            SendMessageW(
                slider,
                TBM_SETTHUMBLENGTH,
                WPARAM(thumb_length as usize),
                LPARAM(0),
            );
        }
    }
    let _ = RedrawWindow(
        hwnd,
        None,
        None,
        RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
    );
    Ok(())
}

unsafe fn layout_rows(hwnd: HWND) -> Result<(), String> {
    let (first, visible, dpi, rows) = {
        let raw = popup_ptr(hwnd);
        let Some(popup) = raw.as_ref() else {
            return Ok(());
        };
        if !matches!(popup.view, PopupView::Main) {
            return Ok(());
        }
        (
            popup.first,
            popup.visible,
            popup.dpi,
            popup
                .rows
                .iter()
                .map(|row| {
                    (
                        row.slider,
                        row.detail_btn,
                        row.display.can_vcp || row.display.hdr_supported,
                    )
                })
                .collect::<Vec<_>>(),
        )
    };
    let px = |value| pixels(value, dpi);
    let mut client = RECT::default();
    GetClientRect(hwnd, &mut client).map_err(|error| format!("无法读取托盘内容区域：{error}"))?;
    let width = client.right;
    let mut positions = Vec::with_capacity(rows.len() * 2);
    let fluent = popup_ptr(hwnd)
        .as_ref()
        .is_some_and(|popup| popup.colors.style == InterfaceStyle::Fluent);
    for (index, (slider, detail_btn, has_detail)) in rows.into_iter().enumerate() {
        if (first..first + visible).contains(&index) {
            let y = px(TOP) + (index - first) as i32 * px(ROW) + px(22);
            let (sx, sw, btn_rect) = row_slider_geometry(width, y, dpi, fluent, has_detail);
            positions.push((slider, rect(sx, y, sw, px(29)), true));
            if let Some(btn_rect) = btn_rect {
                positions.push((detail_btn, btn_rect, true));
            } else {
                positions.push((detail_btn, RECT::default(), false));
            }
        } else {
            positions.push((slider, RECT::default(), false));
            positions.push((detail_btn, RECT::default(), false));
        }
    }
    move_controls_batch(&positions);
    let rows_rect = rect(0, px(TOP), width, visible as i32 * px(ROW));
    let _ = RedrawWindow(
        hwnd,
        Some(&rows_rect),
        None,
        RDW_INVALIDATE | RDW_NOERASE | RDW_NOCHILDREN | RDW_UPDATENOW,
    );
    Ok(())
}

/// Move and show/hide all native children in one USER batch. A tray popup
/// otherwise exposes each intermediate child geometry as a separate frame,
/// which is especially visible when its contents are refreshed while open.
unsafe fn move_controls_batch(positions: &[(HWND, RECT, bool)]) {
    if positions.is_empty() {
        return;
    }
    let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW | SWP_NOCOPYBITS;
    let mut batch = BeginDeferWindowPos(positions.len() as i32).ok();
    for &(control, area, visible) in positions {
        let mut current_flags = flags;
        current_flags |= if visible {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        let Some(current) = batch else {
            break;
        };
        batch = DeferWindowPos(
            current,
            control,
            None,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            current_flags,
        )
        .ok();
    }
    if !batch.is_some_and(|batch| EndDeferWindowPos(batch).is_ok()) {
        for &(control, area, visible) in positions {
            let mut current_flags = flags;
            current_flags |= if visible {
                SWP_SHOWWINDOW
            } else {
                SWP_HIDEWINDOW
            };
            let _ = SetWindowPos(
                control,
                None,
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                current_flags,
            );
        }
    }
}

unsafe fn invalidate_slider_row(hwnd: HWND, slider: HWND) {
    let raw = popup_ptr(hwnd);
    let Some(popup) = raw.as_ref() else {
        return;
    };
    if !matches!(popup.view, PopupView::Main) {
        return;
    }
    let Some(index) = popup.rows.iter().position(|row| row.slider == slider) else {
        return;
    };
    if !(popup.first..popup.first + popup.visible).contains(&index) {
        return;
    }
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let px = |value| pixels(value, popup.dpi);
    let y = px(TOP) + (index - popup.first) as i32 * px(ROW);
    let row_rect = rect(0, y, client.right, px(ROW));
    let _ = RedrawWindow(
        hwnd,
        Some(&row_rect),
        None,
        RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
    );
}

unsafe fn fill(dc: HDC, area: RECT, color: COLORREF) {
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    SetDCBrushColor(dc, color);
    FillRect(dc, &area, brush);
}

unsafe fn fluent_shape(
    dc: HDC,
    area: RECT,
    radius: i32,
    background: COLORREF,
    border: Option<COLORREF>,
    circle: bool,
) {
    if !crate::antialias::shape(dc, area, radius as f32, Some(background), border, circle) {
        fill(dc, area, background);
        if let Some(border) = border {
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, border);
            FrameRect(dc, &area, brush);
        }
    }
}

unsafe fn concentric_circle(
    dc: HDC,
    cx: f32,
    cy: f32,
    radius: f32,
    background: Option<COLORREF>,
    border: Option<COLORREF>,
) {
    if crate::antialias::circle(dc, cx, cy, radius, background, border) {
        return;
    }
    let r = radius.round().max(1.0) as i32;
    let ix = cx.round() as i32;
    let iy = cy.round() as i32;
    let area = rect(ix - r, iy - r, r * 2, r * 2);
    if let Some(bg) = background {
        fluent_shape(dc, area, r, bg, border, true);
    }
}

/// Paint the entire popup (background, labels, and all visible native children)
/// into a single offscreen buffer and present once to eliminate child-vs-parent
/// tearing and hover/drag flicker.
unsafe fn paint_buffered(hwnd: HWND, popup: &Popup, target_dc: HDC, clip: &RECT) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() || client.right <= 0 || client.bottom <= 0 {
        return;
    }
    let area = if clip.right > clip.left && clip.bottom > clip.top {
        *clip
    } else {
        client
    };
    if popup.buffered {
        let mut buffered_dc = HDC::default();
        let handle = BeginBufferedPaint(
            target_dc,
            &area,
            BPBF_COMPATIBLEBITMAP,
            None,
            &mut buffered_dc,
        );
        if handle != 0 && !buffered_dc.0.is_null() {
            paint_scene(hwnd, popup, buffered_dc);
            let _ = EndBufferedPaint(handle, true);
            return;
        }
    }
    let width = (area.right - area.left).max(1);
    let height = (area.bottom - area.top).max(1);
    let mem_dc = CreateCompatibleDC(target_dc);
    if !mem_dc.0.is_null() {
        let bmp = CreateCompatibleBitmap(target_dc, width, height);
        if !bmp.0.is_null() {
            let old = SelectObject(mem_dc, bmp);
            let _ = SetViewportOrgEx(mem_dc, -area.left, -area.top, None);
            paint_scene(hwnd, popup, mem_dc);
            let _ = SetViewportOrgEx(mem_dc, 0, 0, None);
            let _ = BitBlt(
                target_dc, area.left, area.top, width, height, mem_dc, 0, 0, SRCCOPY,
            );
            SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem_dc);
            return;
        }
        let _ = DeleteDC(mem_dc);
    }
    paint_scene(hwnd, popup, target_dc);
}

fn is_detail_card_ctrl(id: i32) -> bool {
    matches!(
        id,
        DETAIL_CONTRAST | DETAIL_VOLUME | DETAIL_HDR | DETAIL_SDR
    ) || (DETAIL_INPUT_BASE..DETAIL_INPUT_BASE + DETAIL_INPUT_COUNT as i32).contains(&id)
}

unsafe fn paint_scene(hwnd: HWND, popup: &Popup, dc: HDC) {
    let mut children: Vec<(i32, HWND)> = Vec::new();
    let mut card_clip: Option<RECT> = None;
    match &popup.view {
        PopupView::Main => {
            paint(hwnd, popup, dc);
            children.push((LINK, popup.link));
            for ((id, _), button) in ACTIONS.into_iter().zip(popup.buttons) {
                children.push((id, button));
            }
            for ((id, _), button) in INLINE_ACTIONS.into_iter().zip(popup.inline_buttons) {
                children.push((id, button));
            }
            for (offset, row) in popup
                .rows
                .iter()
                .skip(popup.first)
                .take(popup.visible)
                .enumerate()
            {
                let row_idx = (popup.first + offset) as i32;
                children.push((SLIDER_BASE + row_idx, row.slider));
                children.push((DETAIL_BASE + row_idx, row.detail_btn));
            }
        }
        PopupView::Detail {
            state,
            armed_input,
            scroll,
        } => {
            card_clip = paint_detail(hwnd, popup, state, *armed_input, *scroll, dc);
            children.extend(popup.detail_controls.with_ids());
        }
    }
    for (id, child) in children {
        if child.0.is_null() || GetWindowLongPtrW(child, GWL_STYLE) as u32 & WS_VISIBLE.0 == 0 {
            continue;
        }
        let area = window_rect_in(child, hwnd);
        if area.right <= area.left || area.bottom <= area.top {
            continue;
        }
        let saved = SaveDC(dc);
        if is_detail_card_ctrl(id) {
            if let Some(clip) = card_clip {
                IntersectClipRect(dc, clip.left, clip.top, clip.right, clip.bottom);
            }
        }
        IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
        let _ = OffsetViewportOrgEx(dc, area.left, area.top, None);
        if is_slider_ctrl(id) {
            draw_slider_surface(popup, child, dc);
        } else {
            draw_button_surface(popup, child, dc, id);
        }
        let _ = RestoreDC(dc, saved);
    }
}

unsafe fn paint_detail(
    hwnd: HWND,
    popup: &Popup,
    detail: &MonitorDetailState,
    armed_input: Option<(u32, Instant)>,
    scroll: i32,
    dc: HDC,
) -> Option<RECT> {
    let px = |value| pixels(value, popup.dpi);
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return None;
    }
    let colors = popup.colors;
    let fluent = colors.style == InterfaceStyle::Fluent;
    let inset = popup.backdrop_inset;
    let background = if inset > 0
        && client.right > 2 * inset
        && client.bottom > 2 * inset
        && PatBlt(dc, 0, 0, client.right, client.bottom, BLACKNESS).as_bool()
    {
        rect(
            inset,
            inset,
            client.right - 2 * inset,
            client.bottom - 2 * inset,
        )
    } else {
        client
    };
    fill(dc, background, colors.bg);
    let width = client.right;
    let dl = detail_layout_for_viewport(width, Some(client.bottom), popup.dpi, detail, scroll);

    if fluent {
        fluent_shape(dc, dl.card, px(8), colors.surface, Some(colors.line), false);
        if let Some(footer_top) = dl.footer_top {
            if footer_top < client.bottom {
                fill(
                    dc,
                    rect(0, footer_top, width, (client.bottom - footer_top).max(1)),
                    colors.footer_bg,
                );
                fill(dc, rect(0, footer_top, width, 1), colors.line);
            }
        }
    }

    label(
        dc,
        dl.title,
        &detail.display_name,
        popup.fonts[1],
        colors.ink,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    label(
        dc,
        dl.subtitle,
        &detail.channel,
        popup.fonts[0],
        colors.secondary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    let saved_card = SaveDC(dc);
    IntersectClipRect(
        dc,
        dl.card_viewport.left,
        dl.card_viewport.top,
        dl.card_viewport.right,
        dl.card_viewport.bottom,
    );

    if let (Some(c), Some(lbl_r), Some(val_r)) =
        (&detail.contrast, dl.contrast_label, dl.contrast_value)
    {
        let cur = if !popup.detail_controls.contrast.0.is_null() {
            SendMessageW(
                popup.detail_controls.contrast,
                TBM_GETPOS,
                WPARAM(0),
                LPARAM(0),
            )
            .0 as u32
        } else {
            c.current
        };
        label(
            dc,
            lbl_r,
            t("对比度", "Contrast"),
            popup.fonts[0],
            colors.ink,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        label(
            dc,
            val_r,
            &format!("{cur} / {}", c.maximum),
            popup.fonts[0],
            colors.secondary,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    if let (Some(v), Some(lbl_r), Some(val_r)) = (&detail.volume, dl.volume_label, dl.volume_value)
    {
        let cur = if !popup.detail_controls.volume.0.is_null() {
            SendMessageW(
                popup.detail_controls.volume,
                TBM_GETPOS,
                WPARAM(0),
                LPARAM(0),
            )
            .0 as u32
        } else {
            v.current
        };
        label(
            dc,
            lbl_r,
            t("音量", "Volume"),
            popup.fonts[0],
            colors.ink,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        label(
            dc,
            val_r,
            &format!("{cur} / {}", v.maximum),
            popup.fonts[0],
            colors.secondary,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    if let Some(lbl_r) = dl.input_label {
        label(
            dc,
            lbl_r,
            t("输入源", "Input source"),
            popup.fonts[0],
            colors.ink,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    if let Some(lbl_r) = dl.hdr_label {
        label(
            dc,
            lbl_r,
            t("HDR 与白级", "HDR & White Level"),
            popup.fonts[0],
            colors.ink,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    if let Some(empty_r) = dl.empty_rect {
        let placeholder = if detail.loading {
            t("正在读取显示器属性…", "Reading monitor properties…")
        } else {
            t("该显示器暂无可调属性", "No adjustable properties available")
        };
        label(
            dc,
            empty_r,
            placeholder,
            popup.fonts[0],
            colors.secondary,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    let _ = RestoreDC(dc, saved_card);

    let armed_text = armed_input
        .filter(|(_, at)| at.elapsed() <= INPUT_ARM_TIMEOUT)
        .and_then(|(code, _)| {
            detail
                .input_source
                .as_ref()?
                .options
                .iter()
                .find(|(c, _)| *c == code)
                .map(|(_, name)| {
                    if i18n::current() == Locale::En {
                        format!("Click again to switch to {name}")
                    } else {
                        format!("再次点击确认切换至 {name}")
                    }
                })
        });
    let status_text = armed_text.as_deref().unwrap_or(&detail.status);
    label(
        dc,
        dl.status_rect,
        status_text,
        popup.fonts[0],
        colors.secondary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    Some(dl.card_viewport)
}

unsafe fn paint(hwnd: HWND, popup: &Popup, dc: HDC) {
    let px = |value| pixels(value, popup.dpi);
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let colors = popup.colors;
    let fluent = colors.style == InterfaceStyle::Fluent;
    let inset = popup.backdrop_inset;
    let background = if inset > 0
        && client.right > 2 * inset
        && client.bottom > 2 * inset
        && PatBlt(dc, 0, 0, client.right, client.bottom, BLACKNESS).as_bool()
    {
        rect(
            inset,
            inset,
            client.right - 2 * inset,
            client.bottom - 2 * inset,
        )
    } else {
        client
    };
    // Authentic Windows 11 Quick Settings Flyout layered surface:
    // outer Mica/Flyout canvas (`colors.bg`), elevated Brightness Card (`colors.surface`),
    // Quick Action tiles, and a distinct recessed Footer Strip (`colors.footer_bg`).
    fill(dc, background, colors.bg);
    let width = client.right;
    let foot = px(TOP) + popup.visible as i32 * px(ROW);
    if fluent && popup.visible > 0 {
        let card = rect(
            px(12),
            px(DISPLAY_PANEL_TOP),
            (width - px(24)).max(1),
            (foot + px(3) - px(DISPLAY_PANEL_TOP)).max(1),
        );
        fluent_shape(dc, card, px(8), colors.surface, Some(colors.line), false);
    }
    if fluent {
        // Dedicated Windows 11 Quick Settings footer strip separated by a 1px hairline.
        let inline_h = if popup.inline_controls {
            px(INLINE_ROW)
        } else {
            0
        };
        let footer_strip_top = foot + px(5) + inline_h + px(PRESET_ROW) - px(3);
        if footer_strip_top < client.bottom {
            fill(
                dc,
                rect(
                    0,
                    footer_strip_top,
                    width,
                    (client.bottom - footer_strip_top).max(1),
                ),
                colors.footer_bg,
            );
            fill(dc, rect(0, footer_strip_top, width, 1), colors.line);
        }
    }
    let heading = t("显示器亮度", "Brightness");
    let title = if popup.rows.len() > popup.visible {
        format!(
            "{heading} · {}/{}",
            popup.first + popup.visible,
            popup.rows.len()
        )
    } else {
        heading.into()
    };
    label(
        dc,
        rect(
            px(15),
            px(TITLE_TOP) + px(if fluent { 4 } else { 0 }),
            (width - px(STATUS_RESERVE_RIGHT)).max(px(1)),
            px(TITLE_HEIGHT),
        ),
        &title,
        popup.fonts[1],
        colors.ink,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    label(
        dc,
        rect(
            px(15),
            px(STATUS_TOP),
            (width - px(STATUS_RESERVE_RIGHT)).max(px(1)),
            px(STATUS_HEIGHT),
        ),
        if !popup.theme_message.is_empty() {
            &popup.theme_message
        } else {
            &popup.brightness_message
        },
        popup.fonts[0],
        colors.secondary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    for (index, row) in popup
        .rows
        .iter()
        .skip(popup.first)
        .take(popup.visible)
        .enumerate()
    {
        let y = px(TOP) + index as i32 * px(ROW);
        let row_left = px(if fluent { 22 } else { 15 });
        let pct_right_pad = px(if fluent { 22 } else { 17 });
        label(
            dc,
            rect(
                row_left,
                y + px(if fluent { 3 } else { 0 }),
                (width - row_left - px(64)).max(1),
                px(20),
            ),
            &format!("{} · {}", row.display.name, row.display.channel),
            popup.fonts[0],
            colors.ink,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        let percent = SendMessageW(row.slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0;
        label(
            dc,
            rect(
                width - pct_right_pad - px(48),
                y + px(if fluent { 3 } else { 0 }),
                px(48),
                px(20),
            ),
            &format!("{percent}%"),
            popup.fonts[0],
            colors.secondary,
            DT_RIGHT | DT_SINGLELINE,
        );
        if fluent {
            // Crisp antialiased Windows 11 Quick Settings sun icon beside each brightness slider.
            let icon_cx = px(29) as f32;
            let icon_cy = (y + px(22) + px(29) / 2) as f32;
            let _ = crate::antialias::fluent_icon(
                dc,
                crate::antialias::FluentIcon::Sun,
                icon_cx,
                icon_cy,
                px(15) as f32,
                colors.secondary,
                None,
            );
        }
    }
}

unsafe fn draw_slider_surface(popup: &Popup, control: HWND, dc: HDC) {
    let colors = popup.colors;
    let fluent = colors.style == InterfaceStyle::Fluent;
    let px = |value| pixels(value, popup.dpi);
    let mut area = RECT::default();
    if GetClientRect(control, &mut area).is_err() {
        return;
    }
    let backdrop = if fluent { colors.surface } else { colors.bg };
    fill(dc, area, backdrop);

    let mut channel = RECT::default();
    let mut thumb = RECT::default();
    SendMessageW(
        control,
        TBM_GETCHANNELRECT,
        WPARAM(0),
        LPARAM((&mut channel as *mut RECT) as isize),
    );
    SendMessageW(
        control,
        TBM_GETTHUMBRECT,
        WPARAM(0),
        LPARAM((&mut thumb as *mut RECT) as isize),
    );
    let rail_left = channel.left.clamp(area.left, area.right);
    let rail_right = channel.right.clamp(rail_left, area.right);
    let center_x = ((thumb.left + thumb.right) / 2).clamp(rail_left, rail_right);
    let center_y = ((area.top + area.bottom) / 2).clamp(area.top, area.bottom);
    let rail_h = ((px(4).max(2) + 1) / 2) * 2;
    let rail = rect(
        rail_left,
        center_y - rail_h / 2,
        (rail_right - rail_left).max(1),
        rail_h,
    );
    let enabled = IsWindowEnabled(control).as_bool();
    let dragging = enabled && GetCapture() == control;
    let hot = enabled && !dragging && popup.hot_control == Some(control);
    let accent = if !enabled {
        colors.disabled
    } else if dragging {
        colors.primary_pressed
    } else if hot {
        colors.primary_hover
    } else {
        colors.accent
    };
    fluent_shape(dc, rail, rail_h / 2, colors.track, None, false);
    if center_x > rail.left {
        fluent_shape(
            dc,
            RECT {
                right: center_x.min(rail.right),
                ..rail
            },
            rail_h / 2,
            accent,
            None,
            false,
        );
    }
    let focused = GetFocus() == control;
    if fluent {
        let outer_r = px(9).max(6) as f32;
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
        concentric_circle(
            dc,
            center_x as f32,
            center_y as f32,
            outer_r,
            Some(outer_fill),
            Some(if focused {
                colors.ink
            } else {
                colors.border_elevation
            }),
        );
        concentric_circle(
            dc,
            center_x as f32,
            center_y as f32,
            inner_r,
            Some(accent),
            None,
        );
    } else {
        let thumb_w = px(14).max(8);
        let thumb_h = px(20).max(12);
        fluent_shape(
            dc,
            rect(
                center_x - thumb_w / 2,
                center_y - thumb_h / 2,
                thumb_w,
                thumb_h,
            ),
            px(3),
            colors.surface,
            Some(if focused {
                colors.accent
            } else {
                colors.border
            }),
            false,
        );
    }
}

unsafe fn draw_button_surface(popup: &Popup, control: HWND, dc: HDC, id: i32) {
    let mut area = RECT::default();
    if GetClientRect(control, &mut area).is_err() {
        return;
    }
    let colors = popup.colors;
    let fluent = colors.style == InterfaceStyle::Fluent;
    let px = |value| pixels(value, popup.dpi);
    let enabled = IsWindowEnabled(control).as_bool();
    let focused = GetFocus() == control;
    let state = SendMessageW(control, BM_GETSTATE, WPARAM(0), LPARAM(0)).0 as u32;
    let hot = enabled && ((state & BST_HOT != 0) || popup.hot_control == Some(control));
    let pressed = enabled && (state & BST_PUSHED != 0);
    let is_main_footer = matches!(id, TOGGLE | PHYSICAL | SYSTEM_THEME | SETTINGS);
    let is_detail_footer = matches!(id, DETAIL_REFRESH | DETAIL_RECOVER);
    let is_card_btn = id >= DETAIL_BASE
        || matches!(id, DETAIL_HDR | DETAIL_SDR)
        || (DETAIL_INPUT_BASE..DETAIL_INPUT_BASE + DETAIL_INPUT_COUNT as i32).contains(&id);
    let is_active_tile = enabled && popup.is_active_toggle_tile(id);
    let is_active_footer = enabled && popup.is_active_footer_button(id);
    let is_armed_input = enabled && popup.is_armed_input_pill(id);
    let backdrop = if fluent && (is_main_footer || is_detail_footer) {
        colors.footer_bg
    } else if fluent && is_card_btn {
        colors.surface
    } else {
        colors.bg
    };
    fill(dc, area, backdrop);
    let face = RECT {
        left: area.left + 1,
        top: area.top + 1,
        right: area.right - 1,
        bottom: area.bottom - 1,
    };
    let mut content = area;
    let mut ink = if enabled { colors.ink } else { colors.disabled };
    if id >= DETAIL_BASE {
        // Per-monitor right-side sliders + chevron subtle icon button.
        let bg = if pressed {
            Some(colors.subtle_pressed)
        } else if hot {
            Some(colors.subtle_hover)
        } else {
            None
        };
        if let Some(bg) = bg {
            fluent_shape(dc, face, px(5), bg, focused.then_some(colors.accent), false);
        } else if focused {
            fluent_shape(dc, face, px(5), backdrop, Some(colors.accent), false);
        }
        let icon_color = if !enabled {
            colors.disabled
        } else if hot || pressed || focused {
            colors.ink
        } else {
            colors.secondary
        };
        let _ = crate::antialias::fluent_icon(
            dc,
            crate::antialias::FluentIcon::MonitorControlsChevron,
            (area.left + area.right) as f32 * 0.5,
            (area.top + area.bottom) as f32 * 0.5,
            px(16) as f32,
            icon_color,
            None,
        );
        return;
    } else if id == DETAIL_BACK {
        // WinUI 3 subtle back-arrow icon button.
        let bg = if pressed {
            Some(colors.subtle_pressed)
        } else if hot {
            Some(colors.subtle_hover)
        } else {
            None
        };
        if let Some(bg) = bg {
            fluent_shape(dc, face, px(5), bg, focused.then_some(colors.accent), false);
        } else if focused {
            fluent_shape(dc, face, px(5), backdrop, Some(colors.accent), false);
        }
        let _ = crate::antialias::fluent_icon(
            dc,
            crate::antialias::FluentIcon::BackArrow,
            (area.left + area.right) as f32 * 0.5,
            (area.top + area.bottom) as f32 * 0.5,
            px(15) as f32,
            ink,
            None,
        );
        return;
    } else if id == LINK {
        let checked = state & BST_CHECKED.0 != 0;
        if fluent {
            // Sleek WinUI 3 Quick Settings Toggle Pill with crisp antialiased Link icon!
            let pill_bg = if checked {
                if pressed {
                    colors.primary_pressed
                } else if hot {
                    colors.primary_hover
                } else {
                    colors.primary
                }
            } else if pressed {
                colors.pressed
            } else if hot {
                colors.hover
            } else {
                colors.control
            };
            if checked {
                fluent_shape(
                    dc,
                    face,
                    px(6),
                    pill_bg,
                    Some(if focused { colors.ink } else { pill_bg }),
                    false,
                );
                ink = colors.primary_ink;
            } else if !crate::antialias::elevated_rounded_rect(
                dc,
                face,
                px(6) as f32,
                pill_bg,
                if focused {
                    colors.accent
                } else {
                    colors.border
                },
                if focused {
                    colors.accent
                } else if pressed {
                    colors.border
                } else {
                    colors.border_elevation
                },
                colors.dark,
            ) {
                fluent_shape(dc, face, px(6), pill_bg, Some(colors.border), false);
            }
            let icon_sz = px(13) as f32;
            let icon_cx = area.left as f32 + px(15) as f32;
            let icon_cy = (area.top + area.bottom) as f32 * 0.5;
            let _ = crate::antialias::fluent_icon(
                dc,
                crate::antialias::FluentIcon::Link,
                icon_cx,
                icon_cy,
                icon_sz,
                ink,
                None,
            );
            content.left = area.left + px(24);
            content.right -= px(4);
        } else {
            if pressed || hot {
                fluent_shape(
                    dc,
                    face,
                    px(5),
                    if pressed {
                        colors.subtle_pressed
                    } else {
                        colors.subtle_hover
                    },
                    None,
                    false,
                );
            }
            let box_sz = px(16).max(12);
            let marker = rect(
                area.left + px(5),
                (area.top + area.bottom - box_sz) / 2,
                box_sz,
                box_sz,
            );
            fluent_shape(
                dc,
                marker,
                px(4),
                if checked { colors.primary } else { colors.bg },
                Some(if checked { colors.primary } else { colors.off }),
                false,
            );
            if checked && !crate::antialias::checkmark(dc, marker, colors.primary_ink, popup.dpi) {
                label(
                    dc,
                    marker,
                    "✓",
                    popup.fonts[0],
                    colors.primary_ink,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            content.left = marker.right + px(3);
            if focused
                && SendMessageW(control, WM_QUERYUISTATE, WPARAM(0), LPARAM(0)).0 as u32
                    & UISF_HIDEFOCUS
                    == 0
            {
                let line_width = px(28);
                fill(
                    dc,
                    rect(
                        (content.left + content.right - line_width) / 2,
                        (content.top + content.bottom) / 2 + px(9),
                        line_width,
                        px(1),
                    ),
                    colors.secondary,
                );
            }
        }
    } else if fluent && is_main_footer {
        // Windows 11 Quick Settings footer action buttons with crisp WinUI 3 elevated borders
        // and solid Accent fill when active (`TOGGLE` simulated dark / `SYSTEM_THEME` dark mode).
        let pill_rect = RECT {
            left: area.left + px(1),
            top: area.top + px(3),
            right: area.right - px(1),
            bottom: area.bottom - px(3),
        };
        if is_active_footer {
            let fill_c = if pressed {
                colors.primary_pressed
            } else if hot {
                colors.primary_hover
            } else {
                colors.primary
            };
            ink = colors.primary_ink;
            fluent_shape(
                dc,
                pill_rect,
                px(6),
                fill_c,
                Some(if focused { colors.ink } else { fill_c }),
                false,
            );
        } else {
            let fill_c = if !enabled {
                colors.footer_bg
            } else if pressed {
                colors.pressed
            } else if hot {
                colors.hover
            } else {
                colors.control
            };
            if !crate::antialias::elevated_rounded_rect(
                dc,
                pill_rect,
                px(6) as f32,
                fill_c,
                if !enabled {
                    colors.line
                } else if focused {
                    colors.accent
                } else {
                    colors.border
                },
                if !enabled || pressed {
                    colors.border
                } else if focused {
                    colors.accent
                } else {
                    colors.border_elevation
                },
                colors.dark,
            ) {
                fluent_shape(
                    dc,
                    pill_rect,
                    px(6),
                    fill_c,
                    Some(if focused {
                        colors.accent
                    } else {
                        colors.border
                    }),
                    false,
                );
            }
        }
        use crate::antialias::FluentIcon;
        let footer_icon = match id {
            TOGGLE => Some(FluentIcon::Moon),
            PHYSICAL => Some(FluentIcon::Power),
            SYSTEM_THEME => Some(FluentIcon::Moon),
            SETTINGS => Some(FluentIcon::Settings),
            _ => None,
        };
        if id == SETTINGS {
            // Iconic Win11 Quick Settings bottom-right Gear button!
            let _ = crate::antialias::fluent_icon(
                dc,
                FluentIcon::Settings,
                (area.left + area.right) as f32 * 0.5,
                (area.top + area.bottom) as f32 * 0.5,
                px(16) as f32,
                ink,
                None,
            );
            return;
        }
        if let Some(icon_kind) = footer_icon {
            let caption = text(control);
            let icon_sz = px(13) as f32;
            let gap = px(4);
            let wide_text: Vec<u16> = caption.encode_utf16().collect();
            let old_font = SelectObject(dc, popup.fonts[0]);
            let mut text_size = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &wide_text, &mut text_size);
            SelectObject(dc, old_font);
            let max_w = (area.right - area.left - px(8)).max(1);
            let total_w = (icon_sz.round() as i32 + gap + text_size.cx).min(max_w);
            let start_x =
                (area.left + (area.right - area.left - total_w) / 2).max(area.left + px(4));
            let _ = crate::antialias::fluent_icon(
                dc,
                icon_kind,
                start_x as f32 + icon_sz * 0.5,
                (area.top + area.bottom) as f32 * 0.5,
                icon_sz,
                ink,
                None,
            );
            let text_left = start_x + icon_sz.round() as i32 + gap;
            label(
                dc,
                rect(
                    text_left,
                    area.top,
                    (area.right - text_left - px(3)).max(1),
                    area.bottom - area.top,
                ),
                &caption,
                popup.fonts[0],
                ink,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            return;
        }
    } else if is_active_tile || (!fluent && is_active_footer) {
        // Active Toggle Tile (solid Accent fill!).
        let tile_bg = if pressed {
            colors.primary_pressed
        } else if hot {
            colors.primary_hover
        } else {
            colors.primary
        };
        ink = colors.primary_ink;
        fluent_shape(
            dc,
            face,
            px(if fluent { 6 } else { 3 }),
            tile_bg,
            Some(if focused { colors.ink } else { tile_bg }),
            false,
        );
        content.left += px(4);
        content.right -= px(4);
    } else if fluent {
        // Standard WinUI 3 Quick Settings Elevated Tile.
        let tile_bg = if !enabled {
            backdrop
        } else if pressed {
            colors.pressed
        } else if hot {
            colors.hover
        } else {
            colors.control
        };
        let border_c = if !enabled {
            colors.line
        } else if focused || is_armed_input {
            colors.accent
        } else {
            colors.border
        };
        let bevel_c = if !enabled || pressed {
            colors.border
        } else if focused || is_armed_input {
            colors.accent
        } else {
            colors.border_elevation
        };
        if !crate::antialias::elevated_rounded_rect(
            dc,
            face,
            px(6) as f32,
            tile_bg,
            border_c,
            bevel_c,
            colors.dark,
        ) {
            fluent_shape(dc, face, px(6), tile_bg, Some(border_c), false);
        }
        content.left += px(4);
        content.right -= px(4);
    } else {
        let background = if !enabled {
            colors.bg
        } else if pressed {
            colors.pressed
        } else if hot {
            colors.hover
        } else {
            colors.surface
        };
        fluent_shape(
            dc,
            face,
            px(3),
            background,
            Some(if focused || is_armed_input {
                colors.accent
            } else {
                colors.line
            }),
            false,
        );
        content.left += px(4);
        content.right -= px(4);
    }
    label(
        dc,
        content,
        &text(control),
        popup.fonts[0],
        ink,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
}

unsafe fn animate_open(hwnd: HWND, finish: bool) {
    let (bounds, alpha) = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        let (Some(start), Some(place)) = (popup.open_started, popup.placed) else {
            return;
        };
        let elapsed = start.elapsed();
        if finish || elapsed >= OPEN_DURATION {
            popup.open_started = None;
            let _ = KillTimer(hwnd, TIMER_OPEN);
            (place.bounds, None)
        } else {
            let alpha = opening_alpha(elapsed);
            (
                place.opening_bounds(popup.monitor, popup.dpi, elapsed),
                (alpha < 255).then_some(alpha),
            )
        }
    };
    set_open_layered(hwnd, alpha);
    // Moving an already-painted DWM popup does not require repainting its
    // client surface; SWP_NOREDRAW prevents frame-by-frame motion flicker.
    let _ = SetWindowPos(
        hwnd,
        None,
        bounds.left,
        bounds.top,
        0,
        0,
        SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
    );
}

unsafe fn dismiss_from_keyboard(hwnd: HWND) {
    let Some(popup) = popup_ptr(hwnd).as_ref() else {
        return;
    };
    let (window, focus, owner, guid) = (
        popup.restore_window,
        popup.restore_focus,
        popup.owner,
        popup.guid,
    );
    if GetForegroundWindow() == hwnd {
        let restore_control = IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
            && IsChild(window, focus).as_bool()
            && IsWindowVisible(focus).as_bool();
        if restore_control {
            let _ = SetForegroundWindow(window);
            if GetForegroundWindow() == window {
                let _ = SetFocus(focus);
            }
        } else {
            let icon = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: owner,
                uID: 1,
                uFlags: NIF_GUID,
                guidItem: guid,
                ..Default::default()
            };
            if !Shell_NotifyIconW(NIM_SETFOCUS, &icon).as_bool()
                && IsWindowVisible(window).as_bool()
                && !IsIconic(window).as_bool()
            {
                let _ = SetForegroundWindow(window);
            }
        }
    }
    close(hwnd);
}

unsafe fn move_focus(hwnd: HWND, backwards: bool) {
    let controls: Vec<(HWND, Option<usize>)> = {
        let Some(popup) = popup_ptr(hwnd).as_ref() else {
            return;
        };
        let is_focusable = |control: HWND| {
            !control.0.is_null()
                && GetWindowLongPtrW(control, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0
                && IsWindowEnabled(control).as_bool()
        };
        match &popup.view {
            PopupView::Main => {
                let row_count = if popup.visible == 0 {
                    0
                } else {
                    popup.rows.len()
                };
                let mut list = Vec::new();
                list.push((popup.link, None));
                for (row_idx, row) in popup.rows.iter().take(row_count).enumerate() {
                    list.push((row.slider, Some(row_idx)));
                    if row.display.can_vcp || row.display.hdr_supported {
                        list.push((row.detail_btn, Some(row_idx)));
                    }
                }
                for control in popup.inline_buttons {
                    if is_focusable(control) {
                        list.push((control, None));
                    }
                }
                for control in popup.buttons {
                    if is_focusable(control) {
                        list.push((control, None));
                    }
                }
                list
            }
            PopupView::Detail { .. } => popup
                .detail_controls
                .all()
                .into_iter()
                .filter(|&control| is_focusable(control))
                .map(|control| (control, None))
                .collect(),
        }
    };
    if controls.is_empty() {
        return;
    }
    let current = GetFocus();
    let index = match controls.iter().position(|(handle, _)| *handle == current) {
        Some(index) if backwards => index.checked_sub(1),
        Some(index) if index + 1 < controls.len() => Some(index + 1),
        Some(_) => None,
        None if backwards => Some(controls.len() - 1),
        None => Some(0),
    };
    if let Some(index) = index {
        let (target, row_index) = controls[index];
        let scrolled = {
            let Some(popup) = popup_ptr(hwnd).as_mut() else {
                return;
            };
            let previous = popup.first;
            if let Some(row) = row_index {
                popup.first = popup
                    .first
                    .min(row)
                    .max((row + 1).saturating_sub(popup.visible));
            }
            popup.first != previous
        };
        if scrolled {
            if let Err(error) = layout(hwnd) {
                status(hwnd, &error);
            }
        }
        let _ = SetFocus(target);
    } else {
        let is_detail = popup_ptr(hwnd)
            .as_ref()
            .is_some_and(|popup| matches!(popup.view, PopupView::Detail { .. }));
        if is_detail {
            let wrap = if backwards { controls.len() - 1 } else { 0 };
            let _ = SetFocus(controls[wrap].0);
        } else {
            let _ = PostMessageW(hwnd, WM_KEYBOARD_DISMISS, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn popup_key(hwnd: HWND, key: WPARAM) -> bool {
    if key.0 == usize::from(VK_ESCAPE.0) {
        let is_detail = popup_ptr(hwnd)
            .as_ref()
            .is_some_and(|popup| matches!(popup.view, PopupView::Detail { .. }));
        if is_detail {
            let _ = PostMessageW(hwnd, WM_DETAIL_BACK, WPARAM(0), LPARAM(0));
        } else {
            // Dismiss after any active native control callback unwinds.
            let _ = PostMessageW(hwnd, WM_KEYBOARD_DISMISS, WPARAM(0), LPARAM(0));
        }
        true
    } else if key.0 == usize::from(VK_TAB.0) {
        move_focus(hwnd, GetKeyState(i32::from(VK_SHIFT.0)) < 0);
        true
    } else {
        false
    }
}

unsafe fn detail_slider_target(popup: &Popup, ctrl_id: i32) -> Option<(String, u8, u32)> {
    let PopupView::Detail { state, .. } = &popup.view else {
        return None;
    };
    if state.busy {
        return None;
    }
    let slider = match ctrl_id {
        DETAIL_CONTRAST => state.contrast.as_ref()?,
        DETAIL_VOLUME => state.volume.as_ref()?,
        _ => return None,
    };
    if !slider.writable {
        return None;
    }
    Some((state.device_id.clone(), slider.code, slider.maximum.max(1)))
}

unsafe fn invalidate_detail_view(hwnd: HWND) {
    let _ = RedrawWindow(
        hwnd,
        None,
        None,
        RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
    );
}

unsafe fn commit_detail_slider(hwnd: HWND, ctrl_id: i32, value: u32) {
    let dispatch = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        let PopupView::Detail {
            state, armed_input, ..
        } = &mut popup.view
        else {
            return;
        };
        if state.busy {
            return;
        }
        let slider = match ctrl_id {
            DETAIL_CONTRAST => state.contrast.as_mut(),
            DETAIL_VOLUME => state.volume.as_mut(),
            _ => None,
        };
        let Some(slider) = slider else {
            return;
        };
        if !slider.writable {
            return;
        }
        let clamped = value.min(slider.maximum);
        slider.current = clamped;
        *armed_input = None;
        state.busy = true;
        state.status = t("正在写入显示器属性…", "Applying monitor property…").into();
        Some((state.device_id.clone(), slider.code, clamped))
    };
    if let Some((device_id, code, value)) = dispatch {
        let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
        sync_detail_controls(hwnd);
        invalidate_detail_view(hwnd);
        app::tray_detail_apply_vcp(hwnd, device_id, code, value, None);
    }
}

unsafe fn close_if_inactive(hwnd: HWND) {
    let foreground = GetForegroundWindow();
    let active = if foreground.0.is_null() {
        GetActiveWindow()
    } else {
        foreground
    };
    if active != hwnd {
        close(hwnd);
    }
}

unsafe extern "system" fn control_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    root: usize,
) -> LRESULT {
    let root = HWND(root as *mut _);
    let ctrl_id = GetDlgCtrlID(hwnd);
    let is_slider = is_slider_ctrl(ctrl_id);
    let is_detail_slider = matches!(ctrl_id, DETAIL_CONTRAST | DETAIL_VOLUME);
    match message {
        WM_NCDESTROY => {
            if let Some(popup) = popup_ptr(root).as_mut() {
                if popup.hot_control == Some(hwnd) {
                    popup.hot_control = None;
                }
            }
            let _ = RemoveWindowSubclass(hwnd, Some(control_proc), id);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            validate_child(root, hwnd);
            return LRESULT(0);
        }
        WM_PRINTCLIENT => {
            if let Some(popup) = popup_ptr(root).as_ref() {
                let dc = HDC(wparam.0 as *mut _);
                if !dc.0.is_null() {
                    if is_slider {
                        draw_slider_surface(popup, hwnd, dc);
                    } else {
                        draw_button_surface(popup, hwnd, dc, ctrl_id);
                    }
                    return LRESULT(1);
                }
            }
            return DefSubclassProc(hwnd, message, wparam, lparam);
        }
        WM_SETTEXT if !is_slider => {
            // Prevent BUTTON's WM_SETTEXT from calling GetDC and flashing an
            // unbuffered native bitmap before the root's composed frame paints.
            let result = DefWindowProcW(hwnd, message, wparam, lparam);
            invalidate_child(root, hwnd);
            return result;
        }
        WM_MOUSEMOVE => {
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                ..Default::default()
            };
            let _ = TrackMouseEvent(&mut tracking);
            let prev = popup_ptr(root).as_mut().and_then(|popup| {
                if popup.hot_control == Some(hwnd) {
                    None
                } else {
                    Some(popup.hot_control.replace(hwnd))
                }
            });
            if let Some(old) = prev {
                if let Some(old_hwnd) = old {
                    invalidate_child(root, old_hwnd);
                }
                invalidate_child(root, hwnd);
            }
            return DefSubclassProc(hwnd, message, wparam, lparam);
        }
        WM_MOUSELEAVE => {
            let cleared = popup_ptr(root).as_mut().is_some_and(|popup| {
                if popup.hot_control == Some(hwnd) {
                    popup.hot_control = None;
                    true
                } else {
                    false
                }
            });
            let result = DefSubclassProc(hwnd, message, wparam, lparam);
            if cleared {
                invalidate_child(root, hwnd);
            }
            return result;
        }
        WM_KEYDOWN if popup_key(root, wparam) => return LRESULT(0),
        WM_KEYDOWN if wparam.0 == usize::from(VK_RETURN.0) && !is_slider => {
            if lparam.0 & (1 << 30) == 0 {
                let _ = PostMessageW(hwnd, BM_CLICK, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN if is_slider => {
            if !IsWindowEnabled(hwnd).as_bool() {
                return LRESULT(0);
            }
            let max_val = if is_detail_slider {
                (SendMessageW(hwnd, TBM_GETRANGEMAX, WPARAM(0), LPARAM(0)).0 as i32).max(1)
            } else {
                100
            };
            let mut channel = RECT::default();
            let mut thumb = RECT::default();
            SendMessageW(
                hwnd,
                TBM_GETCHANNELRECT,
                WPARAM(0),
                LPARAM((&mut channel as *mut RECT) as isize),
            );
            SendMessageW(
                hwnd,
                TBM_GETTHUMBRECT,
                WPARAM(0),
                LPARAM((&mut thumb as *mut RECT) as isize),
            );
            if let Some(value) = crate::win::trackbar_click_value(
                crate::win::signed_lparam_x(lparam),
                channel,
                thumb,
                0,
                max_val,
            ) {
                let _ = SetFocus(hwnd);
                SendMessageW(hwnd, TBM_SETPOS, WPARAM(1), LPARAM(value as isize));
                if is_detail_slider {
                    invalidate_detail_view(root);
                    commit_detail_slider(root, ctrl_id, value.max(0) as u32);
                } else {
                    invalidate_slider_row(root, hwnd);
                    if let Some(command) = popup_ptr(root)
                        .as_ref()
                        .and_then(|popup| brightness_command(popup, hwnd))
                    {
                        app::queue_tray_brightness(root, command, true);
                    }
                }
                return LRESULT(0);
            }
        }
        WM_CHAR if matches!(wparam.0 as u16, 9 | 27) || (wparam.0 as u16 == 13 && !is_slider) => {
            return LRESULT(0);
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_UPDATEUISTATE | WM_ENABLE | BM_SETSTATE | BM_SETCHECK
        | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let result = DefSubclassProc(hwnd, message, wparam, lparam);
            invalidate_child(root, hwnd);
            return result;
        }
        TBM_SETPOS if is_slider => {
            let result = DefSubclassProc(hwnd, message, wparam, lparam);
            if is_detail_slider {
                invalidate_detail_view(root);
            } else {
                invalidate_slider_row(root, hwnd);
            }
            return result;
        }
        WM_MOUSEWHEEL if is_slider => {
            if !IsWindowEnabled(hwnd).as_bool() {
                return LRESULT(0);
            }
            let Some(popup) = popup_ptr(root).as_ref() else {
                return LRESULT(0);
            };
            let delta = (wparam.0 >> 16) as i16;
            if delta == 0 {
                return LRESULT(0);
            }
            let direction = if delta > 0 { 1 } else { -1 };
            let direction = if popup.wheel_reverse {
                -direction
            } else {
                direction
            };
            if is_detail_slider {
                let Some((_, _, max_val)) = detail_slider_target(popup, ctrl_id) else {
                    return LRESULT(0);
                };
                let current = SendMessageW(hwnd, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;
                let step = popup.wheel_step.clamp(1, max_val) as i32;
                let target = (current + direction * step).clamp(0, max_val as i32);
                if target != current {
                    SendMessageW(hwnd, TBM_SETPOS, WPARAM(1), LPARAM(target as isize));
                    commit_detail_slider(root, ctrl_id, target as u32);
                }
            } else {
                let current = SendMessageW(hwnd, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;
                let target = (current + direction * popup.wheel_step as i32).clamp(0, 100);
                if target != current {
                    SendMessageW(hwnd, TBM_SETPOS, WPARAM(1), LPARAM(target as isize));
                    invalidate_slider_row(root, hwnd);
                    if let Some(command) = brightness_command(popup, hwnd) {
                        app::queue_tray_brightness(root, command, false);
                    }
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCDESTROY {
        let _ = KillTimer(hwnd, TIMER_OPEN);
        let _ = KillTimer(hwnd, TIMER_CHECK_ACTIVATION);
        let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
        let raw = popup_ptr(hwnd);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !raw.is_null() {
            drop(Box::from_raw(raw));
        }
        app::tray_popup_closed(hwnd);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    // The popup is painted entirely by `paint`. Returning before USER's
    // default erase/frame handling prevents a light class background or
    // non-client border from flashing before the dark palette is ready.
    if message == WM_ERASEBKGND || message == WM_NCPAINT {
        return LRESULT(1);
    }
    if message == WM_DPICHANGED {
        let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
        let controls = {
            let Some(popup) = popup_ptr(hwnd).as_mut() else {
                return LRESULT(0);
            };
            popup.dpi = new_dpi;
            let new_fonts = [
                font(pixels(14, new_dpi), 400),
                font(pixels(18, new_dpi), 600),
            ];
            let old_fonts = std::mem::replace(&mut popup.fonts, new_fonts);
            for old in old_fonts {
                let _ = DeleteObject(old);
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                popup.area = info.rcWork;
                popup.monitor = info.rcMonitor;
            }
            (
                popup.fonts[0],
                std::iter::once(popup.link)
                    .chain(popup.buttons)
                    .chain(popup.inline_buttons)
                    .chain(popup.detail_controls.all())
                    .chain(
                        popup
                            .rows
                            .iter()
                            .flat_map(|row| [row.slider, row.detail_btn]),
                    )
                    .collect::<Vec<_>>(),
            )
        };
        for control in controls.1 {
            SendMessageW(
                control,
                WM_SETFONT,
                WPARAM(controls.0 .0 as usize),
                LPARAM(0),
            );
        }
        if let Err(error) = layout(hwnd) {
            status(hwnd, &error);
        }
        return LRESULT(0);
    }
    if message == WM_TIMER && wparam.0 == TIMER_ARMED_INPUT {
        let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
        let cleared = popup_ptr(hwnd).as_mut().is_some_and(|popup| {
            if let PopupView::Detail { armed_input, .. } = &mut popup.view {
                armed_input.take().is_some()
            } else {
                false
            }
        });
        if cleared {
            invalidate_detail_view(hwnd);
        }
        return LRESULT(0);
    }
    if message == WM_MOUSEWHEEL {
        let delta = (wparam.0 >> 16) as i16;
        if delta == 0 {
            return LRESULT(0);
        }
        enum WheelUpdate {
            None,
            MainRows,
            Detail,
        }
        let update = {
            let Some(popup) = popup_ptr(hwnd).as_mut() else {
                return LRESULT(0);
            };
            match &mut popup.view {
                PopupView::Main => {
                    if popup.visible == 0 || popup.rows.len() <= popup.visible {
                        WheelUpdate::None
                    } else {
                        let first = if delta > 0 {
                            popup.first.saturating_sub(1)
                        } else {
                            (popup.first + 1).min(popup.rows.len() - popup.visible)
                        };
                        if popup.first != first {
                            popup.first = first;
                            WheelUpdate::MainRows
                        } else {
                            WheelUpdate::None
                        }
                    }
                }
                PopupView::Detail { state, scroll, .. } => {
                    let mut client = RECT::default();
                    if GetClientRect(hwnd, &mut client).is_ok() {
                        let dl = detail_layout_for_viewport(
                            client.right,
                            Some(client.bottom),
                            popup.dpi,
                            state,
                            *scroll,
                        );
                        if dl.max_scroll > 0 {
                            let step = pixels(36, popup.dpi).max(1);
                            let next = if delta > 0 {
                                dl.scroll.saturating_sub(step)
                            } else {
                                (dl.scroll + step).min(dl.max_scroll)
                            };
                            if next != *scroll {
                                *scroll = next;
                                WheelUpdate::Detail
                            } else {
                                WheelUpdate::None
                            }
                        } else {
                            WheelUpdate::None
                        }
                    } else {
                        WheelUpdate::None
                    }
                }
            }
        };
        match update {
            WheelUpdate::MainRows => {
                if let Err(error) = layout_rows(hwnd) {
                    status(hwnd, &error);
                }
            }
            WheelUpdate::Detail => {
                if let Err(error) = layout_detail(hwnd) {
                    status(hwnd, &error);
                }
            }
            WheelUpdate::None => {}
        }
        return LRESULT(0);
    }
    let Some(popup) = popup_ptr(hwnd).as_ref() else {
        if message == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                fill(dc, client, COLORREF(0x202020));
            }
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let dc = HDC(wparam.0 as *mut _);
            let bg = if popup.colors.style == InterfaceStyle::Fluent {
                popup.colors.surface
            } else {
                popup.colors.bg
            };
            SetTextColor(dc, popup.colors.ink);
            SetBkColor(dc, bg);
            return LRESULT(popup.bg_brush.0 as isize);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            paint_buffered(hwnd, popup, dc, &ps.rcPaint);
            let _ = EndPaint(hwnd, &ps);
        }
        WM_PRINTCLIENT => {
            let dc = HDC(wparam.0 as *mut _);
            if !dc.0.is_null() {
                paint_scene(hwnd, popup, dc);
                return LRESULT(1);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_NOTIFY => {
            if let Some(header) = (lparam.0 as *const NMHDR)
                .as_ref()
                .filter(|header| header.code == NM_CUSTOMDRAW)
            {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                if draw.dwDrawStage == CDDS_PREPAINT || draw.dwDrawStage == CDDS_PREERASE {
                    // All child visuals are composited atomically inside the root's
                    // offscreen buffer. Skipping native custom-draw prevents direct
                    // GetDC paints from flashing over the popup on hover/click/drag.
                    invalidate_child(hwnd, header.hwndFrom);
                    return LRESULT(CDRF_SKIPDEFAULT as isize);
                }
                return LRESULT(CDRF_DODEFAULT as isize);
            }
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        WM_KEYDOWN if popup_key(hwnd, wparam) => {}
        WM_KEYBOARD_DISMISS => dismiss_from_keyboard(hwnd),
        WM_DETAIL_BACK => back_to_main(hwnd),
        WM_CHECK_ACTIVATION => close_if_inactive(hwnd),
        WM_TIMER if wparam.0 == TIMER_OPEN => animate_open(hwnd, false),
        WM_TIMER if wparam.0 == TIMER_CHECK_ACTIVATION => {
            let _ = KillTimer(hwnd, TIMER_CHECK_ACTIVATION);
            close_if_inactive(hwnd);
        }
        WM_SETTINGCHANGE => animate_open(hwnd, true),
        WM_HSCROLL => {
            let slider = HWND(lparam.0 as *mut _);
            let ctrl_id = GetDlgCtrlID(slider);
            let code = (wparam.0 & 0xffff) as u32;
            if matches!(ctrl_id, DETAIL_CONTRAST | DETAIL_VOLUME) {
                invalidate_detail_view(hwnd);
                if code == TB_ENDTRACK as u32 {
                    let value = SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0))
                        .0
                        .max(0) as u32;
                    commit_detail_slider(hwnd, ctrl_id, value);
                }
            } else {
                invalidate_slider_row(hwnd, slider);
                if matches!(
                    code as usize,
                    TB_THUMBPOSITION | TB_THUMBTRACK | TB_ENDTRACK
                ) {
                    if let Some(command) = brightness_command(popup, slider) {
                        app::queue_tray_brightness(hwnd, command, code == TB_ENDTRACK as u32);
                    }
                }
            }
        }
        WM_COMMAND if (wparam.0 >> 16) as u32 == BN_CLICKED => {
            let id = (wparam.0 & 0xffff) as i32;
            if id == LINK && lparam.0 == popup.link.0 as isize {
                app::set_tray_linked(hwnd, is_linked(popup.link));
            } else if id >= DETAIL_BASE {
                let row_idx = (id - DETAIL_BASE) as usize;
                if let Some(device_id) = popup
                    .rows
                    .get(row_idx)
                    .filter(|row| row.detail_btn.0 as isize == lparam.0)
                    .map(|row| row.display.id.clone())
                {
                    app::tray_open_monitor_detail(hwnd, &device_id);
                }
            } else if id == DETAIL_BACK && lparam.0 == popup.detail_controls.back.0 as isize {
                back_to_main(hwnd);
            } else if id == DETAIL_OPEN_FULL
                && lparam.0 == popup.detail_controls.open_full.0 as isize
            {
                if let PopupView::Detail { state, .. } = &popup.view {
                    let device_id = state.device_id.clone();
                    app::tray_detail_open_full_vcp(hwnd, device_id);
                }
            } else if id == DETAIL_HDR && lparam.0 == popup.detail_controls.hdr.0 as isize {
                if let PopupView::Detail { state, .. } = &popup.view {
                    let device_id = state.device_id.clone();
                    app::tray_detail_toggle_hdr(hwnd, &device_id);
                }
            } else if id == DETAIL_SDR && lparam.0 == popup.detail_controls.sdr.0 as isize {
                if let PopupView::Detail { state, .. } = &popup.view {
                    let device_id = state.device_id.clone();
                    app::tray_detail_open_sdr(hwnd, device_id);
                }
            } else if id == DETAIL_REFRESH && lparam.0 == popup.detail_controls.refresh.0 as isize {
                if let PopupView::Detail { state, .. } = &popup.view {
                    let device_id = state.device_id.clone();
                    app::tray_detail_refresh_vcp(hwnd, device_id);
                }
            } else if id == DETAIL_RECOVER && lparam.0 == popup.detail_controls.recover.0 as isize {
                if let PopupView::Detail { state, .. } = &popup.view {
                    let device_id = state.device_id.clone();
                    app::tray_detail_recover_vcp(hwnd, device_id);
                }
            } else if (DETAIL_INPUT_BASE..DETAIL_INPUT_BASE + DETAIL_INPUT_COUNT as i32)
                .contains(&id)
            {
                let idx = (id - DETAIL_INPUT_BASE) as usize;
                if popup.detail_controls.inputs[idx].0 as isize == lparam.0 {
                    handle_detail_input_click(hwnd, idx);
                }
            } else if ACTIONS
                .iter()
                .zip(popup.buttons)
                .any(|((action, _), control)| *action == id && lparam.0 == control.0 as isize)
                || INLINE_ACTIONS
                    .iter()
                    .zip(popup.inline_buttons)
                    .any(|((action, _), control)| *action == id && lparam.0 == control.0 as isize)
            {
                let _ = PostMessageW(
                    popup.owner,
                    app::WM_TRAY_ACTION,
                    WPARAM(id as usize),
                    LPARAM(hwnd.0 as isize),
                );
            }
        }
        WM_ACTIVATE => {
            let _ = KillTimer(hwnd, TIMER_CHECK_ACTIVATION);
            if (wparam.0 & 0xffff) == WA_INACTIVE as usize {
                let mut cursor = POINT::default();
                // WM_ACTIVATE can arrive before the active window changes. A
                // tray button press also needs time for Explorer's release callback.
                let waiting_for_tray =
                    GetCursorPos(&mut cursor).is_ok() && PtInRect(&popup.anchor, cursor).as_bool();
                let delay = if waiting_for_tray {
                    GetDoubleClickTime()
                } else {
                    ACTIVATION_SETTLE_MS
                };
                if SetTimer(hwnd, TIMER_CHECK_ACTIVATION, delay, None) == 0 {
                    let _ = PostMessageW(hwnd, WM_CHECK_ACTIVATION, WPARAM(0), LPARAM(0));
                }
            }
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
        }
        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
    }
    LRESULT(0)
}

unsafe fn create_control(
    hwnd: HWND,
    id: i32,
    text: &str,
    class: PCWSTR,
    style: u32,
    colors: theme::Palette,
    font: HFONT,
) -> Result<HWND, String> {
    // Keep native children hidden until the themed parent has its final
    // geometry. Creating visible controls at 1x1 can expose a light frame
    // before SetWindowTheme and the first complete paint.
    let visibility = WINDOW_STYLE(0);
    let control = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(wide(text).as_ptr()),
        WINDOW_STYLE((WS_CHILD | WS_TABSTOP | visibility).0 | style),
        0,
        0,
        0,
        0,
        hwnd,
        HMENU(id as usize as *mut _),
        instance(),
        None,
    )
    .map_err(|error| error.to_string())?;
    SendMessageW(control, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
    apply_native_theme(control, colors.dark);
    if !SetWindowSubclass(control, Some(control_proc), 1, hwnd.0 as usize).as_bool() {
        let _ = DestroyWindow(control);
        return Err("无法设置托盘控件的键盘导航".into());
    }
    Ok(control)
}

unsafe fn apply_native_theme(control: HWND, dark: bool) {
    let scheme = if dark {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };
    let _ = SetWindowTheme(control, scheme, PCWSTR::null());
}

unsafe fn apply_window_colors(hwnd: HWND, colors: theme::Palette) {
    let dark = BOOL::from(colors.dark);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const BOOL).cast(),
        std::mem::size_of_val(&dark) as u32,
    );
    // The popup owns its entire client surface. Letting DWM paint a default
    // frame leaves an unexplained gray outline around the controls in either
    // interface style, especially when the system backdrop is enabled.
    let border = if colors.style == InterfaceStyle::Fluent {
        colors.line
    } else {
        COLORREF(DWMWA_COLOR_NONE)
    };
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        (&border as *const COLORREF).cast(),
        std::mem::size_of::<COLORREF>() as u32,
    );
}

unsafe fn extend_system_backdrop(hwnd: HWND, dpi: u32) -> i32 {
    let apply = |material: DWM_SYSTEMBACKDROP_TYPE| {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&material as *const DWM_SYSTEMBACKDROP_TYPE).cast(),
            std::mem::size_of_val(&material) as u32,
        )
    };
    if !theme::system_transparency_enabled() || apply(DWMSBT_TRANSIENTWINDOW).is_err() {
        return 0;
    }
    // Keep the system material on the popup surface, but do not extend the
    // DWM frame into the client area. The extension exposed a translucent
    // strip around the content that appeared as an unexplained gray border.
    let _ = dpi;
    0
}

pub unsafe fn show(
    owner: HWND,
    guid: GUID,
    cfg: &Config,
    test: bool,
    opening: Opening<'_>,
) -> Result<HWND, String> {
    let test_area = crate::panel::test_workarea(test)?;
    register("SOGTrayPopup", Some(proc), HBRUSH::default())?;
    let (restore_window, restore_focus) = if test {
        (HWND::default(), HWND::default())
    } else {
        let window = GetForegroundWindow();
        let focus = if GetWindowThreadProcessId(window, None) == GetCurrentThreadId() {
            GetFocus()
        } else {
            HWND::default()
        };
        (window, focus)
    };
    let (anchor, area, monitor) = if let Some(area) = test_area {
        (rect(area.right - 24, area.bottom - 1, 1, 1), area, area)
    } else {
        let icon = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: owner,
            uID: 1,
            guidItem: guid,
        };
        let anchor = if let Ok(anchor) = Shell_NotifyIconGetRect(&icon) {
            anchor
        } else {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor).map_err(|error| format!("无法定位托盘图标：{error}"))?;
            rect(cursor.x - 16, cursor.y - 16, 32, 32)
        };
        let monitor = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("无法读取托盘所在显示器的工作区".into());
        }
        (anchor, info.rcWork, info.rcMonitor)
    };
    // Omit WS_CLIPCHILDREN so the root's single offscreen buffer composites the
    // background, labels, sliders, and buttons in one atomic BitBlt without flicker.
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        w!("SOGTrayPopup"),
        w!("ShyDisplay"),
        WS_POPUP,
        area.left + (area.right - area.left) / 2,
        area.top + (area.bottom - area.top) / 2,
        1,
        1,
        owner,
        None,
        instance(),
        None,
    )
    .map_err(|error| error.to_string())?;
    let dpi = GetDpiForWindow(hwnd).max(96);
    let colors = theme::palette_for(
        cfg.theme.is_dark(opening.windows_dark),
        cfg.interface_style,
        test,
    );
    let fluent = colors.style == InterfaceStyle::Fluent;
    let system_material = !test && cfg.tray_material == TrayMaterial::System;
    apply_window_colors(hwnd, colors);
    let _ = SetWindowPos(
        hwnd,
        None,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
    );
    if fluent {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&DWMWCP_ROUND as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
    let backdrop_inset = if system_material {
        extend_system_backdrop(hwnd, dpi)
    } else {
        0
    };
    let bg_color = colors.bg;
    let mut popup = Box::new(Popup {
        owner,
        guid,
        link: HWND::default(),
        buttons: [HWND::default(); ACTIONS.len()],
        inline_buttons: [HWND::default(); INLINE_ACTIONS.len()],
        detail_controls: DetailControls::default(),
        view: PopupView::Main,
        presets: available_presets(opening.presets),
        rows: Vec::new(),
        first: 0,
        visible: 0,
        monitor,
        area,
        anchor,
        dpi,
        backdrop_inset,
        colors,
        bg_brush: CreateSolidBrush(bg_color),
        fonts: [font(pixels(13, dpi), 400), font(pixels(15, dpi), 600)],
        message: String::new(),
        brightness_message: String::new(),
        theme_message: String::new(),
        automation_enabled: opening.automation_enabled,
        inline_controls: opening.inline_controls,
        gamma_dim_enabled: opening.gamma_dim_enabled,
        hdr_supported: opening.hdr_supported,
        hdr_enabled: opening.hdr_enabled,
        hdr_pending: opening.hdr_pending,
        simulated_dark: opening.simulated_dark,
        windows_dark: opening.windows_dark,
        theme_pending: opening.theme_pending,
        wheel_step: opening.wheel_step.clamp(1, 100),
        wheel_reverse: opening.wheel_reverse,
        restore_window,
        restore_focus,
        placed: None,
        open_started: (!test && cfg.interface_motion && crate::win::animations_enabled())
            .then(Instant::now),
        hot_control: None,
        buffered: BufferedPaintInit().is_ok(),
        test_mode: test,
    });
    let body = popup.fonts[0];
    let created = (|| {
        popup.link = create_control(
            hwnd,
            LINK,
            t("联动", "Link"),
            w!("BUTTON"),
            BS_AUTOCHECKBOX as u32,
            colors,
            body,
        )?;
        SendMessageW(
            popup.link,
            BM_SETCHECK,
            WPARAM(usize::from(cfg.brightness_linked)),
            LPARAM(0),
        );
        for (index, (id, title)) in ACTIONS.into_iter().enumerate() {
            let title = popup.action_text(id, title);
            popup.buttons[index] = create_control(
                hwnd,
                id,
                title,
                w!("BUTTON"),
                BS_PUSHBUTTON as u32,
                colors,
                body,
            )?;
            if id == SYSTEM_THEME && popup.theme_pending {
                let _ = EnableWindow(popup.buttons[index], false);
            }
        }
        for (index, (id, title)) in INLINE_ACTIONS.into_iter().enumerate() {
            let title = popup.inline_action_text(id, title);
            popup.inline_buttons[index] = create_control(
                hwnd,
                id,
                title,
                w!("BUTTON"),
                BS_PUSHBUTTON as u32,
                colors,
                body,
            )?;
            if id == HDR_TOGGLE && (!popup.hdr_supported || popup.hdr_pending) {
                let _ = EnableWindow(popup.inline_buttons[index], false);
            }
        }
        popup.detail_controls.back = create_control(
            hwnd,
            DETAIL_BACK,
            t("返回", "Back"),
            w!("BUTTON"),
            BS_PUSHBUTTON as u32,
            colors,
            body,
        )?;
        popup.detail_controls.open_full = create_control(
            hwnd,
            DETAIL_OPEN_FULL,
            t("完整属性", "Full"),
            w!("BUTTON"),
            BS_PUSHBUTTON as u32,
            colors,
            body,
        )?;
        popup.detail_controls.contrast = create_control(
            hwnd,
            DETAIL_CONTRAST,
            t("对比度", "Contrast"),
            TRACKBAR_CLASSW,
            TBS_HORZ | TBS_NOTICKS | TBS_FIXEDLENGTH,
            colors,
            body,
        )?;
        SendMessageW(
            popup.detail_controls.contrast,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM(100 << 16),
        );
        popup.detail_controls.volume = create_control(
            hwnd,
            DETAIL_VOLUME,
            t("音量", "Volume"),
            TRACKBAR_CLASSW,
            TBS_HORZ | TBS_NOTICKS | TBS_FIXEDLENGTH,
            colors,
            body,
        )?;
        SendMessageW(
            popup.detail_controls.volume,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM(100 << 16),
        );
        for idx in 0..DETAIL_INPUT_COUNT {
            popup.detail_controls.inputs[idx] = create_control(
                hwnd,
                DETAIL_INPUT_BASE + idx as i32,
                "",
                w!("BUTTON"),
                BS_PUSHBUTTON as u32,
                colors,
                body,
            )?;
        }
        popup.detail_controls.hdr = create_control(
            hwnd,
            DETAIL_HDR,
            t("HDR", "HDR"),
            w!("BUTTON"),
            BS_PUSHBUTTON as u32,
            colors,
            body,
        )?;
        popup.detail_controls.sdr = create_control(
            hwnd,
            DETAIL_SDR,
            t("SDR 白级", "SDR White"),
            w!("BUTTON"),
            BS_PUSHBUTTON as u32,
            colors,
            body,
        )?;
        popup.detail_controls.refresh = create_control(
            hwnd,
            DETAIL_REFRESH,
            t("刷新读数", "Refresh"),
            w!("BUTTON"),
            BS_PUSHBUTTON as u32,
            colors,
            body,
        )?;
        popup.detail_controls.recover = create_control(
            hwnd,
            DETAIL_RECOVER,
            t("恢复原值", "Recover"),
            w!("BUTTON"),
            BS_PUSHBUTTON as u32,
            colors,
            body,
        )?;
        Ok::<_, String>(())
    })();
    if let Err(error) = created {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    let link = popup.link;
    let raw = Box::into_raw(popup);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
    if let Err(error) = set_contents(hwnd, opening.contents, &[]) {
        let _ = DestroyWindow(hwnd);
        return Err(error);
    }
    if test_area.is_none() {
        // Cloak across ShowWindow + focus + first complete paint so DWM reveals
        // a fully painted, settled first frame with zero blank/focus flash.
        let cloak = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&cloak as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            let _ = SetFocus(link);
        }
        let _ = RedrawWindow(
            hwnd,
            None,
            None,
            RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW | RDW_NOERASE,
        );
        if let Some(popup) = popup_ptr(hwnd).as_mut() {
            if popup.open_started.is_some() {
                if SetTimer(hwnd, TIMER_OPEN, OPEN_TICK_MS, None) != 0 {
                    popup.open_started = Some(Instant::now());
                    set_open_layered(hwnd, Some(opening_alpha(Duration::ZERO)));
                } else {
                    popup.open_started = None;
                    set_open_layered(hwnd, None);
                    if let Some(place) = popup.placed {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            place.bounds.left,
                            place.bounds.top,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
                        );
                    }
                }
            }
        }
        let uncloak = BOOL(0);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&uncloak as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
    Ok(hwnd)
}

pub unsafe fn status(hwnd: HWND, message: &str) {
    brightness_status(hwnd, message);
}

pub unsafe fn brightness_status(hwnd: HWND, message: &str) {
    if let Some(popup) = popup_ptr(hwnd).as_mut() {
        let formatted = format_brightness_status(message);
        if popup.brightness_message == formatted && popup.theme_message.is_empty() {
            return;
        }
        popup.brightness_message = formatted;
        popup.theme_message.clear();
        if !matches!(popup.view, PopupView::Main) {
            return;
        }
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let px = |value| pixels(value, popup.dpi);
            let area = rect(
                px(15),
                px(STATUS_TOP),
                (client.right - px(STATUS_RESERVE_RIGHT)).max(1),
                px(STATUS_HEIGHT),
            );
            let _ = RedrawWindow(
                hwnd,
                Some(&area),
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
            );
        } else {
            let _ = RedrawWindow(
                hwnd,
                None,
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
            );
        }
    }
}

fn format_brightness_status(message: &str) -> String {
    let Some(start) = message.find("耗时") else {
        return message.into();
    };
    let suffix = message[start + "耗时".len()..].trim();
    let Some(end) = suffix.find("ms") else {
        return message.into();
    };
    let duration = suffix[..end].trim();
    if duration.is_empty() {
        return message.into();
    }
    format!("亮度更新耗时 {duration} ms")
}

pub unsafe fn preset_id(hwnd: HWND, action: i32) -> Option<String> {
    let popup = popup_ptr(hwnd).as_ref()?;
    let index = ACTIONS[1..PRESET_ACTIONS]
        .iter()
        .position(|(id, _)| *id == action)?;
    popup.presets.get(index).map(|(id, _)| id.clone())
}

pub unsafe fn set_presets(hwnd: HWND, presets: &[BrightnessPreset]) {
    let changed = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        let presets = available_presets(presets);
        if popup.presets != presets {
            popup.presets = presets;
            true
        } else {
            false
        }
    };
    if changed {
        if let Err(error) = layout(hwnd) {
            status(hwnd, &error);
        }
    }
}

pub unsafe fn set_automation_enabled(hwnd: HWND, enabled: bool) {
    let label = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        if popup.automation_enabled == enabled {
            return;
        }
        popup.automation_enabled = enabled;
        popup.automation_button_text()
    };
    if let Ok(button) = GetDlgItem(hwnd, AUTOMATION) {
        set_text(button, label);
        invalidate_child(hwnd, button);
    }
}

pub unsafe fn set_gamma_dim_enabled(hwnd: HWND, enabled: bool) {
    let label = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        if popup.gamma_dim_enabled == enabled {
            return;
        }
        popup.gamma_dim_enabled = enabled;
        popup.gamma_button_text()
    };
    if let Ok(button) = GetDlgItem(hwnd, GAMMA_TOGGLE) {
        set_text(button, label);
        invalidate_child(hwnd, button);
    }
}

pub unsafe fn set_hdr_state(
    hwnd: HWND,
    supported: bool,
    enabled: bool,
    pending: bool,
    message: Option<&str>,
) {
    let (label, dpi, in_main, status_changed) = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        popup.hdr_supported = supported;
        popup.hdr_enabled = enabled;
        popup.hdr_pending = pending;
        let status_changed = if let Some(msg) = message {
            let changed = popup.theme_message != msg;
            popup.theme_message = msg.into();
            changed
        } else {
            false
        };
        (
            popup.hdr_button_text(),
            popup.dpi,
            matches!(popup.view, PopupView::Main),
            status_changed,
        )
    };
    if let Ok(button) = GetDlgItem(hwnd, HDR_TOGGLE) {
        let _ = EnableWindow(button, supported && !pending);
        set_text(button, label);
        invalidate_child(hwnd, button);
    }
    if in_main && status_changed {
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let px = |value| pixels(value, dpi);
            let area = rect(
                px(15),
                px(STATUS_TOP),
                (client.right - px(STATUS_RESERVE_RIGHT)).max(1),
                px(STATUS_HEIGHT),
            );
            let _ = RedrawWindow(
                hwnd,
                Some(&area),
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
            );
        }
    }
}

pub unsafe fn set_simulated_dark(hwnd: HWND, dark: bool) {
    let changed = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        if popup.simulated_dark == dark {
            false
        } else {
            popup.simulated_dark = dark;
            true
        }
    };
    if changed {
        if let Ok(button) = GetDlgItem(hwnd, TOGGLE) {
            invalidate_child(hwnd, button);
        }
    }
}

unsafe fn sync_detail_controls(hwnd: HWND) {
    let Some(popup) = popup_ptr(hwnd).as_ref() else {
        return;
    };
    let PopupView::Detail { state, .. } = &popup.view else {
        return;
    };
    let controls = popup.detail_controls;
    let capture = GetCapture();
    set_text(controls.open_full, t("完整属性", "Full"));
    let _ = EnableWindow(controls.open_full, state.can_vcp);

    if let Some(c) = &state.contrast {
        let max_val = c.maximum.max(1);
        SendMessageW(
            controls.contrast,
            TBM_SETRANGE,
            WPARAM(0),
            LPARAM((max_val as isize) << 16),
        );
        if capture != controls.contrast {
            SendMessageW(
                controls.contrast,
                TBM_SETPOS,
                WPARAM(1),
                LPARAM(c.current.min(max_val) as isize),
            );
        }
        let _ = EnableWindow(controls.contrast, c.writable && !state.busy);
    }

    if let Some(v) = &state.volume {
        let max_val = v.maximum.max(1);
        SendMessageW(
            controls.volume,
            TBM_SETRANGE,
            WPARAM(0),
            LPARAM((max_val as isize) << 16),
        );
        if capture != controls.volume {
            SendMessageW(
                controls.volume,
                TBM_SETPOS,
                WPARAM(1),
                LPARAM(v.current.min(max_val) as isize),
            );
        }
        let _ = EnableWindow(controls.volume, v.writable && !state.busy);
    }

    if let Some(input) = &state.input_source {
        for (idx, btn) in controls.inputs.into_iter().enumerate() {
            if let Some((_, label)) = input.options.get(idx) {
                set_text(btn, label);
                let _ = EnableWindow(btn, input.writable && !state.busy);
            }
        }
    }

    set_text(
        controls.hdr,
        if state.hdr_pending {
            t("HDR…", "HDR…")
        } else {
            t("HDR", "HDR")
        },
    );
    let _ = EnableWindow(controls.hdr, state.hdr_supported && !state.hdr_pending);
    set_text(controls.sdr, t("SDR 白级", "SDR White"));
    let _ = EnableWindow(
        controls.sdr,
        state.hdr_supported && state.hdr_enabled && !state.hdr_pending,
    );
    set_text(controls.refresh, t("刷新读数", "Refresh"));
    let _ = EnableWindow(controls.refresh, state.can_vcp && !state.busy);
    set_text(controls.recover, t("恢复原值", "Recover"));
    let _ = EnableWindow(
        controls.recover,
        state.can_vcp && state.pending_recovery && !state.busy,
    );
}

unsafe fn handle_detail_input_click(hwnd: HWND, idx: usize) {
    enum InputAction {
        Armed(bool),
        Commit {
            device_id: String,
            target: u32,
            expected_current: Option<u32>,
        },
    }
    let action = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        let PopupView::Detail {
            state, armed_input, ..
        } = &mut popup.view
        else {
            return;
        };
        if state.busy {
            return;
        }
        let Some(input) = state.input_source.as_ref() else {
            return;
        };
        if !input.writable {
            return;
        }
        let Some(&(target_code, _)) = input.options.get(idx) else {
            return;
        };
        if input.current == Some(target_code) {
            *armed_input = None;
            InputAction::Armed(false)
        } else if armed_input
            .is_some_and(|(code, at)| code == target_code && at.elapsed() <= INPUT_ARM_TIMEOUT)
        {
            *armed_input = None;
            state.busy = true;
            state.status = t("正在切换输入源…", "Switching input source…").into();
            InputAction::Commit {
                device_id: state.device_id.clone(),
                target: target_code,
                expected_current: input.current,
            }
        } else {
            *armed_input = Some((target_code, Instant::now()));
            InputAction::Armed(true)
        }
    };
    match action {
        InputAction::Armed(true) => {
            let _ = SetTimer(
                hwnd,
                TIMER_ARMED_INPUT,
                INPUT_ARM_TIMEOUT.as_millis() as u32,
                None,
            );
            invalidate_detail_view(hwnd);
        }
        InputAction::Armed(false) => {
            let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
            invalidate_detail_view(hwnd);
        }
        InputAction::Commit {
            device_id,
            target,
            expected_current,
        } => {
            let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
            sync_detail_controls(hwnd);
            invalidate_detail_view(hwnd);
            app::tray_detail_apply_vcp(hwnd, device_id, 0x60, target, expected_current);
        }
    }
}

unsafe fn back_to_main(hwnd: HWND) {
    let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
    let link = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        if matches!(popup.view, PopupView::Main) {
            return;
        }
        popup.view = PopupView::Main;
        popup.link
    };
    if let Err(error) = layout(hwnd) {
        status(hwnd, &error);
    }
    if !link.0.is_null() {
        let _ = SetFocus(link);
    }
}

pub unsafe fn show_detail(hwnd: HWND, detail: MonitorDetailState) {
    if !IsWindow(hwnd).as_bool() {
        return;
    }
    let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
    let back_btn = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        popup.view = PopupView::Detail {
            state: detail,
            armed_input: None,
            scroll: 0,
        };
        popup.detail_controls.back
    };
    sync_detail_controls(hwnd);
    let _ = layout(hwnd);
    if !back_btn.0.is_null() {
        let _ = SetFocus(back_btn);
    }
}

pub unsafe fn update_detail(hwnd: HWND, detail: MonitorDetailState) {
    if !IsWindow(hwnd).as_bool() {
        return;
    }
    let (matched, disarmed) = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        if let PopupView::Detail {
            state, armed_input, ..
        } = &mut popup.view
        {
            if !same_detail_device(&state.device_id, &detail.device_id) {
                (false, false)
            } else {
                let keep_armed = armed_input.filter(|(code, at)| {
                    at.elapsed() <= INPUT_ARM_TIMEOUT
                        && detail.input_source.as_ref().is_some_and(|input| {
                            input.writable
                                && input.current != Some(*code)
                                && input.options.iter().any(|(c, _)| c == code)
                        })
                });
                let disarmed = armed_input.is_some() && keep_armed.is_none();
                *state = detail;
                *armed_input = keep_armed;
                (true, disarmed)
            }
        } else {
            (false, false)
        }
    };
    if disarmed {
        let _ = KillTimer(hwnd, TIMER_ARMED_INPUT);
    }
    if matched {
        sync_detail_controls(hwnd);
        let _ = layout(hwnd);
    }
}

pub unsafe fn active_detail_device(hwnd: HWND) -> Option<String> {
    if !IsWindow(hwnd).as_bool() {
        return None;
    }
    let popup = popup_ptr(hwnd).as_ref()?;
    match &popup.view {
        PopupView::Detail { state, .. } => Some(state.device_id.clone()),
        PopupView::Main => None,
    }
}

pub unsafe fn refresh_locale(hwnd: HWND) {
    if !IsWindow(hwnd).as_bool() {
        return;
    }
    let labels = {
        let Some(popup) = popup_ptr(hwnd).as_ref() else {
            return;
        };
        let mut updates = vec![(popup.link, t("联动", "Link"))];
        for (index, (id, fallback)) in ACTIONS.into_iter().enumerate() {
            if matches!(id, AUTOMATION | SYSTEM_THEME | TOGGLE | PHYSICAL | SETTINGS) {
                updates.push((popup.buttons[index], popup.action_text(id, fallback)));
            }
        }
        for (index, (id, fallback)) in INLINE_ACTIONS.into_iter().enumerate() {
            updates.push((
                popup.inline_buttons[index],
                popup.inline_action_text(id, fallback),
            ));
        }
        updates.push((popup.detail_controls.open_full, t("完整属性", "Full")));
        updates.push((popup.detail_controls.hdr, t("HDR", "HDR")));
        updates.push((popup.detail_controls.sdr, t("SDR 白级", "SDR White")));
        updates.push((popup.detail_controls.refresh, t("刷新读数", "Refresh")));
        updates.push((popup.detail_controls.recover, t("恢复原值", "Recover")));
        updates
    };
    for (control, label) in labels {
        set_text(control, label);
    }
    let _ = layout(hwnd);
}

pub unsafe fn theme_status(hwnd: HWND, pending: bool, message: &str) {
    let (title, dpi, in_main) = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        popup.theme_message = message.into();
        popup.theme_pending = pending;
        (
            popup.theme_button_text(),
            popup.dpi,
            matches!(popup.view, PopupView::Main),
        )
    };
    if let Ok(button) = GetDlgItem(hwnd, SYSTEM_THEME) {
        let _ = EnableWindow(button, !pending);
        set_text(button, title);
        invalidate_child(hwnd, button);
    }
    if in_main {
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let px = |value| pixels(value, dpi);
            let area = rect(
                px(15),
                px(STATUS_TOP),
                (client.right - px(STATUS_RESERVE_RIGHT)).max(1),
                px(STATUS_HEIGHT),
            );
            let _ = RedrawWindow(
                hwnd,
                Some(&area),
                None,
                RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
            );
        }
    }
}

pub unsafe fn set_theme(hwnd: HWND, preference: Theme, windows_dark: Option<bool>) {
    let (title, colors, dark, controls, windows_dark_changed) = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        let mut windows_dark_changed = false;
        if let Some(dark) = windows_dark {
            windows_dark_changed = popup.windows_dark != dark;
            popup.windows_dark = dark;
        }
        let dark = preference.is_dark(popup.windows_dark);
        let colors = theme::palette_for(dark, popup.colors.style, popup.test_mode);
        let colors_changed = popup.colors != colors;
        popup.colors = colors;
        if colors_changed {
            let old = std::mem::replace(&mut popup.bg_brush, CreateSolidBrush(colors.bg));
            let _ = DeleteObject(old);
        }
        let title = popup.theme_button_text();
        let controls = colors_changed.then(|| {
            std::iter::once(popup.link)
                .chain(popup.buttons)
                .chain(popup.inline_buttons)
                .chain(popup.detail_controls.all())
                .chain(
                    popup
                        .rows
                        .iter()
                        .flat_map(|row| [row.slider, row.detail_btn]),
                )
                .collect::<Vec<_>>()
        });
        (title, colors, dark, controls, windows_dark_changed)
    };
    if let Ok(button) = GetDlgItem(hwnd, SYSTEM_THEME) {
        if text(button) != title {
            set_text(button, title);
            invalidate_child(hwnd, button);
        } else if windows_dark_changed {
            invalidate_child(hwnd, button);
        }
    }
    if let Some(controls) = controls {
        apply_window_colors(hwnd, colors);
        for control in controls {
            apply_native_theme(control, dark);
        }
        let _ = RedrawWindow(
            hwnd,
            None,
            None,
            RDW_INVALIDATE | RDW_NOERASE | RDW_NOCHILDREN | RDW_UPDATENOW,
        );
    }
}

pub unsafe fn set_contents(
    hwnd: HWND,
    contents: &Contents,
    queued_references: &[String],
) -> Result<(), String> {
    let (rebuild, mut reflow, in_main, colors, body_font) = {
        let Some(popup) = popup_ptr(hwnd).as_ref() else {
            return Ok(());
        };
        let rebuild = popup
            .rows
            .iter()
            .map(|row| &row.display.id)
            .ne(contents.displays.iter().map(|display| &display.id));
        let reflow = rebuild || popup.placed.is_none();
        (
            rebuild,
            reflow,
            matches!(popup.view, PopupView::Main),
            popup.colors,
            popup.fonts[0],
        )
    };
    let mut label_changed_sliders = Vec::new();
    if rebuild {
        let mut rows = Vec::with_capacity(contents.displays.len());
        for (index, display) in contents.displays.iter().enumerate() {
            let slider = create_control(
                hwnd,
                SLIDER_BASE + index as i32,
                &display.name,
                TRACKBAR_CLASSW,
                TBS_HORZ | TBS_NOTICKS | TBS_FIXEDLENGTH,
                colors,
                body_font,
            );
            let slider = match slider {
                Ok(slider) => slider,
                Err(error) => {
                    for Row {
                        slider, detail_btn, ..
                    } in rows
                    {
                        let _ = DestroyWindow(slider);
                        let _ = DestroyWindow(detail_btn);
                    }
                    return Err(format!("无法显示亮度滑块：{error}"));
                }
            };
            let detail_btn = create_control(
                hwnd,
                DETAIL_BASE + index as i32,
                "",
                w!("BUTTON"),
                BS_PUSHBUTTON as u32,
                colors,
                body_font,
            );
            let detail_btn = match detail_btn {
                Ok(btn) => btn,
                Err(error) => {
                    let _ = DestroyWindow(slider);
                    for Row {
                        slider, detail_btn, ..
                    } in rows
                    {
                        let _ = DestroyWindow(slider);
                        let _ = DestroyWindow(detail_btn);
                    }
                    return Err(format!("无法显示显示器快捷属性按钮：{error}"));
                }
            };
            SendMessageW(slider, TBM_SETRANGE, WPARAM(1), LPARAM(100 << 16));
            rows.push(Row {
                display: display.clone(),
                slider,
                detail_btn,
            });
        }
        let previous = {
            let Some(popup) = popup_ptr(hwnd).as_mut() else {
                for Row {
                    slider, detail_btn, ..
                } in rows
                {
                    let _ = DestroyWindow(slider);
                    let _ = DestroyWindow(detail_btn);
                }
                return Ok(());
            };
            std::mem::replace(&mut popup.rows, rows)
        };
        for row in previous {
            let _ = DestroyWindow(row.slider);
            let _ = DestroyWindow(row.detail_btn);
        }
    } else {
        let (renamed, detail_cap_changed): (Vec<(HWND, String, bool)>, bool) = {
            let Some(popup) = popup_ptr(hwnd).as_mut() else {
                return Ok(());
            };
            let mut cap_changed = false;
            let list = popup
                .rows
                .iter_mut()
                .zip(&contents.displays)
                .map(|(row, display)| {
                    let had_detail = row.display.can_vcp || row.display.hdr_supported;
                    let has_detail = display.can_vcp || display.hdr_supported;
                    if had_detail != has_detail {
                        cap_changed = true;
                    }
                    let changed =
                        row.display.name != display.name || row.display.channel != display.channel;
                    row.display.clone_from(display);
                    (row.slider, display.name.clone(), changed)
                })
                .collect();
            (list, cap_changed)
        };
        if detail_cap_changed {
            reflow = true;
        }
        for (slider, name, changed) in renamed {
            set_text(slider, &name);
            if changed {
                label_changed_sliders.push(slider);
            }
        }
    }
    let status_changed = if let Some(popup) = popup_ptr(hwnd).as_mut() {
        let formatted = format_brightness_status(&contents.message);
        let changed = popup.brightness_message != formatted;
        popup.message.clone_from(&contents.message);
        popup.brightness_message = formatted;
        changed
    } else {
        false
    };
    sync_sliders(hwnd, queued_references);
    if !in_main {
        return Ok(());
    }
    if reflow {
        layout(hwnd)?;
    } else {
        for slider in label_changed_sliders {
            invalidate_slider_row(hwnd, slider);
        }
        if status_changed {
            if let Some(popup) = popup_ptr(hwnd).as_ref() {
                let mut client = RECT::default();
                if GetClientRect(hwnd, &mut client).is_ok() {
                    let px = |value| pixels(value, popup.dpi);
                    let area = rect(
                        px(15),
                        px(STATUS_TOP),
                        (client.right - px(STATUS_RESERVE_RIGHT)).max(1),
                        px(STATUS_HEIGHT),
                    );
                    let _ = RedrawWindow(
                        hwnd,
                        Some(&area),
                        None,
                        RDW_INVALIDATE | RDW_NOCHILDREN | RDW_NOERASE,
                    );
                }
            }
        }
    }
    Ok(())
}

unsafe fn is_linked(link: HWND) -> bool {
    SendMessageW(link, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize
}

pub unsafe fn set_linked(hwnd: HWND, linked: bool) {
    if let Some(link) = popup_ptr(hwnd).as_ref().map(|popup| popup.link) {
        if linked != is_linked(link) {
            SendMessageW(link, BM_SETCHECK, WPARAM(usize::from(linked)), LPARAM(0));
            invalidate_child(hwnd, link);
        }
    }
}

unsafe fn brightness_command(popup: &Popup, slider: HWND) -> Option<BrightnessCommand> {
    let row = popup.rows.iter().find(|row| row.slider == slider)?;
    let value = SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as u32;
    let reference = row.display.id.clone();
    let (device_ids, action) = if is_linked(popup.link) {
        (
            popup
                .rows
                .iter()
                .map(|row| row.display.id.clone())
                .collect(),
            BrightnessAction::LinkedPercent {
                reference,
                target: value,
            },
        )
    } else {
        (vec![reference], BrightnessAction::SetPercent(value))
    };
    Some(BrightnessCommand {
        device_ids,
        property: "brightness".into(),
        action,
    })
}

pub unsafe fn confirm(
    hwnd: HWND,
    writes: &[BrightnessWrite],
    message: &str,
    queued_references: &[String],
) {
    let exists = {
        let Some(popup) = popup_ptr(hwnd).as_mut() else {
            return;
        };
        for row in &mut popup.rows {
            row.display.confirm(writes);
        }
        true
    };
    if exists {
        sync_sliders(hwnd, queued_references);
        status(hwnd, message);
    }
}

pub unsafe fn revert_sliders(hwnd: HWND, message: &str) {
    let updates: Vec<_> = {
        let Some(popup) = popup_ptr(hwnd).as_ref() else {
            return;
        };
        popup
            .rows
            .iter()
            .map(|row| (row.slider, row.display.percent as isize))
            .collect()
    };
    let mut changed = Vec::new();
    for (slider, percent) in updates {
        if SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 != percent {
            SendMessageW(slider, TBM_SETPOS, WPARAM(1), LPARAM(percent));
            changed.push(slider);
        }
    }
    for slider in changed {
        invalidate_slider_row(hwnd, slider);
    }
    status(hwnd, message);
}

unsafe fn sync_sliders(hwnd: HWND, queued_references: &[String]) {
    let Some(popup) = popup_ptr(hwnd).as_ref() else {
        return;
    };
    let capture = GetCapture();
    let updates: Vec<_> = popup
        .rows
        .iter()
        .filter(|row| {
            row.slider != capture
                && !queued_references
                    .iter()
                    .any(|id| same_brightness_display(id, &row.display.id))
        })
        .map(|row| (row.slider, row.display.percent as isize))
        .collect();
    let mut changed = Vec::new();
    for (slider, percent) in updates {
        if SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 != percent {
            SendMessageW(slider, TBM_SETPOS, WPARAM(1), LPARAM(percent));
            changed.push(slider);
        }
    }
    for slider in changed {
        invalidate_slider_row(hwnd, slider);
    }
}

pub unsafe fn close(hwnd: HWND) {
    if IsWindow(hwnd).as_bool() {
        let _ = DestroyWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_named_presets_fit_above_the_footer_at_each_dpi() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip| pixels(dip, dpi);
            let width = px(MIN_WIDTH) - 2 * px(1);
            let top = px(TOP) + px(5);
            let areas = action_areas(width, top, dpi, 5).map(Option::unwrap);
            let (presets, footer_with_settings) = areas.split_at(PRESET_ACTIONS);
            let footer = &footer_with_settings[..3];
            for row in [presets, footer] {
                assert_eq!(row[0].left, px(14));
                assert!(row
                    .windows(2)
                    .all(|pair| pair[1].left - pair[0].right == px(6)));
                assert!(row
                    .iter()
                    .all(|area| area.top == row[0].top && area.bottom - area.top == px(44)));
            }
            assert_eq!(presets[4].right, width - px(14));
            assert_eq!(footer[2].right, width - px(14) - px(52) - px(6));
            assert_eq!(footer_with_settings[3].right, width - px(14));
            assert!(presets
                .iter()
                .all(|area| area.right - area.left >= 2 * px(14) + 2 * px(4)));
            assert!(footer[..3]
                .iter()
                .all(|area| area.right - area.left >= 4 * px(14) + 2 * px(4)));
            assert_eq!(footer[0].top, top + px(PRESET_ROW));
            assert!(footer[0].bottom <= px(TOP) + footer_height(dpi, true));

            let empty = action_areas(width, top, dpi, 0);
            assert!(empty[0].is_some());
            assert!(empty[1..PRESET_ACTIONS].iter().all(Option::is_none));
            assert_eq!(empty[PRESET_ACTIONS].unwrap().top, top + px(PRESET_ROW));
            assert!(empty[PRESET_ACTIONS].unwrap().bottom <= px(TOP) + footer_height(dpi, false));
        }
    }

    #[test]
    fn status_region_is_separate_from_the_first_display_row() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip| pixels(dip, dpi);
            let status_bottom = px(STATUS_TOP + STATUS_HEIGHT);
            let panel_top = px(DISPLAY_PANEL_TOP);
            let first_row_top = px(TOP);
            assert!(
                status_bottom < panel_top,
                "status bottom {status_bottom} overlaps display panel {panel_top} at {dpi} dpi"
            );
            assert!(first_row_top > panel_top);
            assert!(panel_top - status_bottom >= px(3) - 1);
        }
    }

    #[test]
    fn linked_control_stays_above_display_panel() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip| pixels(dip, dpi);
            let link_top = px(4);
            let link_bottom = link_top + px(30);
            assert!(
                link_bottom < px(DISPLAY_PANEL_TOP),
                "linked control bottom {link_bottom} enters panel at {dpi} dpi"
            );
            assert!(link_top >= px(TITLE_TOP));
        }
    }

    #[test]
    fn brightness_status_keeps_only_elapsed_time_for_success_messages() {
        assert_eq!(
            format_brightness_status("亮度已更新：确认 1 个显示器，耗时 246 ms"),
            "亮度更新耗时 246 ms"
        );
        assert_eq!(
            format_brightness_status("亮度部分完成：确认 2 个，失败 1 个，耗时 81 ms"),
            "亮度更新耗时 81 ms"
        );
        assert_eq!(
            format_brightness_status("亮度更新失败：DDC/CI 无响应"),
            "亮度更新失败：DDC/CI 无响应"
        );
        assert_eq!(
            format_brightness_status("亮度已更新：确认 1 个显示器，耗时 0 ms"),
            "亮度更新耗时 0 ms"
        );
    }

    #[test]
    fn title_and_status_reserve_distinct_vertical_regions() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip| pixels(dip, dpi);
            assert!(
                px(TITLE_TOP + TITLE_HEIGHT) <= px(STATUS_TOP),
                "title reaches status at {dpi} dpi"
            );
            assert!(
                px(STATUS_TOP + STATUS_HEIGHT) < px(DISPLAY_PANEL_TOP),
                "status reaches panel at {dpi} dpi"
            );
        }
    }

    fn assert_inside(bounds: RECT, work: RECT, dpi: u32) {
        let margin = pixels(WORK_MARGIN, dpi);
        assert!(bounds.left >= work.left + margin);
        assert!(bounds.top >= work.top + margin);
        assert!(bounds.right <= work.right - margin);
        assert!(bounds.bottom <= work.bottom - margin);
    }

    #[test]
    fn anchors_inward_from_each_reserved_taskbar_edge() {
        let monitor = rect(0, 0, 1920, 1080);
        let cases = [
            (
                Edge::Bottom,
                rect(0, 0, 1920, 1032),
                rect(1888, 1040, 24, 24),
            ),
            (Edge::Top, rect(0, 48, 1920, 1032), rect(1888, 16, 24, 24)),
            (Edge::Left, rect(48, 0, 1872, 1080), rect(8, 1010, 24, 24)),
            (
                Edge::Right,
                rect(0, 0, 1872, 1080),
                rect(1888, 1010, 24, 24),
            ),
        ];
        for (edge, area, anchor) in cases {
            let place = placement(monitor, area, anchor, 96, 3, footer_height(96, true)).unwrap();
            assert_inside(place.bounds, area, 96);
            assert_eq!(place.visible_rows, 3);
            let bounds = place.bounds;
            match edge {
                Edge::Bottom => assert_eq!(bounds.bottom, area.bottom - WORK_MARGIN),
                Edge::Top => assert_eq!(bounds.top, area.top + WORK_MARGIN),
                Edge::Left => assert_eq!(bounds.left, area.left + WORK_MARGIN),
                Edge::Right => assert_eq!(bounds.right, area.right - WORK_MARGIN),
            }
        }
    }

    #[test]
    fn uses_scaled_bounds_on_a_negative_coordinate_monitor() {
        let monitor = rect(-1600, -1200, 1600, 1000);
        let area = rect(-1600, -1200, 1600, 944);
        let anchor = rect(-55, -243, 28, 28);
        let place = placement(monitor, area, anchor, 144, 3, footer_height(144, true)).unwrap();
        assert_inside(place.bounds, area, 144);
        assert_eq!(place.visible_rows, 3);
        assert_eq!(
            (
                place.bounds.left,
                place.bounds.top,
                place.bounds.right,
                place.bounds.bottom
            ),
            (-579, -755, -9, -265),
        );
    }

    #[test]
    fn follows_autohidden_bar_and_keeps_clear_of_a_cursor_fallback() {
        let monitor = rect(0, 0, 1280, 800);
        let anchor = rect(1, 665, 24, 24);
        let footer = footer_height(96, true);
        let place = placement(monitor, monitor, anchor, 96, 3, footer).unwrap();
        assert_inside(place.bounds, monitor, 96);
        assert_eq!(place.bounds.left, anchor.right + ANCHOR_GAP);
        assert_eq!(place.visible_rows, 3);

        let narrow = rect(0, 0, 330, 570);
        let cursor = rect(102, 235, 20, 20);
        let place = placement(narrow, narrow, cursor, 96, 3, footer).unwrap();
        assert_inside(place.bounds, narrow, 96);
        assert_eq!(place.bounds.bottom, cursor.top - ANCHOR_GAP);
        assert_eq!(place.visible_rows, 1);
    }

    #[test]
    fn limits_visible_rows_without_clipping_the_footer() {
        let monitor = rect(0, 0, 800, 350);
        let anchor = rect(763, 322, 24, 24);
        let area = rect(0, 0, 800, 312);
        let footer = footer_height(96, true);
        let place = placement(monitor, area, anchor, 96, 20, footer).unwrap();
        assert_inside(place.bounds, area, 96);
        assert_eq!(place.visible_rows, 2);
        assert_eq!(
            place.bounds.bottom - place.bounds.top,
            TOP + footer + 2 * ROW
        );

        let short = rect(0, 0, 800, 220);
        let anchor = rect(763, 203, 24, 12);
        let place = placement(short, short, anchor, 96, 3, footer).unwrap();
        assert_inside(place.bounds, short, 96);
        assert_eq!(place.visible_rows, 0);
        assert_eq!(place.bounds.bottom - place.bounds.top, TOP + footer);
        assert!(placement(short, rect(0, 0, 800, 160), anchor, 96, 3, footer).is_none());
    }

    #[test]
    fn opening_moves_in_from_the_tray_and_preserves_final_bounds() {
        let area = rect(-1600, -1000, 1600, 1000);
        let bounds = rect(-1000, -620, 570, 405);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            let place = Placement {
                bounds,
                visible_rows: 3,
                edge,
            };
            let first = place.opening_bounds(area, 144, Duration::ZERO);
            let eased = place.opening_bounds(area, 144, OPEN_DURATION / 2);
            let full_offset = pixels(OPEN_TRAVEL_DIP, 144);
            let (dx, dy) = edge.toward_anchor(full_offset);
            assert_eq!(first, rect(bounds.left + dx, bounds.top + dy, 570, 405));
            let mid_offset = (full_offset as f32 * 0.5_f32.powi(4)).round() as i32;
            assert_eq!(
                (eased.left - bounds.left, eased.top - bounds.top),
                edge.toward_anchor(mid_offset),
            );
            assert_eq!(place.opening_bounds(area, 144, OPEN_DURATION), bounds);
            assert_eq!(place.opening_bounds(area, 144, OPEN_DURATION * 2), bounds);
        }

        let left_edge = Placement {
            bounds: rect(area.left + 2, -620, 570, 405),
            visible_rows: 3,
            edge: Edge::Left,
        };
        assert_eq!(
            left_edge.opening_bounds(area, 144, Duration::ZERO).left,
            area.left
        );
    }

    #[test]
    fn opening_alpha_ramps_smoothly_to_opaque() {
        let start = opening_alpha(Duration::ZERO);
        let mid = opening_alpha(OPEN_FADE_DURATION / 2);
        let end = opening_alpha(OPEN_FADE_DURATION);
        assert!(start > 0 && start < 64);
        assert!(mid > start && mid < 255);
        assert_eq!(end, 255);
        assert_eq!(opening_alpha(OPEN_DURATION), 255);
    }

    #[test]
    fn bottom_edge_animation_can_enter_the_taskbar_strip_before_settling() {
        let monitor = rect(0, 0, 1920, 1080);
        let work = rect(0, 0, 1920, 1040);
        let place = Placement {
            bounds: rect(675, 635, 570, 405),
            visible_rows: 3,
            edge: Edge::Bottom,
        };
        let opening = place.opening_bounds(monitor, 96, Duration::ZERO);
        assert_eq!(opening.left, place.bounds.left);
        assert!(opening.top > place.bounds.top);
        assert!(opening.bottom <= monitor.bottom);
        assert_eq!(place.opening_bounds(work, 96, OPEN_DURATION), place.bounds);
    }

    #[test]
    fn zero_presets_still_fits_automation_and_all_four_bottom_buttons_inside_footer() {
        for dpi in [96, 120, 144, 192] {
            let width = pixels(WIDTH, dpi);
            let foot_h = footer_height(dpi, false);
            let top = pixels(TOP + ROW, dpi);
            let total_h = top + foot_h;
            let areas = action_areas(width, top, dpi, 0);
            assert!(areas[0].is_some(), "automation button must be laid out");
            for (idx, area) in areas.iter().enumerate().skip(PRESET_ACTIONS) {
                let button = area.expect("bottom action button must exist");
                assert!(
                    button.bottom <= total_h,
                    "dpi {dpi} button {idx} bottom {} exceeded popup height {total_h}",
                    button.bottom
                );
            }
        }
    }

    #[test]
    fn four_inline_actions_fit_cleanly_at_each_dpi() {
        assert_eq!(INLINE_ACTIONS.len(), 4);
        assert_eq!(INLINE_ACTIONS[0].0, VCP_PANEL);
        assert_eq!(INLINE_ACTIONS[1].0, SDR_PANEL);
        assert_eq!(INLINE_ACTIONS[2].0, HDR_TOGGLE);
        assert_eq!(INLINE_ACTIONS[3].0, GAMMA_TOGGLE);
        for dpi in [96, 120, 144, 192] {
            let px = |dip| pixels(dip, dpi);
            let width = px(WIDTH);
            let y = px(TOP + ROW + 5);
            let areas = inline_action_areas(width, y, dpi);
            assert_eq!(areas[0].left, px(14));
            assert_eq!(areas[3].right, width - px(14));
            for pair in areas.windows(2) {
                assert_eq!(pair[1].left - pair[0].right, px(6));
            }
            for area in areas {
                assert_eq!(area.top, y);
                assert_eq!(area.bottom - area.top, px(34));
                assert!(area.right - area.left >= px(60));
            }
        }
    }

    #[test]
    fn monitor_detail_layout_fits_all_sections_without_overlap_across_dpis() {
        let detail = MonitorDetailState {
            device_id: "ddc:sim-external".into(),
            display_name: "External Display".into(),
            channel: "DDC/CI · HDR".into(),
            loading: false,
            busy: false,
            can_vcp: true,
            hdr_supported: true,
            hdr_enabled: true,
            hdr_pending: false,
            contrast: Some(VcpSliderState {
                code: 0x12,
                current: 50,
                maximum: 100,
                writable: true,
            }),
            volume: Some(VcpSliderState {
                code: 0x62,
                current: 20,
                maximum: 100,
                writable: true,
            }),
            input_source: Some(InputSourceState {
                current: Some(0x11),
                options: vec![
                    (0x11, "HDMI 1".into()),
                    (0x12, "HDMI 2".into()),
                    (0x0F, "DP 1".into()),
                    (0x1B, "USB-C".into()),
                ],
                writable: true,
            }),
            pending_recovery: false,
            status: "已从缓存载入".into(),
        };
        let monitor = rect(0, 0, 1920, 1080);
        let work = rect(0, 0, 1920, 1032);
        let anchor = rect(1888, 1040, 24, 24);
        for dpi in [96, 120, 144, 192] {
            let width = pixels(WIDTH, dpi);
            let dl = detail_layout(width, dpi, &detail);
            assert!(dl.back.right < dl.title.left);
            assert!(dl.title.right < dl.open_full.unwrap().left);
            assert!(dl.card.top >= dl.subtitle.bottom);
            let c_sld = dl.contrast_slider.unwrap();
            let v_lbl = dl.volume_label.unwrap();
            let v_sld = dl.volume_slider.unwrap();
            let i_lbl = dl.input_label.unwrap();
            let h_lbl = dl.hdr_label.unwrap();
            let hdr_btn = dl.hdr_btn.unwrap();
            let sdr_btn = dl.sdr_btn.unwrap();
            assert!(c_sld.bottom <= v_lbl.top);
            assert!(v_sld.bottom <= i_lbl.top);
            assert!(dl.input_pills[0].unwrap().bottom < dl.input_pills[3].unwrap().top);
            assert!(dl.input_pills[3].unwrap().bottom <= h_lbl.top);
            assert!(hdr_btn.right < sdr_btn.left);
            assert!(sdr_btn.bottom <= dl.card.bottom);
            assert!(dl.card.bottom < dl.status_rect.top);
            assert!(dl.status_rect.bottom < dl.footer_top.unwrap());
            assert!(dl.refresh_btn.unwrap().right < dl.recover_btn.unwrap().left);
            assert!(dl.recover_btn.unwrap().bottom <= dl.total_height);

            let place = placement_for_height(monitor, work, anchor, dpi, dl.total_height).unwrap();
            assert_inside(place.bounds, work, dpi);
            assert_eq!(place.bounds.bottom, work.bottom - pixels(WORK_MARGIN, dpi));
        }
    }

    #[test]
    fn row_slider_geometry_reserves_detail_button_inside_card() {
        for dpi in [96, 120, 144, 192] {
            let width = pixels(WIDTH, dpi);
            let y = pixels(TOP + 22, dpi);
            let (sx, sw, btn) = row_slider_geometry(width, y, dpi, true, true);
            let btn = btn.expect("detail button rect");
            assert!(sx + sw < btn.left);
            assert!(btn.right < width - pixels(12, dpi));

            let (_, sw_plain, btn_plain) = row_slider_geometry(width, y, dpi, true, false);
            assert!(btn_plain.is_none());
            assert!(sw_plain > sw);
        }
    }

    #[test]
    fn slider_and_detail_control_id_ranges_are_disjoint() {
        assert!(!is_slider_ctrl(LINK));
        assert!(!is_slider_ctrl(HDR_TOGGLE));
        assert!(is_slider_ctrl(SLIDER_BASE));
        assert!(is_slider_ctrl(SLIDER_BASE + 5));
        assert!(is_slider_ctrl(DETAIL_CONTRAST));
        assert!(is_slider_ctrl(DETAIL_VOLUME));
        assert!(!is_slider_ctrl(DETAIL_BASE));
        assert!(!is_slider_ctrl(DETAIL_BASE + 3));
        assert!(!is_slider_ctrl(DETAIL_HDR));
    }

    #[test]
    fn active_tile_and_footer_states_highlight_all_toggleable_controls() {
        let detail = MonitorDetailState {
            device_id: "ddc:sim-external".into(),
            display_name: "External".into(),
            channel: "DDC/CI".into(),
            loading: false,
            busy: false,
            can_vcp: true,
            hdr_supported: true,
            hdr_enabled: true,
            hdr_pending: false,
            contrast: None,
            volume: None,
            input_source: Some(InputSourceState {
                current: Some(0x12),
                options: vec![(0x11, "HDMI 1".into()), (0x12, "HDMI 2".into())],
                writable: true,
            }),
            pending_recovery: false,
            status: String::new(),
        };
        assert!(active_tile_state(AUTOMATION, true, false, false, None));
        assert!(!active_tile_state(AUTOMATION, false, true, true, None));
        assert!(active_tile_state(GAMMA_TOGGLE, false, true, false, None));
        assert!(active_tile_state(HDR_TOGGLE, false, false, true, None));
        assert!(!active_tile_state(VCP_PANEL, true, true, true, None));
        assert!(active_tile_state(
            DETAIL_HDR,
            false,
            false,
            false,
            Some(&detail)
        ));
        assert!(!active_tile_state(
            DETAIL_INPUT_BASE,
            false,
            false,
            false,
            Some(&detail)
        ));
        assert!(active_tile_state(
            DETAIL_INPUT_BASE + 1,
            false,
            false,
            false,
            Some(&detail)
        ));

        assert!(active_footer_state(TOGGLE, true, false));
        assert!(!active_footer_state(TOGGLE, false, true));
        assert!(active_footer_state(SYSTEM_THEME, false, true));
        assert!(!active_footer_state(SYSTEM_THEME, true, false));
        assert!(!active_footer_state(PHYSICAL, true, true));
        assert!(!active_footer_state(SETTINGS, true, true));
    }

    #[test]
    fn monitor_detail_at_192_dpi_on_1366x768_pins_header_status_and_footer_with_scroll() {
        let detail = MonitorDetailState {
            device_id: "ddc:sim-external".into(),
            display_name: "External Display".into(),
            channel: "DDC/CI · HDR".into(),
            loading: false,
            busy: false,
            can_vcp: true,
            hdr_supported: true,
            hdr_enabled: true,
            hdr_pending: false,
            contrast: Some(VcpSliderState {
                code: 0x12,
                current: 50,
                maximum: 100,
                writable: true,
            }),
            volume: Some(VcpSliderState {
                code: 0x62,
                current: 20,
                maximum: 100,
                writable: true,
            }),
            input_source: Some(InputSourceState {
                current: Some(0x11),
                options: vec![
                    (0x11, "HDMI 1".into()),
                    (0x12, "HDMI 2".into()),
                    (0x0F, "DP 1".into()),
                    (0x1B, "USB-C".into()),
                ],
                writable: true,
            }),
            pending_recovery: false,
            status: "已从缓存载入".into(),
        };
        let dpi = 192;
        let monitor = rect(0, 0, 1366, 768);
        let work = rect(0, 0, 1366, 720);
        let anchor = rect(1330, 730, 24, 24);
        let width_est = pixels(WIDTH, dpi)
            .min(work.right - work.left - 2 * pixels(WORK_MARGIN, dpi))
            .max(pixels(MIN_WIDTH, dpi));
        let ideal = detail_layout(width_est, dpi, &detail);
        let place = placement_for_height(monitor, work, anchor, dpi, ideal.total_height).unwrap();
        assert_inside(place.bounds, work, dpi);
        let bounds_w = place.bounds.right - place.bounds.left;
        let bounds_h = place.bounds.bottom - place.bounds.top;

        let top_dl = detail_layout_for_viewport(bounds_w, Some(bounds_h), dpi, &detail, 0);
        assert!(top_dl.max_scroll > 0);
        assert_eq!(top_dl.scroll, 0);
        assert!(top_dl.back.top >= 0 && top_dl.back.bottom <= top_dl.card.top);
        assert!(top_dl.title.bottom <= top_dl.card.top);
        assert!(top_dl.subtitle.bottom <= top_dl.card.top);
        assert!(top_dl.card.bottom < top_dl.status_rect.top);
        assert!(top_dl.status_rect.bottom < top_dl.footer_top.unwrap());
        let refresh = top_dl.refresh_btn.unwrap();
        let recover = top_dl.recover_btn.unwrap();
        assert!(refresh.top >= top_dl.footer_top.unwrap());
        assert!(refresh.bottom <= bounds_h);
        assert!(recover.bottom <= bounds_h);
        assert!(top_dl.total_height <= bounds_h);

        let bottom_dl =
            detail_layout_for_viewport(bounds_w, Some(bounds_h), dpi, &detail, top_dl.max_scroll);
        assert_eq!(bottom_dl.scroll, top_dl.max_scroll);
        assert_eq!(bottom_dl.card, top_dl.card);
        assert_eq!(bottom_dl.status_rect, top_dl.status_rect);
        assert_eq!(bottom_dl.refresh_btn, top_dl.refresh_btn);
        assert_eq!(bottom_dl.recover_btn, top_dl.recover_btn);
        let hdr_btn = bottom_dl.hdr_btn.unwrap();
        assert!(hdr_btn.top >= bottom_dl.card_viewport.top);
        assert!(hdr_btn.bottom <= bottom_dl.card_viewport.bottom);
    }

    #[test]
    fn narrow_english_labels_and_proportional_inline_widths_prevent_truncation() {
        for dpi in [96, 120, 144, 192] {
            let narrow_w = pixels(MIN_WIDTH, dpi);
            let areas = inline_action_areas(narrow_w, pixels(TOP + ROW + 5, dpi), dpi);
            assert!(areas[0].right - areas[0].left > areas[1].right - areas[1].left);
            assert!(areas[3].right - areas[3].left > areas[2].right - areas[2].left);
            assert_eq!(areas[0].left, pixels(14, dpi));
            assert_eq!(areas[3].right, narrow_w - pixels(14, dpi));
        }
        assert_eq!(
            inline_action_label(VCP_PANEL, false, false, Locale::En),
            "Advanced"
        );
        assert_eq!(
            inline_action_label(VCP_PANEL, false, true, Locale::En),
            "Props"
        );
        assert_eq!(
            inline_action_label(GAMMA_TOGGLE, false, false, Locale::En),
            "Ultra Dim"
        );
        assert_eq!(
            inline_action_label(GAMMA_TOGGLE, false, true, Locale::En),
            "Dim+"
        );
        assert_eq!(theme_action_label(false, false, Locale::En), "Dark mode");
        assert_eq!(theme_action_label(false, true, Locale::En), "Dark");
    }
}
