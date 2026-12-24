//! Read-only per-display capability diagnostics, recovery journal inspection, and JSON export.
use crate::{
    config::{
        display_wmi_instance, same_brightness_display, Config, InterfaceStyle, Language, Theme,
        UpdateChannel,
    },
    engine::{BrightnessAccess, Inventory, Kind},
    i18n::{tr, Locale},
    sdr_white,
    updater::CURRENT_VERSION,
    vcp::VcpReport,
};
use serde::Serialize;
use std::{collections::BTreeMap, fmt::Write, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PendingJournalInfo {
    pub kind: &'static str,
    pub file: &'static str,
    pub present: bool,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DisplayCapabilityDiagnostic {
    pub screen_number: Option<u32>,
    pub source: String,
    pub id: String,
    pub name: String,
    pub custom_name: Option<String>,
    pub internal: bool,
    pub rect: [i32; 4],
    pub brightness_channel: &'static str,
    pub brightness_access: String,
    pub brightness_device_id: Option<String>,
    pub brightness_range: Option<[u32; 3]>,
    pub brightness_percent: Option<u32>,
    pub sdr_as_main_slider: bool,
    pub skip_auto_reapply: bool,
    pub hide_from_tray: bool,
    pub hdr_present: bool,
    pub hdr_active: bool,
    pub sdr_white_level_raw: Option<u32>,
    pub sdr_white_level_nits: Option<u32>,
    pub vcp_ok: Option<bool>,
    pub vcp_brightness_10: bool,
    pub vcp_contrast_12: bool,
    pub vcp_volume_62: bool,
    pub vcp_input_60: bool,
    pub vcp_power_d6: bool,
    pub vcp_inputs: Vec<u8>,
    pub vcp_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiagnosticsReport {
    pub schema_version: u32,
    pub app_version: String,
    pub os_build: u32,
    pub simulated: bool,
    pub language: Language,
    pub theme: Theme,
    pub interface_style: InterfaceStyle,
    pub update_channel: UpdateChannel,
    pub uu_private_ipc: &'static str,
    pub data_dir: String,
    pub pending_journals: Vec<PendingJournalInfo>,
    pub displays: Vec<DisplayCapabilityDiagnostic>,
    pub warnings: Vec<String>,
}

pub const KNOWN_JOURNALS: [(&str, &str); 9] = [
    ("simulated_dimming", "recovery.json"),
    ("physical_power", "physical-recovery.json"),
    ("vcp_attributes", "vcp-recovery.json"),
    ("sdr_white_level", sdr_white::MANUAL_RECOVERY_FILE),
    ("idle_dimming", crate::idle_restore::RECOVERY_FILE_NAME),
    (
        "idle_sdr_white_level",
        crate::idle_restore::SDR_RECOVERY_FILE_NAME,
    ),
    (
        "app_profile_brightness",
        crate::profile::PROFILE_RECOVERY_FILE_NAME,
    ),
    (
        "app_profile_sdr",
        crate::profile::PROFILE_SDR_RECOVERY_FILE_NAME,
    ),
    ("gamma_dimming", crate::gamma_dim::GAMMA_RECOVERY_FILE_NAME),
];

pub fn inspect_pending_journals(dir: &Path) -> Vec<PendingJournalInfo> {
    KNOWN_JOURNALS
        .iter()
        .map(|&(kind, file)| {
            let path = dir.join(file);
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => PendingJournalInfo {
                    kind,
                    file,
                    present: true,
                    bytes: meta.len(),
                },
                _ => PendingJournalInfo {
                    kind,
                    file,
                    present: false,
                    bytes: 0,
                },
            }
        })
        .collect()
}

fn screen_number_from_source(source: &str) -> Option<u32> {
    source
        .rsplit("DISPLAY")
        .next()
        .and_then(|digits| digits.parse::<u32>().ok())
}

fn percent_from_range(min: u32, value: u32, max: u32) -> Option<u32> {
    if max <= min || value < min || value > max {
        return None;
    }
    let span = u64::from(max - min);
    let offset = u64::from(value - min);
    Some(((offset * 100 + span / 2) / span) as u32)
}

#[cfg(windows)]
pub fn build_from_probe(
    displays: &[crate::native::DisplayInfo],
    inventory: &Inventory,
    vcp_reports: &BTreeMap<String, Result<VcpReport, String>>,
    cfg: &Config,
    dir: &Path,
    os_build: u32,
) -> DiagnosticsReport {
    let mut rows = Vec::with_capacity(displays.len());
    for display in displays {
        let pref = cfg.display_preference_for(&display.id);
        let custom_name = pref.and_then(|p| (!p.name.is_empty()).then(|| p.name.clone()));
        let sdr_as_main_slider = cfg.sdr_as_main_slider_for(&display.id);
        let skip_auto_reapply = pref.is_some_and(|p| p.skip_auto_reapply);
        let hide_from_tray = pref.is_some_and(|p| p.hide_from_tray);

        let brightness_dev = inventory.devices.iter().find(|dev| {
            matches!(dev.kind, Kind::Internal | Kind::External)
                && same_brightness_display(&dev.id, &display.id)
        });
        let hdr_dev = inventory
            .devices
            .iter()
            .find(|dev| dev.kind == Kind::Hdr && same_brightness_display(&dev.id, &display.id));

        let (
            brightness_channel,
            brightness_access,
            brightness_device_id,
            brightness_range,
            brightness_percent,
        ) = if let Some(dev) = brightness_dev {
            let channel = match dev.kind {
                Kind::Internal => "wmi",
                Kind::External => "ddc",
                Kind::Hdr => "sdr",
            };
            let access = match (dev.kind, dev.access) {
                (Kind::Internal, _) => "wmi".to_string(),
                (_, BrightnessAccess::Dxva2) => "dxva2".to_string(),
                (_, BrightnessAccess::Vcp10) => "vcp_10".to_string(),
                (_, BrightnessAccess::CustomVcp(code)) => format!("vcp_0x{code:02x}"),
            };
            (
                channel,
                access,
                Some(dev.id.clone()),
                Some([dev.min, dev.value, dev.max]),
                percent_from_range(dev.min, dev.value, dev.max),
            )
        } else {
            let expected = if display.internal {
                display_wmi_instance(&display.id).map(|id| format!("wmi:{id}"))
            } else {
                Some(format!("ddc:{}", display.id))
            };
            let access = if display.internal {
                "wmi".to_string()
            } else {
                match cfg.brightness_access_for(&display.id) {
                    BrightnessAccess::Dxva2 => "dxva2".to_string(),
                    BrightnessAccess::Vcp10 => "vcp_10".to_string(),
                    BrightnessAccess::CustomVcp(code) => format!("vcp_0x{code:02x}"),
                }
            };
            ("none", access, expected, None, None)
        };

        let hdr_present = hdr_dev.is_some();
        let hdr_active = hdr_dev.is_some_and(|dev| dev.value > 0);
        let sdr_raw = if hdr_active {
            crate::native::BoundSdr::bind(&display.id)
                .ok()
                .and_then(|bound| bound.read_active_level().ok().flatten())
        } else {
            None
        };
        let sdr_nits = sdr_raw.map(sdr_white::raw_to_nits);

        let vcp_entry = vcp_reports
            .iter()
            .find(|(id, _)| same_brightness_display(id, &display.id))
            .map(|(_, result)| result);
        let (
            vcp_ok,
            vcp_brightness_10,
            vcp_contrast_12,
            vcp_volume_62,
            vcp_input_60,
            vcp_power_d6,
            vcp_inputs,
            vcp_error,
        ) = match vcp_entry {
            Some(Ok(report)) => {
                let has = |code: u8| report.advertised.iter().any(|f| f.code == code);
                let inputs = report
                    .advertised
                    .iter()
                    .find(|f| f.code == 0x60)
                    .and_then(|f| f.values.clone())
                    .unwrap_or_default();
                (
                    Some(true),
                    has(0x10),
                    has(0x12),
                    has(0x62),
                    has(0x60),
                    has(0xD6),
                    inputs,
                    None,
                )
            }
            Some(Err(err)) => (
                Some(false),
                false,
                false,
                false,
                false,
                false,
                Vec::new(),
                Some(err.clone()),
            ),
            None => (None, false, false, false, false, false, Vec::new(), None),
        };

        rows.push(DisplayCapabilityDiagnostic {
            screen_number: screen_number_from_source(&display.source),
            source: display.source.clone(),
            id: display.id.clone(),
            name: display.name.clone(),
            custom_name,
            internal: display.internal,
            rect: display.rect,
            brightness_channel,
            brightness_access,
            brightness_device_id,
            brightness_range,
            brightness_percent,
            sdr_as_main_slider,
            skip_auto_reapply,
            hide_from_tray,
            hdr_present,
            hdr_active,
            sdr_white_level_raw: sdr_raw,
            sdr_white_level_nits: sdr_nits,
            vcp_ok,
            vcp_brightness_10,
            vcp_contrast_12,
            vcp_volume_62,
            vcp_input_60,
            vcp_power_d6,
            vcp_inputs,
            vcp_error,
        });
    }
    rows.sort_by_key(|row| row.screen_number.unwrap_or(u32::MAX));

    DiagnosticsReport {
        schema_version: 1,
        app_version: CURRENT_VERSION.into(),
        os_build,
        simulated: false,
        language: cfg.language,
        theme: cfg.theme,
        interface_style: cfg.interface_style,
        update_channel: cfg.update_channel,
        uu_private_ipc: "disabled",
        data_dir: dir.display().to_string(),
        pending_journals: inspect_pending_journals(dir),
        displays: rows,
        warnings: inventory.warnings.clone(),
    }
}

/// Deterministic offline sample for `--ui-test` and `--simulate-diagnostics`.
/// Never enumerates or writes physical monitors.
pub fn simulated_sample(cfg: &Config, dir: &Path) -> DiagnosticsReport {
    let displays = vec![
        DisplayCapabilityDiagnostic {
            screen_number: Some(1),
            source: r"\\.\DISPLAY1".into(),
            id: r"\\?\DISPLAY#BOE0A1F#4&1a2b3c4d&0&UID256#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                .into(),
            name: "内置面板 (Simulated)".into(),
            custom_name: None,
            internal: true,
            rect: [0, 0, 1920, 1080],
            brightness_channel: "wmi",
            brightness_access: "wmi".into(),
            brightness_device_id: Some(r"wmi:display\boe0a1f\4&1a2b3c4d&0&uid256_0".into()),
            brightness_range: Some([0, 72, 100]),
            brightness_percent: Some(72),
            sdr_as_main_slider: false,
            skip_auto_reapply: false,
            hide_from_tray: false,
            hdr_present: false,
            hdr_active: false,
            sdr_white_level_raw: None,
            sdr_white_level_nits: None,
            vcp_ok: None,
            vcp_brightness_10: false,
            vcp_contrast_12: false,
            vcp_volume_62: false,
            vcp_input_60: false,
            vcp_power_d6: false,
            vcp_inputs: Vec::new(),
            vcp_error: None,
        },
        DisplayCapabilityDiagnostic {
            screen_number: Some(2),
            source: r"\\.\DISPLAY2".into(),
            id: r"\\?\DISPLAY#DEL41B2#5&9f8e7d6c&0&UID4096#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                .into(),
            name: "Dell U2723QE (Simulated)".into(),
            custom_name: Some("主工作屏".into()),
            internal: false,
            rect: [1920, 0, 5760, 2160],
            brightness_channel: "ddc",
            brightness_access: "dxva2".into(),
            brightness_device_id: Some(
                r"ddc:\\?\DISPLAY#DEL41B2#5&9f8e7d6c&0&UID4096#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                    .into(),
            ),
            brightness_range: Some([0, 64, 100]),
            brightness_percent: Some(64),
            sdr_as_main_slider: false,
            skip_auto_reapply: false,
            hide_from_tray: false,
            hdr_present: true,
            hdr_active: false,
            sdr_white_level_raw: None,
            sdr_white_level_nits: None,
            vcp_ok: Some(true),
            vcp_brightness_10: true,
            vcp_contrast_12: true,
            vcp_volume_62: true,
            vcp_input_60: true,
            vcp_power_d6: true,
            vcp_inputs: vec![0x0F, 0x11, 0x1B],
            vcp_error: None,
        },
        DisplayCapabilityDiagnostic {
            screen_number: Some(3),
            source: r"\\.\DISPLAY3".into(),
            id: r"\\?\DISPLAY#GSM5C01#5&22334455&0&UID4097#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                .into(),
            name: "LG OLED HDR (Simulated)".into(),
            custom_name: None,
            internal: false,
            rect: [-2560, 0, 0, 1440],
            brightness_channel: "sdr",
            brightness_access: "dxva2".into(),
            brightness_device_id: Some(
                r"hdr:\\?\DISPLAY#GSM5C01#5&22334455&0&UID4097#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                    .into(),
            ),
            brightness_range: Some([1000, 3000, 6000]),
            brightness_percent: Some(40),
            sdr_as_main_slider: true,
            skip_auto_reapply: false,
            hide_from_tray: false,
            hdr_present: true,
            hdr_active: true,
            sdr_white_level_raw: Some(3000),
            sdr_white_level_nits: Some(240),
            vcp_ok: Some(true),
            vcp_brightness_10: true,
            vcp_contrast_12: true,
            vcp_volume_62: false,
            vcp_input_60: true,
            vcp_power_d6: true,
            vcp_inputs: vec![0x0F, 0x11],
            vcp_error: None,
        },
    ];
    DiagnosticsReport {
        schema_version: 1,
        app_version: CURRENT_VERSION.into(),
        os_build: 26100,
        simulated: true,
        language: cfg.language,
        theme: cfg.theme,
        interface_style: cfg.interface_style,
        update_channel: cfg.update_channel,
        uu_private_ipc: "disabled",
        data_dir: dir.display().to_string(),
        pending_journals: inspect_pending_journals(dir),
        displays,
        warnings: Vec::new(),
    }
}

impl DiagnosticsReport {
    pub fn to_pretty_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|error| error.to_string())
    }

    pub fn format_text(&self, locale: Locale) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "{}: v{}  |  Windows Build: {}  |  {}",
            tr(locale, "版本", "Version"),
            self.app_version,
            self.os_build,
            if self.simulated {
                tr(locale, "模拟只读数据", "Simulated read-only")
            } else {
                tr(locale, "实机只读探测", "Live read-only probe")
            }
        );
        let _ = writeln!(
            out,
            "{}: {}  |  UU Private IPC: {}",
            tr(locale, "数据目录", "Data dir"),
            self.data_dir,
            self.uu_private_ipc
        );

        let active_journals: Vec<_> = self
            .pending_journals
            .iter()
            .filter(|j| j.present)
            .map(|j| format!("{} ({} B)", j.file, j.bytes))
            .collect();
        let _ = writeln!(
            out,
            "{}: {}",
            tr(locale, "待恢复记录", "Pending journals"),
            if active_journals.is_empty() {
                tr(locale, "无", "None").to_string()
            } else {
                active_journals.join(", ")
            }
        );
        let _ = writeln!(out);

        if self.displays.is_empty() {
            let _ = writeln!(
                out,
                "{}",
                tr(locale, "未检测到显示器。", "No displays detected.")
            );
        }

        for display in &self.displays {
            let screen = display
                .screen_number
                .map_or_else(|| display.source.clone(), |n| n.to_string());
            let kind = if display.internal {
                tr(locale, "内置", "Internal")
            } else {
                tr(locale, "外接", "External")
            };
            let title = display
                .custom_name
                .as_deref()
                .map(|c| format!("{c} ({})", display.name))
                .unwrap_or_else(|| display.name.clone());
            let _ = writeln!(
                out,
                "[{} {screen}] {title} ({kind})",
                tr(locale, "屏幕", "Display")
            );
            let _ = writeln!(out, "  ID: {}", display.id);
            let _ = writeln!(
                out,
                "  {}: ({}, {}) {}x{}",
                tr(locale, "区域", "Rect"),
                display.rect[0],
                display.rect[1],
                display.rect[2] - display.rect[0],
                display.rect[3] - display.rect[1]
            );
            let bright_desc = match (display.brightness_percent, display.brightness_range) {
                (Some(pct), Some([min, val, max])) => {
                    format!(
                        "{} / {} -> {pct}% ({val} in {min}..={max})",
                        display.brightness_channel, display.brightness_access
                    )
                }
                _ => format!(
                    "{} ({})",
                    display.brightness_channel,
                    tr(locale, "不可读", "unavailable")
                ),
            };
            let _ = writeln!(
                out,
                "  {}: {bright_desc}{}",
                tr(locale, "亮度", "Brightness"),
                if display.hdr_active && display.sdr_as_main_slider {
                    tr(locale, " [SDR 主滑块]", " [SDR main slider]")
                } else {
                    ""
                }
            );
            let hdr_desc = if display.hdr_active {
                match (display.sdr_white_level_nits, display.sdr_white_level_raw) {
                    (Some(nits), Some(raw)) => format!(
                        "{} (SDR {nits} nit, raw {raw})",
                        tr(locale, "已开启", "Active")
                    ),
                    _ => tr(locale, "已开启", "Active").into(),
                }
            } else if display.hdr_present {
                tr(locale, "支持但未开启", "Supported (inactive)").into()
            } else {
                tr(locale, "不支持 / 未探测", "Not supported").into()
            };
            let _ = writeln!(out, "  HDR: {hdr_desc}");
            if let Some(ok) = display.vcp_ok {
                if ok {
                    let mut caps = Vec::new();
                    if display.vcp_brightness_10 {
                        caps.push("0x10 Brightness");
                    }
                    if display.vcp_contrast_12 {
                        caps.push("0x12 Contrast");
                    }
                    if display.vcp_volume_62 {
                        caps.push("0x62 Volume");
                    }
                    if display.vcp_input_60 {
                        caps.push("0x60 Input");
                    }
                    if display.vcp_power_d6 {
                        caps.push("0xD6 Power");
                    }
                    let inputs: Vec<_> = display
                        .vcp_inputs
                        .iter()
                        .map(|v| format!("0x{v:02X}"))
                        .collect();
                    let _ = writeln!(
                        out,
                        "  VCP: {}{}",
                        if caps.is_empty() {
                            tr(locale, "已响应（无已识别功能码）", "OK (no known codes)").into()
                        } else {
                            caps.join(", ")
                        },
                        if inputs.is_empty() {
                            String::new()
                        } else {
                            format!(" | inputs: {}", inputs.join(", "))
                        }
                    );
                } else if let Some(err) = &display.vcp_error {
                    let _ = writeln!(out, "  VCP: {} ({err})", tr(locale, "失败", "Error"));
                }
            }
            let _ = writeln!(out);
        }

        if !self.warnings.is_empty() {
            let _ = writeln!(out, "{}:", tr(locale, "警告", "Warnings"));
            for warning in &self.warnings {
                let _ = writeln!(out, "  - {warning}");
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn simulated_diagnostics_contains_three_channels_and_scans_pending_journals() {
        let dir = std::env::temp_dir().join(format!(
            "sog-diag-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("recovery.json"), b"{}").unwrap();
        let cfg = Config::default();
        let report = simulated_sample(&cfg, &dir);
        assert!(report.simulated);
        assert_eq!(report.uu_private_ipc, "disabled");
        assert_eq!(report.displays.len(), 3);
        assert_eq!(report.displays[0].brightness_channel, "wmi");
        assert_eq!(report.displays[1].brightness_channel, "ddc");
        assert_eq!(report.displays[2].brightness_channel, "sdr");
        assert!(report
            .pending_journals
            .iter()
            .any(|j| j.file == "recovery.json" && j.present && j.bytes == 2));
        let zh = report.format_text(Locale::Zh);
        let en = report.format_text(Locale::En);
        assert!(zh.contains("待恢复记录: recovery.json"));
        assert!(en.contains("Pending journals: recovery.json"));
        let json = report.to_pretty_json().unwrap();
        assert!(json.contains("\"uu_private_ipc\": \"disabled\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspect_pending_journals_detects_sdr_and_gamma_recovery_files() {
        let dir = std::env::temp_dir().join(format!(
            "sog-diag-journals-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let expected = [
            "app-profile-sdr-white-recovery.json",
            "idle-sdr-white-recovery.json",
            "gamma-recovery.json",
        ];
        for file in expected {
            std::fs::write(dir.join(file), b"{\"version\":1}").unwrap();
        }
        let journals = inspect_pending_journals(&dir);
        for file in expected {
            assert!(
                journals
                    .iter()
                    .any(|entry| entry.file == file && entry.present && entry.bytes == 13),
                "missing expected journal {file}"
            );
        }
        assert!(journals
            .iter()
            .any(|entry| entry.file == "recovery.json" && !entry.present && entry.bytes == 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_text_only_shows_sdr_main_slider_tag_when_hdr_is_active() {
        let dir = std::env::temp_dir().join(format!(
            "sog-diag-sdr-tag-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config::default();
        let mut report = simulated_sample(&cfg, &dir);
        for display in &mut report.displays {
            display.sdr_as_main_slider = true;
            display.hdr_active = false;
        }
        let zh_inactive = report.format_text(Locale::Zh);
        let en_inactive = report.format_text(Locale::En);
        assert!(!zh_inactive.contains("[SDR 主滑块]"));
        assert!(!en_inactive.contains("[SDR main slider]"));

        report.displays[2].hdr_active = true;
        let zh_active = report.format_text(Locale::Zh);
        let en_active = report.format_text(Locale::En);
        assert_eq!(zh_active.matches("[SDR 主滑块]").count(), 1);
        assert_eq!(en_active.matches("[SDR main slider]").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
