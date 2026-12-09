//! Adaptive high-contrast notification area icons for light and dark Windows taskbars.
use sog::config::TrayIconStyle;
use std::{cell::RefCell, collections::HashMap, f32::consts::FRAC_1_SQRT_2};
use windows::Win32::UI::{
    HiDpi::GetSystemMetricsForDpi,
    WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, GetSystemMetrics, HICON, LR_DEFAULTCOLOR,
        SM_CXSMICON,
    },
};

const HEADER: usize = 40;
const DEFAULT_SIDE: usize = 32;
const MIN_SIDE: usize = 16;
const MAX_SIDE: usize = 64;
const SUPERSAMPLE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TrayTaskbarTheme {
    Light,
    Dark,
}

impl TrayTaskbarTheme {
    fn from_dark(dark: bool) -> Self {
        if dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// 4-byte-aligned DIB + AND-mask buffer required by `CreateIconFromResourceEx`.
struct IconResource {
    words: Vec<u32>,
    side: usize,
}

impl IconResource {
    fn new(side: usize) -> Self {
        let mask_stride = side.div_ceil(32) * 4;
        let byte_len = HEADER + side * side * 4 + side * mask_stride;
        debug_assert_eq!(byte_len % 4, 0);
        Self {
            words: vec![0u32; byte_len / 4],
            side,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.words.len() * 4)
        }
    }

    fn as_bytes_mut(&mut self) -> &mut [u8] {
        unsafe {
            std::slice::from_raw_parts_mut(
                self.words.as_mut_ptr().cast::<u8>(),
                self.words.len() * 4,
            )
        }
    }

    fn color_end(&self) -> usize {
        HEADER + self.side * self.side * 4
    }
}

fn target_side(dpi: u32) -> usize {
    let raw = unsafe {
        if dpi == 0 {
            GetSystemMetrics(SM_CXSMICON)
        } else {
            GetSystemMetricsForDpi(SM_CXSMICON, dpi)
        }
    };
    if raw <= 0 {
        DEFAULT_SIDE
    } else {
        (raw as usize).clamp(MIN_SIDE, MAX_SIDE)
    }
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 0.0 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - (bx - r);
    let qy = py.abs() - (by - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn coverage(distance: f32, aa: f32) -> f32 {
    (0.5 - distance / aa).clamp(0.0, 1.0)
}

fn sample_glyph(
    style: TrayIconStyle,
    theme: TrayTaskbarTheme,
    ux: f32,
    uy: f32,
    aa: f32,
) -> (f32, f32, f32, f32) {
    match style {
        TrayIconStyle::Brightness => {
            let (fg, half_w) = match theme {
                TrayTaskbarTheme::Light => ((18.0_f32, 18.0_f32, 18.0_f32), 0.86_f32),
                TrayTaskbarTheme::Dark => ((255.0_f32, 255.0_f32, 255.0_f32), 0.78_f32),
            };
            let (ax, ay) = (ux.abs(), uy.abs());
            let ring = (ax.hypot(ay) - 3.15).abs() - half_w;
            let ray = |along: f32, across: f32| {
                (along - along.clamp(5.45, 7.10)).hypot(across) - half_w * 0.94
            };
            let straight = ray(ax.max(ay), ax.min(ay));
            let diagonal = ray((ax + ay) * FRAC_1_SQRT_2, (ax - ay) * FRAC_1_SQRT_2);
            let a = coverage(ring.min(straight).min(diagonal), aa);
            (fg.0 * a, fg.1 * a, fg.2 * a, a)
        }
        TrayIconStyle::Brand => {
            let (fg, accent, half_w) = match theme {
                TrayTaskbarTheme::Light => (
                    (16.0_f32, 16.0_f32, 16.0_f32),
                    (0.0_f32, 103.0_f32, 192.0_f32),
                    0.92_f32,
                ),
                TrayTaskbarTheme::Dark => (
                    (255.0_f32, 255.0_f32, 255.0_f32),
                    (76.0_f32, 194.0_f32, 255.0_f32),
                    0.82_f32,
                ),
            };
            let bezel = sd_rounded_box(ux, uy + 1.3, 6.2, 4.3, 1.5).abs() - half_w;
            let stem = sd_segment(ux, uy, 0.0, 3.0, 0.0, 5.7) - half_w * 0.95;
            let base = sd_segment(ux, uy, -3.4, 5.9, 3.4, 5.9) - half_w * 0.95;
            let fg_a = coverage(bezel.min(stem).min(base), aa);
            let accent_a = coverage(sd_rounded_box(ux, uy + 1.3, 2.7, 0.95, 0.95), aa);
            let fg_under = fg_a * (1.0 - accent_a);
            let total_a = accent_a + fg_under;
            (
                accent.0 * accent_a + fg.0 * fg_under,
                accent.1 * accent_a + fg.1 * fg_under,
                accent.2 * accent_a + fg.2 * fg_under,
                total_a,
            )
        }
    }
}

fn build_resource(style: TrayIconStyle, theme: TrayTaskbarTheme, side: usize) -> IconResource {
    let mut resource = IconResource::new(side);
    let color_end = resource.color_end();
    let mask_stride = side.div_ceil(32) * 4;
    let bytes = resource.as_bytes_mut();
    bytes[0..4].copy_from_slice(&(HEADER as u32).to_le_bytes());
    bytes[4..8].copy_from_slice(&(side as i32).to_le_bytes());
    // A Win32 icon resource includes color and AND-mask rows in its height.
    bytes[8..12].copy_from_slice(&(2 * side as i32).to_le_bytes());
    bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
    bytes[14..16].copy_from_slice(&32u16.to_le_bytes());

    let side_f = side as f32;
    let aa = 16.0 / (side * SUPERSAMPLE) as f32;
    let inv_samples = 1.0 / (SUPERSAMPLE * SUPERSAMPLE) as f32;

    for screen_row in 0..side {
        // Positive biHeight stores DIB rows bottom-up (row 0 is the bottom edge).
        let dib_row = side - 1 - screen_row;
        for col in 0..side {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;
            for sy in 0..SUPERSAMPLE {
                let uy = ((screen_row as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32) / side_f)
                    * 16.0
                    - 8.0;
                for sx in 0..SUPERSAMPLE {
                    let ux = ((col as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32) / side_f)
                        * 16.0
                        - 8.0;
                    let (r, g, b, a) = sample_glyph(style, theme, ux, uy, aa);
                    sum_r += r;
                    sum_g += g;
                    sum_b += b;
                    sum_a += a;
                }
            }
            let alpha = ((sum_a * inv_samples).clamp(0.0, 1.0) * 255.0).round() as u8;
            if alpha == 0 || sum_a <= 1e-6 {
                bytes[color_end + dib_row * mask_stride + col / 8] |= 0x80 >> (col % 8);
            } else {
                let r = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                let g = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                let b = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                let pixel = HEADER + (dib_row * side + col) * 4;
                bytes[pixel..pixel + 4].copy_from_slice(&[b, g, r, alpha]);
            }
        }
    }
    resource
}

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

fn build_icon(style: TrayIconStyle, theme: TrayTaskbarTheme, side: usize) -> Option<OwnedIcon> {
    let resource = build_resource(style, theme, side);
    unsafe {
        CreateIconFromResourceEx(
            resource.as_bytes(),
            true,
            0x0003_0000,
            side as i32,
            side as i32,
            LR_DEFAULTCOLOR,
        )
        .ok()
        .map(OwnedIcon)
    }
}

thread_local! {
    static ICON_CACHE: RefCell<HashMap<(TrayIconStyle, TrayTaskbarTheme, usize), OwnedIcon>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn notification_icon(style: TrayIconStyle, taskbar_dark: bool, dpi: u32) -> HICON {
    let side = target_side(dpi);
    let theme = TrayTaskbarTheme::from_dark(taskbar_dark);
    let key = (style, theme, side);
    if let Some(handle) = ICON_CACHE.with(|cache| cache.borrow().get(&key).map(|icon| icon.0)) {
        return handle;
    }
    if let Some(icon) = build_icon(style, theme, side) {
        let handle = icon.0;
        ICON_CACHE.with(|cache| {
            cache.borrow_mut().insert(key, icon);
        });
        return handle;
    }
    crate::win::icon(side as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Graphics::Gdi::DeleteObject,
        UI::WindowsAndMessaging::{GetIconInfo, ICONINFO},
    };

    #[test]
    fn adaptive_tray_icons_render_high_contrast_bitmaps_across_themes_and_sizes() {
        for style in [TrayIconStyle::Brand, TrayIconStyle::Brightness] {
            for theme in [TrayTaskbarTheme::Light, TrayTaskbarTheme::Dark] {
                for side in [16usize, 20, 24, 32] {
                    let resource = build_resource(style, theme, side);
                    let bytes = resource.as_bytes();
                    assert_eq!(bytes.as_ptr() as usize % 4, 0);
                    let color_end = resource.color_end();
                    let (colors, rem) = bytes[HEADER..color_end].as_chunks::<4>();
                    assert!(rem.is_empty());
                    assert_eq!(colors.len(), side * side);

                    // Transparent background must be present.
                    assert!(
                        colors.iter().any(|px| px[3] == 0),
                        "{style:?}/{theme:?}@{side} missing transparent background"
                    );

                    match theme {
                        TrayTaskbarTheme::Light => {
                            assert!(
                                colors.iter().any(|px| {
                                    px[0] <= 40 && px[1] <= 40 && px[2] <= 40 && px[3] >= 220
                                }),
                                "{style:?}/Light@{side} missing dark opaque foreground"
                            );
                            if style == TrayIconStyle::Brightness {
                                assert!(
                                    !colors.iter().any(|px| {
                                        px[3] > 0 && px[0] >= 200 && px[1] >= 200 && px[2] >= 200
                                    }),
                                    "Brightness/Light@{side} must not contain bright white pixels"
                                );
                            }
                        }
                        TrayTaskbarTheme::Dark => {
                            assert!(
                                colors.iter().any(|px| {
                                    px[0] >= 220 && px[1] >= 220 && px[2] >= 220 && px[3] >= 220
                                }),
                                "{style:?}/Dark@{side} missing bright opaque foreground"
                            );
                        }
                    }

                    if style == TrayIconStyle::Brand {
                        // BGRA: blue channel px[0] dominates red px[2] on the accent pill.
                        let accent_in_upper_half = (0..side).any(|dib_row| {
                            dib_row >= side / 2
                                && (0..side).any(|col| {
                                    let px = colors[dib_row * side + col];
                                    px[3] >= 220 && px[0] >= 160 && px[0] > px[2].saturating_add(80)
                                })
                        });
                        assert!(
                            accent_in_upper_half,
                            "Brand/{theme:?}@{side} missing blue accent pill in upper monitor bezel"
                        );
                    }

                    let icon = build_icon(style, theme, side)
                        .expect("Win32 accepts the 32bpp bitmap and AND mask");
                    let mut info = ICONINFO::default();
                    unsafe {
                        GetIconInfo(icon.0, &mut info).expect("Win32 exposes the icon bitmaps");
                        assert!(info.fIcon.as_bool());
                        assert!(!info.hbmColor.is_invalid());
                        assert!(!info.hbmMask.is_invalid());
                        let _ = DeleteObject(info.hbmColor);
                        let _ = DeleteObject(info.hbmMask);
                    }
                }
            }
        }
    }

    #[test]
    fn notification_icon_caches_distinct_handles_for_theme_and_style() {
        let brand_light = notification_icon(TrayIconStyle::Brand, false, 96);
        let brand_dark = notification_icon(TrayIconStyle::Brand, true, 96);
        let bright_light = notification_icon(TrayIconStyle::Brightness, false, 96);
        let brand_light_again = notification_icon(TrayIconStyle::Brand, false, 96);
        assert!(!brand_light.is_invalid());
        assert!(!brand_dark.is_invalid());
        assert!(!bright_light.is_invalid());
        assert_eq!(brand_light, brand_light_again);
        assert_ne!(brand_light, brand_dark);
        assert_ne!(brand_light, bright_light);
    }
}
