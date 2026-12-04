use std::{
    mem::size_of,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::PWSTR,
    Foundation::AsyncStatus,
    Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as MediaManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    },
    Win32::{
        Foundation::{BOOL, HWND, LPARAM, POINT, RECT},
        Graphics::{
            Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
            Gdi::{ClientToScreen, EnumDisplayMonitors, HDC, HMONITOR},
        },
        System::{
            RemoteDesktop::{
                WTSActive, WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx,
                WTSINFOEXW, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
                WTS_SESSIONSTATE_UNLOCK,
            },
            WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            Shell::{
                SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
            },
            WindowsAndMessaging::{
                GetClassNameW, GetClientRect, GetDesktopWindow, GetForegroundWindow,
                GetShellWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
                IsWindowVisible, IsZoomed, GWL_STYLE, WS_CAPTION, WS_THICKFRAME,
            },
        },
    },
};

pub fn last_input_tick() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { GetLastInputInfo(&mut info) }
        .as_bool()
        .then_some(info.dwTime)
}

/// Read the current interactive session before its first WTS notification.
pub fn session_locked() -> Option<bool> {
    let mut buffer = PWSTR::null();
    let mut bytes = 0;
    unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
        .ok()?;
        if buffer.is_null() {
            return None;
        }
        let state = (bytes as usize >= size_of::<WTSINFOEXW>())
            .then(|| buffer.0.cast::<WTSINFOEXW>().read_unaligned())
            .filter(|info| info.Level == 1)
            .and_then(|info| {
                let level = info.Data.WTSInfoExLevel1;
                if level.SessionState != WTSActive {
                    return Some(true);
                }
                match level.SessionFlags as u32 {
                    WTS_SESSIONSTATE_LOCK => Some(true),
                    WTS_SESSIONSTATE_UNLOCK => Some(false),
                    _ => None,
                }
            });
        WTSFreeMemory(buffer.0.cast());
        state
    }
}

pub fn foreground_fullscreen() -> bool {
    unsafe {
        let window = GetForegroundWindow();
        if window.0.is_null()
            || window == GetDesktopWindow()
            || window == GetShellWindow()
            || !IsWindowVisible(window).as_bool()
            || IsIconic(window).as_bool()
        {
            return false;
        }
        let mut process = 0;
        if GetWindowThreadProcessId(window, Some(&mut process)) == 0
            || process == std::process::id()
        {
            return false;
        }
        let mut class = [0; 64];
        let class_len = GetClassNameW(window, &mut class).max(0) as usize;
        if [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
        ]
        .iter()
        .any(|name| name.encode_utf16().eq(class[..class_len].iter().copied()))
        {
            return false;
        }

        let mut cloaked = 0_u32;
        if DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }
        let mut bounds = RECT::default();
        if DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut bounds as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
            && GetWindowRect(window, &mut bounds).is_err()
        {
            return false;
        }
        if let Ok(state) = SHQueryUserNotificationState() {
            if matches!(state, QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE) {
                return true;
            }
        }
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        // A maximized framed window (including custom-chrome browsers/editors
        // extending client area over non-client) on a taskbarless monitor is
        // maximized, not fullscreen.
        if IsZoomed(window).as_bool()
            && (style & (WS_CAPTION.0 | WS_THICKFRAME.0)) == (WS_CAPTION.0 | WS_THICKFRAME.0)
        {
            return false;
        }
        // A maximized framed window may fill a monitor when the taskbar is
        // hidden. Require its client surface to cover the monitor as well.
        if style & WS_CAPTION.0 == WS_CAPTION.0 {
            let Some(client) = client_screen_bounds(window) else {
                return false;
            };
            bounds = RECT {
                left: bounds.left.max(client.left),
                top: bounds.top.max(client.top),
                right: bounds.right.min(client.right),
                bottom: bounds.bottom.min(client.bottom),
            };
        }
        let mut check = MonitorCoverage {
            bounds,
            fullscreen: false,
        };
        // Window and monitor bounds are in physical pixels in the application's
        // per-monitor-aware thread. The callback is synchronous.
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(check_monitor),
            LPARAM((&mut check as *mut MonitorCoverage) as isize),
        );
        check.fullscreen && GetForegroundWindow() == window
    }
}

