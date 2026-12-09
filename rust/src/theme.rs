//! Panel appearance and the current user's Windows theme preference.
use sog::config::InterfaceStyle;
use std::path::Path;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{COLORREF, ERROR_FILE_NOT_FOUND, LPARAM, WPARAM},
        System::Registry::*,
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                SendMessageTimeoutW, SystemParametersInfoW, HWND_BROADCAST, SMTO_ABORTIFHUNG,
                SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_SETTINGCHANGE,
                WM_THEMECHANGED,
            },
        },
    },
};

const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const DWM_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\DWM");
const APPS_THEME: PCWSTR = w!("AppsUseLightTheme");
const SHELL_THEME: PCWSTR = w!("SystemUsesLightTheme");
const ACCENT_COLOR: PCWSTR = w!("AccentColor");

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    pub style: InterfaceStyle,
    /// Window / Mica Base canvas (titlebar & Fluent NavigationView rail).
    pub bg: COLORREF,
    /// Elevated content layer surface (WinUI 3 LayerFillColorDefault).
    pub layer: COLORREF,
    /// Subtle hairline dividing Mica Base from the elevated content layer.
    pub layer_border: COLORREF,
    /// Card surface (WinUI 3 CardBackgroundFillColorDefault).
    pub surface: COLORREF,
    /// Control surface on top of a card (WinUI 3 ControlFillColorDefault).
    pub control: COLORREF,
    pub ink: COLORREF,
    pub secondary: COLORREF,
    /// Subtle card/divider stroke (WinUI 3 CardStrokeColorDefault).
    pub line: COLORREF,
    /// Standard control outline (WinUI 3 ControlStrokeColorDefault).
    pub border: COLORREF,
    /// WinUI 3 elevation bevel edge (darker bottom in light, lighter top in dark).
    pub border_elevation: COLORREF,
    /// Resting TextBox bottom strong border (WinUI 3 ControlStrongStrokeColorDefault).
    pub input_bottom: COLORREF,
    pub hover: COLORREF,
    pub pressed: COLORREF,
    /// Subtle hover/pressed/selected fills for NavigationView & chrome buttons.
    pub subtle_hover: COLORREF,
    pub subtle_pressed: COLORREF,
    pub subtle_selected: COLORREF,
    /// Tray Quick Settings footer bar fill.
    pub footer_bg: COLORREF,
    pub caption_hover: COLORREF,
    pub disabled: COLORREF,
    pub accent: COLORREF,
    pub primary: COLORREF,
    pub primary_hover: COLORREF,
    pub primary_pressed: COLORREF,
    pub primary_ink: COLORREF,
    pub track: COLORREF,
    pub off: COLORREF,
}

fn rel_luminance(c: COLORREF) -> f64 {
    [0.2126, 0.7152, 0.0722]
        .iter()
        .enumerate()
        .map(|(i, weight)| {
            let value = f64::from((c.0 >> (i * 8)) & 255) / 255.0;
            weight
                * if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
        })
        .sum()
}

