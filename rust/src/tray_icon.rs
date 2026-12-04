//! Two-tone brightness glyph for both light and dark taskbars.
use sog::config::TrayIconStyle;
use std::{cell::OnceCell, f32::consts::FRAC_1_SQRT_2};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, HICON, LR_DEFAULTCOLOR,
};

const SIDE: usize = 32;
const HEADER: usize = 40;
const COLOR_END: usize = HEADER + SIDE * SIDE * 4;
const MASK_STRIDE: usize = SIDE.div_ceil(32) * 4;
// CreateIconFromResourceEx requires DWORD alignment.
#[repr(align(4))]
struct IconResource([u8; COLOR_END + SIDE * MASK_STRIDE]);

fn brightness_resource() -> IconResource {
    let mut image = IconResource([0; COLOR_END + SIDE * MASK_STRIDE]);
    let bytes = &mut image.0;
    bytes[0..4].copy_from_slice(&(HEADER as u32).to_le_bytes());
    bytes[4..8].copy_from_slice(&(SIDE as i32).to_le_bytes());
    // A Win32 icon resource includes color and AND-mask rows in its height.
    bytes[8..12].copy_from_slice(&(2 * SIDE as i32).to_le_bytes());
    bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
    bytes[14..16].copy_from_slice(&32u16.to_le_bytes());
    let axis = |pixel| ((pixel as f32 + 0.5) - SIDE as f32 / 2.0).abs() / 2.0;
    let ray = |along: f32, across: f32| (along - along.clamp(5.65, 6.5)).hypot(across);
    for row in 0..SIDE {
        for col in 0..SIDE {
            let (x, y) = (axis(col), axis(row));
            let circle = (x.hypot(y) - 2.7).abs();
            let straight = ray(x.max(y), x.min(y));
            let diagonal = ray((x + y) * FRAC_1_SQRT_2, (x - y) * FRAC_1_SQRT_2);
            let distance = circle.min(straight).min(diagonal);
            let opacity = ((1.19 - distance) * 2.0 + 0.5).clamp(0.0, 1.0);
            let highlight = ((0.64 - distance) * 2.0 + 0.5).clamp(0.0, 1.0);
            let shade = (24.0 + 226.0 * highlight).round() as u8;
            let alpha = (255.0 * opacity).round() as u8;
            if alpha == 0 {
                bytes[COLOR_END + row * MASK_STRIDE + col / 8] |= 0x80 >> (col % 8);
            } else {
                let pixel = HEADER + (row * SIDE + col) * 4;
                bytes[pixel..pixel + 4].copy_from_slice(&[shade, shade, shade, alpha]);
            }
        }
    }
    image
}

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

fn brightness_icon() -> Option<OwnedIcon> {
    let resource = brightness_resource();
    unsafe {
        CreateIconFromResourceEx(
            &resource.0,
            true,
            0x0003_0000,
            SIDE as i32,
            SIDE as i32,
            LR_DEFAULTCOLOR,
        )
        .ok()
        .map(OwnedIcon)
    }
}

thread_local! {
    static BRIGHTNESS_ICON: OnceCell<Option<OwnedIcon>> = const { OnceCell::new() };
}

pub(crate) fn notification_icon(style: TrayIconStyle) -> HICON {
    if style == TrayIconStyle::Brightness {
        let loaded = BRIGHTNESS_ICON.with(|cache| {
            cache
                .get_or_init(brightness_icon)
                .as_ref()
                .map(|icon| icon.0)
        });
        if let Some(icon) = loaded {
            return icon;
        }
    }
    crate::win::icon(SIDE as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Graphics::Gdi::DeleteObject,
        UI::WindowsAndMessaging::{GetIconInfo, ICONINFO},
    };

    #[test]
    fn brightness_icon_has_a_native_mask_and_light_and_dark_strokes() {
        let resource = brightness_resource();
        let (colors, _) = resource.0[HEADER..COLOR_END].as_chunks::<4>();
        assert!(colors.iter().any(|pixel| pixel[3] == 0));
        assert!(colors
            .iter()
            .any(|pixel| pixel[0] >= 220 && pixel[3] == 255));
        assert!(colors.iter().any(|pixel| pixel[0] <= 96 && pixel[3] >= 220));
        let icon = brightness_icon().expect("Win32 accepts the bitmap and mask");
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