unsafe fn client_screen_bounds(window: HWND) -> Option<RECT> {
    let mut client = RECT::default();
    GetClientRect(window, &mut client).ok()?;
    let mut top_left = POINT {
        x: client.left,
        y: client.top,
    };
    let mut bottom_right = POINT {
        x: client.right,
        y: client.bottom,
    };
    if !ClientToScreen(window, &mut top_left).as_bool()
        || !ClientToScreen(window, &mut bottom_right).as_bool()
    {
        return None;
    }
    Some(RECT {
        left: top_left.x,
        top: top_left.y,
        right: bottom_right.x,
        bottom: bottom_right.y,
    })
}

struct MonitorCoverage {
    bounds: RECT,
    fullscreen: bool,
}

unsafe extern "system" fn check_monitor(
    _monitor: HMONITOR,
    _dc: HDC,
    monitor: *mut RECT,
    context: LPARAM,
) -> BOOL {
    let check = &mut *(context.0 as *mut MonitorCoverage);
    if let Some(rect) = monitor.as_ref() {
        check.fullscreen = covers_monitor(check.bounds, *rect);
    }
    BOOL::from(!check.fullscreen)
}

fn covers_monitor(bounds: RECT, monitor: RECT) -> bool {
    monitor.right > monitor.left
        && monitor.bottom > monitor.top
        && bounds.left <= monitor.left
        && bounds.top <= monitor.top
        && bounds.right >= monitor.right
        && bounds.bottom >= monitor.bottom
}

const MEDIA_REFRESH_MS: u64 = 1_000;
const MEDIA_FAILURE_RETRY_MS: u64 = 5_000;
const MEDIA_FRESHNESS_MS: u64 = 2_000;
const MEDIA_REQUEST_TIMEOUT: Duration = Duration::from_millis(800);

struct MediaRequest {
    started_ms: u64,
    reply: Receiver<Option<bool>>,
    discarded: bool,
}

#[derive(Default)]
pub struct MediaProbe {
    request: Option<MediaRequest>,
    latest: Option<(u64, Option<bool>)>,
}