fn contrast_ratio(a: COLORREF, b: COLORREF) -> f64 {
    let (la, lb) = (rel_luminance(a), rel_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (rf, gf, bf) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() <= 1e-6 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() <= 1e-6 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h /= 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> COLORREF {
    let h = h.rem_euclid(1.0);
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= 1e-6 {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return rgb(v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    rgb(
        (hue(h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
        (hue(h) * 255.0).round().clamp(0.0, 255.0) as u8,
        (hue(h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Derive WCAG-safe WinUI 3 Accent tokens (default, hover, pressed, ink) from
/// a Windows DWM AccentColor while falling back gracefully if contrast fails.
fn derive_fluent_accent(
    base: (u8, u8, u8),
    dark: bool,
    surface: COLORREF,
) -> Option<(COLORREF, COLORREF, COLORREF, COLORREF)> {
    let (h, s, l) = rgb_to_hsl(base.0, base.1, base.2);
    // Reject near-achromatic grays so controls never lose visual hierarchy.
    if s < 0.14 {
        return None;
    }
    let sat = s.clamp(0.45, 0.92);
    let (primary, hover, pressed, ink) = if dark {
        let mut l_base = l.clamp(0.64, 0.74);
        let ink = rgb(0x00, 0x00, 0x00);
        while l_base < 0.84
            && (contrast_ratio(hsl_to_rgb(h, sat, l_base), ink) < 6.0
                || contrast_ratio(hsl_to_rgb(h, sat, l_base), surface) < 4.5)
        {
            l_base += 0.02;
        }
        (
            hsl_to_rgb(h, sat, l_base),
            hsl_to_rgb(h, sat, (l_base - 0.05).max(0.55)),
            hsl_to_rgb(h, sat, (l_base - 0.10).max(0.50)),
            ink,
        )
    } else {
        let mut l_base = l.clamp(0.32, 0.42);
        let ink = rgb(0xFF, 0xFF, 0xFF);
        while l_base > 0.22 && contrast_ratio(hsl_to_rgb(h, sat, l_base), ink) < 5.0 {
            l_base -= 0.02;
        }
        (
            hsl_to_rgb(h, sat, l_base),
            hsl_to_rgb(h, sat, (l_base + 0.04).min(0.48)),
            hsl_to_rgb(h, sat, (l_base - 0.06).max(0.18)),
            ink,
        )
    };
    if contrast_ratio(ink, primary) >= 4.5
        && contrast_ratio(ink, hover) >= 4.5
        && contrast_ratio(ink, pressed) >= 4.5
        && contrast_ratio(primary, surface) >= 3.5
    {
        Some((primary, hover, pressed, ink))
    } else {
        None
    }
}

pub fn system_accent_rgb() -> Option<(u8, u8, u8)> {
    let raw = read_preference(HKEY_CURRENT_USER, DWM_KEY, ACCENT_COLOR)
        .ok()
        .flatten()?;
    Some((
        (raw & 0xFF) as u8,
        ((raw >> 8) & 0xFF) as u8,
        ((raw >> 16) & 0xFF) as u8,
    ))
}

#[cfg(test)]
pub fn palette(dark: bool, style: InterfaceStyle) -> Palette {
    palette_with_accent(dark, style, None)
}

pub fn palette_for(dark: bool, style: InterfaceStyle, test_mode: bool) -> Palette {
    let accent = (!test_mode && style == InterfaceStyle::Fluent)
        .then(system_accent_rgb)
        .flatten();
    palette_with_accent(dark, style, accent)
}

pub fn palette_with_accent(
    dark: bool,
    style: InterfaceStyle,
    custom_accent: Option<(u8, u8, u8)>,
) -> Palette {
    if style == InterfaceStyle::Fluent {
        let mut colors = if dark {
            Palette {
                dark: true,
                style,
                bg: rgb(0x20, 0x20, 0x20),
                layer: rgb(0x27, 0x27, 0x27),
                layer_border: rgb(0x1D, 0x1D, 0x1D),
                surface: rgb(0x2D, 0x2D, 0x2D),
                control: rgb(0x36, 0x36, 0x36),
                ink: rgb(0xFF, 0xFF, 0xFF),
                secondary: rgb(0xC5, 0xC5, 0xC5),
                line: rgb(0x38, 0x38, 0x38),
                border: rgb(0x42, 0x42, 0x42),
                border_elevation: rgb(0x52, 0x52, 0x52),
                input_bottom: rgb(0x9A, 0x9A, 0x9A),
                hover: rgb(0x3F, 0x3F, 0x3F),
                pressed: rgb(0x2B, 0x2B, 0x2B),
                subtle_hover: rgb(0x2D, 0x2D, 0x2D),
                subtle_pressed: rgb(0x29, 0x29, 0x29),
                subtle_selected: rgb(0x2E, 0x2E, 0x2E),
                footer_bg: rgb(0x1C, 0x1C, 0x1C),
                caption_hover: rgb(0x33, 0x33, 0x33),
                disabled: rgb(0x78, 0x78, 0x78),
                accent: rgb(0x4C, 0xC2, 0xFF),
                primary: rgb(0x4C, 0xC2, 0xFF),
                primary_hover: rgb(0x47, 0xB1, 0xE8),
                primary_pressed: rgb(0x42, 0xA1, 0xD2),
                primary_ink: rgb(0x00, 0x00, 0x00),
                track: rgb(0x63, 0x63, 0x63),
                off: rgb(0x9B, 0x9B, 0x9B),
            }
        } else {
            Palette {
                dark: false,
                style,
                bg: rgb(0xF3, 0xF3, 0xF3),
                layer: rgb(0xF9, 0xF9, 0xF9),
                layer_border: rgb(0xE5, 0xE5, 0xE5),
                surface: rgb(0xFF, 0xFF, 0xFF),
                control: rgb(0xFC, 0xFC, 0xFC),
                ink: rgb(0x1B, 0x1B, 0x1B),
                secondary: rgb(0x5C, 0x5C, 0x5C),
                line: rgb(0xE5, 0xE5, 0xE5),
                border: rgb(0xDF, 0xDF, 0xDF),
                border_elevation: rgb(0xC6, 0xC6, 0xC6),
                input_bottom: rgb(0x86, 0x86, 0x86),
                hover: rgb(0xF6, 0xF6, 0xF6),
                pressed: rgb(0xEE, 0xEE, 0xEE),
                subtle_hover: rgb(0xE9, 0xE9, 0xE9),
                subtle_pressed: rgb(0xE2, 0xE2, 0xE2),
                subtle_selected: rgb(0xEA, 0xEA, 0xEA),
                footer_bg: rgb(0xEA, 0xEA, 0xEA),
                caption_hover: rgb(0xE5, 0xE5, 0xE5),
                disabled: rgb(0x9E, 0x9E, 0x9E),
                accent: rgb(0x00, 0x67, 0xC0),
                primary: rgb(0x00, 0x67, 0xC0),
                primary_hover: rgb(0x16, 0x72, 0xC4),
                primary_pressed: rgb(0x00, 0x54, 0x9E),
                primary_ink: rgb(0xFF, 0xFF, 0xFF),
                track: rgb(0xBF, 0xBF, 0xBF),
                off: rgb(0x75, 0x75, 0x75),
            }
        };
        if let Some((primary, hover, pressed, ink)) =
            custom_accent.and_then(|rgb_val| derive_fluent_accent(rgb_val, dark, colors.surface))
        {
            colors.accent = primary;
            colors.primary = primary;
            colors.primary_hover = hover;
            colors.primary_pressed = pressed;
            colors.primary_ink = ink;
        }
        return colors;
    }
    if dark {
        Palette {
            dark: true,
            style,
            bg: rgb(0x20, 0x20, 0x20),
            layer: rgb(0x20, 0x20, 0x20),
            layer_border: rgb(0x38, 0x38, 0x38),
            surface: rgb(0x2B, 0x2B, 0x2B),
            control: rgb(0x2B, 0x2B, 0x2B),
            ink: rgb(0xF1, 0xF1, 0xF1),
            secondary: rgb(0xB8, 0xB8, 0xB8),
            line: rgb(0x44, 0x44, 0x44),
            border: rgb(0x66, 0x66, 0x66),
            border_elevation: rgb(0x66, 0x66, 0x66),
            input_bottom: rgb(0x88, 0x88, 0x88),
            hover: rgb(0x36, 0x36, 0x36),
            pressed: rgb(0x40, 0x40, 0x40),
            subtle_hover: rgb(0x32, 0x32, 0x32),
            subtle_pressed: rgb(0x3A, 0x3A, 0x3A),
            subtle_selected: rgb(0x38, 0x38, 0x38),
            footer_bg: rgb(0x20, 0x20, 0x20),
            caption_hover: rgb(0x38, 0x38, 0x38),
            disabled: rgb(0x92, 0x92, 0x92),
            accent: rgb(0xFF, 0x73, 0x73),
            primary: rgb(0xC5, 0x35, 0x35),
            primary_hover: rgb(0xB4, 0x2F, 0x2F),
            primary_pressed: rgb(0xA8, 0x2B, 0x2B),
            primary_ink: rgb(0xFF, 0xFF, 0xFF),
            track: rgb(0x69, 0x69, 0x69),
            off: rgb(0xB8, 0xB8, 0xB8),
        }
    } else {
        Palette {
            dark: false,
            style,
            bg: rgb(0xF3, 0xF3, 0xF3),
            layer: rgb(0xF3, 0xF3, 0xF3),
            layer_border: rgb(0xE5, 0xE5, 0xE5),
            surface: rgb(0xFF, 0xFF, 0xFF),
            control: rgb(0xFF, 0xFF, 0xFF),
            ink: rgb(0x20, 0x20, 0x20),
            secondary: rgb(0x66, 0x66, 0x66),
            line: rgb(0xE5, 0xE5, 0xE5),
            border: rgb(0xD3, 0xD3, 0xD3),
            border_elevation: rgb(0xD3, 0xD3, 0xD3),
            input_bottom: rgb(0xA8, 0xA8, 0xA8),
            hover: rgb(0xF7, 0xF7, 0xF7),
            pressed: rgb(0xF0, 0xF0, 0xF0),
            subtle_hover: rgb(0xEB, 0xEB, 0xEB),
            subtle_pressed: rgb(0xE3, 0xE3, 0xE3),
            subtle_selected: rgb(0xEA, 0xEA, 0xEA),
            footer_bg: rgb(0xF3, 0xF3, 0xF3),
            caption_hover: rgb(0xE8, 0xE8, 0xE8),
            disabled: rgb(0x77, 0x77, 0x77),
            accent: rgb(0xEB, 0x4B, 0x4B),
            primary: rgb(0xCB, 0x35, 0x35),
            primary_hover: rgb(0xB8, 0x2E, 0x2E),
            primary_pressed: rgb(0xA8, 0x2B, 0x2B),
            primary_ink: rgb(0xFF, 0xFF, 0xFF),
            track: rgb(0xDC, 0xDC, 0xDC),
            off: rgb(0x66, 0x66, 0x66),
        }
    }
}

pub fn system_transparency_enabled() -> bool {
    if theme_preference(w!("EnableTransparency")).unwrap_or(0) == 0 {
        return false;
    }
    let mut contrast = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && (contrast.dwFlags & HCF_HIGHCONTRASTON).0 == 0
    }
}

fn read_preference(key: HKEY, subkey: PCWSTR, name: PCWSTR) -> Result<Option<u32>, String> {
    let mut value = 0u32;
    let mut size = std::mem::size_of_val(&value) as u32;
    let result = unsafe {
        RegGetValueW(
            key,
            subkey,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    result.ok().map_err(|error| error.to_string())?;
    Ok(Some(value))
}

fn theme_preference(name: PCWSTR) -> Option<u32> {
    read_preference(HKEY_CURRENT_USER, PERSONALIZE, name)
        .ok()
        .flatten()
}

pub fn system_dark(test_directory: Option<&Path>) -> bool {
    // A fixture without an explicit theme starts in light mode on any host.
    if let Some(dir) = test_directory {
        return std::fs::read_to_string(dir.join("system-theme"))
            .is_ok_and(|value| value.trim() == "dark");
    }
    theme_preference(APPS_THEME) == Some(0)
}

pub fn shell_dark(test_directory: Option<&Path>) -> bool {
    if let Some(dir) = test_directory {
        match std::fs::read_to_string(dir.join("shell-theme")) {
            Ok(value) => return value.trim() == "dark",
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return system_dark(Some(dir));
            }
            Err(_) => return false,
        }
    }
    theme_preference(SHELL_THEME) == Some(0)
}

fn write_preference(key: HKEY, name: PCWSTR, value: Option<u32>) -> Result<(), String> {
    let result = unsafe {
        match value {
            Some(value) => RegSetValueExW(key, name, 0, REG_DWORD, Some(&value.to_le_bytes())),
            None => RegDeleteValueW(key, name),
        }
    };
    if value.is_none() && result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    result.ok().map_err(|error| error.to_string())
}

fn set_preferences(key: HKEY, light: u32) -> Result<(), String> {
    let names = [APPS_THEME, SHELL_THEME];
    let read = |name| read_preference(key, PCWSTR::null(), name);
    let previous = [read(APPS_THEME)?, read(SHELL_THEME)?];
    let mut written = [false; 2];
    let result = (|| {
        for (index, name) in names.into_iter().enumerate() {
            if previous[index] != Some(light) {
                write_preference(key, name, Some(light))?;
                written[index] = true;
            }
        }
        for name in names {
            if read(name)? != Some(light) {
                return Err("Windows 主题回读与请求不一致".into());
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback_errors = Vec::new();
        for index in (0..names.len()).rev().filter(|&index| written[index]) {
            let name = names[index];
            // A change from Windows Settings during the request takes precedence.
            let rollback = read(name).and_then(|current| {
                if current == Some(light) {
                    write_preference(key, name, previous[index])?;
                }
                Ok(())
            });
            if let Err(rollback) = rollback {
                rollback_errors.push(rollback);
            }
        }
        return if rollback_errors.is_empty() {
            Err(error)
        } else {
            Err(format!(
                "{error}；部分主题设置无法恢复：{}",
                rollback_errors.join("；")
            ))
        };
    }
    Ok(())
}

pub fn set_system_dark(dark: bool, test_directory: Option<&Path>) -> Result<(), String> {
    if let Some(dir) = test_directory {
        let path = dir.join("system-theme");
        let value = if dark { "dark" } else { "light" };
        sog::storage::atomic_write(&path, value.as_bytes())?;
        return match std::fs::read_to_string(path) {
            Ok(written) if written == value => Ok(()),
            Ok(_) => Err("模拟 Windows 主题回读不一致".into()),
            Err(error) => Err(error.to_string()),
        };
    }
    set_registry_theme(HKEY_CURRENT_USER, dark)
}

fn set_registry_theme(root: HKEY, dark: bool) -> Result<(), String> {
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            root,
            PERSONALIZE,
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()
        .map_err(|error| error.to_string())?;
        let result = set_preferences(key, u32::from(!dark));
        let _ = RegCloseKey(key);
        result
    }
}

pub fn notify_system_theme_change() {
    // Broadcast timeouts apply per top-level window, so the caller uses the
    // background worker. Theme-aware apps may listen for either message.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(w!("ImmersiveColorSet").as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            75,
            None,
        );
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_THEMECHANGED,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            75,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::windows::fs::OpenOptionsExt, path::PathBuf};
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

    struct TemporaryDirectory(PathBuf);

    impl TemporaryDirectory {
        fn new() -> Self {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("theme-test-{}-{now}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            if let Ok(files) = self.0.read_dir() {
                for file in files.flatten() {
                    let _ = fs::remove_file(file.path());
                }
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn windows_theme_writes_and_confirms_both_dwords_in_a_private_hive() {
        struct PrivateHive(HKEY);

        impl Drop for PrivateHive {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }

        let dir = TemporaryDirectory::new();
        let path = crate::win::wide(dir.0.join("private.hiv").to_str().unwrap());
        let mut handle = HKEY::default();
        unsafe {
            RegLoadAppKeyW(
                PCWSTR(path.as_ptr()),
                &mut handle,
                KEY_ALL_ACCESS.0,
                REG_PROCESS_APPKEY,
                0,
            )
            .ok()
            .unwrap();
        }
        let hive = PrivateHive(handle);
        let read = |name| read_preference(hive.0, PERSONALIZE, name).unwrap();
        assert_eq!([read(APPS_THEME), read(SHELL_THEME)], [None, None]);

        set_registry_theme(hive.0, true).unwrap();
        assert_eq!([read(APPS_THEME), read(SHELL_THEME)], [Some(0), Some(0)]);

        let mut key = HKEY::default();
        unsafe { RegOpenKeyExW(hive.0, PERSONALIZE, 0, KEY_SET_VALUE, &mut key) }
            .ok()
            .unwrap();
        let removed = write_preference(key, SHELL_THEME, None);
        let _ = unsafe { RegCloseKey(key) };
        removed.unwrap();
        set_registry_theme(hive.0, false).unwrap();
        assert_eq!([read(APPS_THEME), read(SHELL_THEME)], [Some(1), Some(1)]);

        set_registry_theme(hive.0, true).unwrap();
        assert_eq!([read(APPS_THEME), read(SHELL_THEME)], [Some(0), Some(0)]);
    }

    #[test]
    fn isolated_theme_defaults_to_light_and_preserves_disk_value_on_failed_write() {
        let dir = TemporaryDirectory::new();
        let fixture = Some(dir.0.as_path());
        let path = dir.0.join("system-theme");
        assert!(!system_dark(fixture));
        assert!(!path.exists());
        set_system_dark(true, fixture).unwrap();
        assert!(system_dark(fixture));
        assert_eq!(fs::read(&path).unwrap(), b"dark");
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&path)
            .unwrap();

        assert!(set_system_dark(false, fixture).is_err());
        assert!(system_dark(fixture));
        assert_eq!(fs::read(&path).unwrap(), b"dark");

        drop(held);
        set_system_dark(false, fixture).unwrap();
        assert!(!system_dark(fixture));
        assert_eq!(fs::read(&path).unwrap(), b"light");
    }

    #[test]
    fn shell_dark_prefers_shell_theme_fixture_and_falls_back_to_system_theme() {
        let dir = TemporaryDirectory::new();
        let fixture = Some(dir.0.as_path());
        let shell_path = dir.0.join("shell-theme");

        assert!(!shell_dark(fixture));
        set_system_dark(true, fixture).unwrap();
        assert!(shell_dark(fixture));

        fs::write(&shell_path, "light\n").unwrap();
        assert!(!shell_dark(fixture));

        set_system_dark(false, fixture).unwrap();
        fs::write(&shell_path, " dark ").unwrap();
        assert!(shell_dark(fixture));

        fs::remove_file(&shell_path).unwrap();
        assert!(!shell_dark(fixture));
    }

    fn contrast(a: COLORREF, b: COLORREF) -> f64 {
        let luminance = |color: COLORREF| {
            [0.2126, 0.7152, 0.0722]
                .iter()
                .enumerate()
                .map(|(i, weight)| {
                    let value = f64::from((color.0 >> (i * 8)) & 255) / 255.0;
                    weight
                        * if value <= 0.04045 {
                            value / 12.92
                        } else {
                            ((value + 0.055) / 1.055).powf(2.4)
                        }
                })
                .sum::<f64>()
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    #[test]
    fn panel_text_and_primary_action_remain_readable_in_both_themes() {
        for style in [InterfaceStyle::Classic, InterfaceStyle::Fluent] {
            for dark in [false, true] {
                let colors = palette(dark, style);
                for surface in [colors.bg, colors.layer, colors.surface, colors.control] {
                    assert!(contrast(colors.ink, surface) >= 4.5);
                    assert!(contrast(colors.secondary, surface) >= 4.5);
                }
                for fill in [colors.primary, colors.primary_hover, colors.primary_pressed] {
                    assert!(contrast(colors.primary_ink, fill) >= 4.5);
                }
                assert!(contrast(colors.accent, colors.surface) >= 3.0);
            }
        }
    }

    #[test]
    fn custom_system_accent_always_preserves_wcag_contrast() {
        let samples = [
            (0, 0, 0),
            (255, 255, 255),
            (128, 128, 128),
            (0, 120, 212),
            (255, 240, 0),
            (220, 20, 60),
            (0, 180, 140),
            (138, 43, 226),
            (255, 140, 0),
            (16, 124, 16),
        ];
        for dark in [false, true] {
            for sample in samples {
                let colors = palette_with_accent(dark, InterfaceStyle::Fluent, Some(sample));
                for fill in [colors.primary, colors.primary_hover, colors.primary_pressed] {
                    assert!(
                        contrast(colors.primary_ink, fill) >= 4.5,
                        "dark={dark} sample={sample:?} primary contrast too low"
                    );
                }
                assert!(
                    contrast(colors.accent, colors.surface) >= 3.0,
                    "dark={dark} sample={sample:?} accent/surface contrast too low"
                );
            }
        }
    }
}