impl MediaProbe {
    /// Pass true only when the configured rule needs an idle decision.
    /// An opted-in decision requires a fresh, authoritative idle sample.
    pub fn playing(&mut self, needed: bool, now_ms: u64) -> bool {
        if let Some(request) = &mut self.request {
            request.discarded |= !needed;
            let result = match request.reply.try_recv() {
                Ok(playing) => Some(playing),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(playing) = result {
                if !request.discarded {
                    let playing = playing
                        .filter(|_| now_ms.saturating_sub(request.started_ms) < MEDIA_FRESHNESS_MS);
                    // Preserve the earliest possible sample time when the UI
                    // reaches the reply late. Retry failures from this poll.
                    let sampled_ms = playing.map_or(now_ms, |_| request.started_ms);
                    self.latest = Some((sampled_ms, playing));
                }
                self.request = None;
            }
        }
        if !needed {
            self.latest = None;
            return false;
        }
        if self.request.is_none()
            && self.latest.is_none_or(|(sampled, playing)| {
                let cadence = if playing.is_some() {
                    MEDIA_REFRESH_MS
                } else {
                    MEDIA_FAILURE_RETRY_MS
                };
                now_ms.saturating_sub(sampled) >= cadence
            })
        {
            let (send, reply) = mpsc::channel();
            let worker = thread::Builder::new()
                .name("idle-media".into())
                .spawn(move || {
                    let _ = send.send(query_media());
                });
            if worker.is_ok() {
                // Keep the slot occupied even if a broker call takes too long.
                // A stuck provider must not spawn additional background threads.
                self.request = Some(MediaRequest {
                    started_ms: now_ms,
                    reply,
                    discarded: false,
                });
            } else {
                self.latest = Some((now_ms, None));
            }
        }
        !self.latest.is_some_and(|(at, playing)| {
            playing == Some(false) && now_ms.saturating_sub(at) < MEDIA_FRESHNESS_MS
        })
    }
}

struct WinRtApartment;

impl Drop for WinRtApartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn query_media() -> Option<bool> {
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.ok()?;
    let _apartment = WinRtApartment;
    let operation = MediaManager::RequestAsync().ok()?;
    let started = Instant::now();
    loop {
        match operation.Status().ok()? {
            AsyncStatus::Completed => break,
            AsyncStatus::Started if started.elapsed() < MEDIA_REQUEST_TIMEOUT => {
                thread::sleep(Duration::from_millis(20));
            }
            AsyncStatus::Started => {
                let _ = operation.Cancel();
                return None;
            }
            _ => return None,
        }
    }
    let manager = operation.GetResults().ok()?;
    let sessions = manager.GetSessions().ok()?;
    let mut all_known = true;
    for index in 0..sessions.Size().ok()? {
        let status = sessions
            .GetAt(index)
            .and_then(|session| session.GetPlaybackInfo())
            .and_then(|info| info.PlaybackStatus());
        match status {
            Ok(PlaybackStatus::Playing) => return Some(true),
            Ok(
                PlaybackStatus::Closed
                | PlaybackStatus::Opened
                | PlaybackStatus::Stopped
                | PlaybackStatus::Paused,
            ) => {}
            _ => all_known = false,
        }
    }
    all_known.then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn compares_the_whole_monitor_including_negative_coordinates() {
        let secondary = rect(-1920, 100, 0, 1180);
        let primary = rect(0, 0, 2560, 1440);
        assert!(covers_monitor(secondary, secondary));
        assert!(!covers_monitor(secondary, primary));
        assert!(covers_monitor(rect(-1920, 100, 2400, 1180), secondary));
        assert!(!covers_monitor(rect(0, 0, 2560, 1392), primary));
        assert!(!covers_monitor(rect(-1920, 101, 0, 1180), secondary));
    }

    #[test]
    fn pending_and_stale_media_replies_inhibit_an_opted_in_idle_decision() {
        let (send, reply) = mpsc::channel();
        let mut media = MediaProbe {
            request: Some(MediaRequest {
                started_ms: 300,
                reply,
                discarded: false,
            }),
            ..MediaProbe::default()
        };
        assert!(media.playing(true, 400));
        send.send(Some(false)).unwrap();
        assert!(media.playing(true, 2_500));
        assert!(media.request.is_none());
        assert_eq!(media.latest, Some((2_500, None)));
        assert!(!media.playing(false, 2_600));
        assert!(media.latest.is_none());
    }

    #[test]
    fn disabled_sampling_discards_an_inflight_sample_without_replacing_it() {
        let (send, reply) = mpsc::channel();
        let mut media = MediaProbe {
            request: Some(MediaRequest {
                started_ms: 300,
                reply,
                discarded: false,
            }),
            ..MediaProbe::default()
        };
        assert!(!media.playing(false, 400));
        assert!(media.request.as_ref().unwrap().discarded);
        send.send(Some(true)).unwrap();
        assert!(!media.playing(false, 500));
        assert!(media.request.is_none());
        assert!(media.latest.is_none());
    }

    #[test]
    fn a_fresh_reply_without_playback_allows_dimming() {
        let (send, reply) = mpsc::channel();
        send.send(Some(false)).unwrap();
        let mut media = MediaProbe {
            request: Some(MediaRequest {
                started_ms: 300,
                reply,
                discarded: false,
            }),
            ..MediaProbe::default()
        };
        assert!(!media.playing(true, 400));
        assert_eq!(media.latest, Some((300, Some(false))));
    }
}
