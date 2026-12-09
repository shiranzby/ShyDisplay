use crate::{
    brightness::{BrightnessValue, CalibrationCurve},
    config::{brightness_monitor_path, display_is_selected, Config, HdrBrightnessMode},
    engine::{
        Backend, Change, ChangeResult, Device, Inventory, Kind, ScanRequest, SdrChange,
        SdrChangeResult,
    },
    sdr_white::{self, MAX_RAW, MIN_RAW},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

pub struct Snapshot {
    pub inventory: Inventory,
    /// Maps the existing brightness identity to its active SDR provider.
    pub sdr: BTreeMap<String, String>,
    /// Displays whose configured channel cannot receive this request.
    pub unavailable: BTreeSet<String>,
}

impl Snapshot {
    /// A failed manual SDR write owns its channel until the original is restored.
    pub fn exclude_manual_sdr(&mut self, pending: Result<Option<String>, String>) {
        if self.sdr.is_empty() {
            return;
        }
        let owner = match pending {
            Ok(None) => return,
            Ok(Some(id)) => Some(id),
            Err(error) => {
                self.inventory.warnings.push(format!(
                    "无法确认手动 SDR 白级恢复状态，暂缓 SDR 调光：{error}"
                ));
                None
            }
        };
        let warnings = &mut self.inventory.warnings;
        self.inventory.devices.retain(|device| {
            let blocked = self.sdr.get(&device.id).is_some_and(|provider| {
                owner
                    .as_deref()
                    .is_none_or(|id| provider.eq_ignore_ascii_case(id))
            });
            if blocked {
                self.sdr.remove(&device.id);
                self.unavailable.insert(device.id.clone());
                if owner.is_some() {
                    warnings.push(format!(
                        "{}：请先在 SDR 白级设置中恢复上次手动调整",
                        device.name
                    ));
                }
            }
            !blocked
        });
    }

    pub fn calibration<'a>(&self, cfg: &'a Config, id: &str) -> Option<&'a CalibrationCurve> {
        if self.sdr.contains_key(id) {
            None
        } else {
            cfg.calibration_for(id)
        }
    }

    pub fn sdr_change(&self, device: &Device, value: u32) -> Option<SdrChange> {
        Some(SdrChange {
            logical_id: device.id.clone(),
            device_id: self.sdr.get(&device.id)?.clone(),
            name: device.name.clone(),
            before: device.value,
            value,
        })
    }
}

pub fn sdr_id_for(device_id: &str) -> Option<String> {
    brightness_monitor_path(device_id).map(|path| format!("hdr:{}", path.to_ascii_lowercase()))
}

fn strip_display_warnings(warnings: &mut Vec<String>, name: &str) {
    if name.is_empty() {
        return;
    }
    let zh_prefix = format!("{name}：");
    let ascii_prefix = format!("{name}:");
    warnings
        .retain(|warning| !warning.starts_with(&zh_prefix) && !warning.starts_with(&ascii_prefix));
}

/// Keep each display's existing identity for presets, CLI and the slider.
/// Probe active HDR independently of the HDR toggle used by simulated-off.
pub fn scan(
    backend: &mut impl Backend,
    cfg: &Config,
    selected: Option<&[String]>,
) -> Result<Snapshot, String> {
    backend.configure_brightness(cfg);
    let mut inventory = backend.scan_selected(
        ScanRequest {
            external: true,
            internal: true,
            hdr: false,
        },
        selected,
    )?;
    let mut sdr = BTreeMap::new();
    let mut unavailable = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut devices = Vec::new();
    for mut device in inventory.devices {
        if device.kind == Kind::Hdr {
            continue;
        }
        let path = brightness_monitor_path(&device.id);
        let identity = path.as_deref().unwrap_or(&device.id).to_ascii_lowercase();
        if !seen.insert(identity) {
            return Err("同一显示器对应多个亮度设备，已暂停本次调光".into());
        }
        if cfg.sdr_as_main_slider_for(&device.id) {
            let explicit_sdr =
                cfg.hdr_brightness_mode_for(&device.id) == HdrBrightnessMode::SdrWhiteLevel;
            if let Some(id) = sdr_id_for(&device.id) {
                match backend.sdr_level(&id) {
                    Ok(None) => {}
                    Ok(Some(raw)) if sdr_white::valid_raw(raw) => {
                        device.min = MIN_RAW;
                        device.value = raw;
                        device.max = MAX_RAW;
                        sdr.insert(device.id.clone(), id);
                    }
                    result if explicit_sdr => {
                        let reason = match result {
                            Ok(Some(raw)) => format!("原始值 {raw} 超出 SDR 白级量程"),
                            Err(error) => error,
                            Ok(None) => unreachable!(),
                        };
                        inventory
                            .warnings
                            .push(format!("{}：{reason}", device.name));
                        unavailable.insert(device.id.clone());
                        continue;
                    }
                    Ok(Some(raw)) => {
                        inventory.warnings.push(format!(
                            "{}：原始值 {raw} 超出 SDR 白级量程，已回退硬件亮度",
                            device.name
                        ));
                    }
                    Err(_) => {
                        // In Auto mode, fall back cleanly to the working hardware channel when
                        // the display or backend cannot query SDR white level.
                    }
                }
            }
        }
        if device.min < device.max && (device.min..=device.max).contains(&device.value) {
            devices.push(device);
        } else {
            inventory
                .warnings
                .push(format!("{}：当前亮度读数或量程无效，已跳过", device.name));
            unavailable.insert(device.id);
        }
    }
    // An HDR display without a working DDC/WMI brightness control can still
    // expose an SDR slider via global auto-SDR or per-display preference.
    let mut standalone_candidates = Vec::new();
    for path in cfg.display_preferences.keys() {
        if cfg.sdr_as_main_slider_for(&format!("ddc:{path}")) && display_is_selected(path, selected)
        {
            standalone_candidates.push(path.clone());
        }
    }
    for path in backend.active_hdr_display_paths() {
        if cfg.sdr_as_main_slider_for(&format!("ddc:{path}"))
            && display_is_selected(&path, selected)
        {
            standalone_candidates.push(path);
        }
    }
    for path in standalone_candidates {
        let path = path.to_ascii_lowercase();
        if !seen.insert(path.clone()) {
            continue;
        }
        let explicit_sdr =
            cfg.hdr_brightness_mode_for(&format!("ddc:{path}")) == HdrBrightnessMode::SdrWhiteLevel;
        match backend.standalone_sdr_level(&path) {
            Ok(Some((id, name, kind, raw))) if sdr_white::valid_raw(raw) => {
                strip_display_warnings(&mut inventory.warnings, &name);
                sdr.insert(id.clone(), format!("hdr:{path}"));
                devices.push(Device {
                    id,
                    name,
                    kind,
                    access: Default::default(),
                    min: MIN_RAW,
                    value: raw,
                    max: MAX_RAW,
                });
            }
            Ok(Some((id, name, _, raw))) => {
                unavailable.insert(id);
                inventory
                    .warnings
                    .push(format!("{name}：原始值 {raw} 超出 SDR 白级量程"));
            }
            Err(error) if explicit_sdr => {
                unavailable.insert(format!("hdr:{path}"));
                inventory.warnings.push(error);
            }
            Err(_) | Ok(None) => {}
        }
    }
    inventory.devices = devices;
    Ok(Snapshot {
        inventory,
        sdr,
        unavailable,
    })
}

/// Recheck the channel immediately before an opted-in display receives a
/// standard write. A pending transition must not update the other channel.
pub fn standard_preflight(
    backend: &mut impl Backend,
    cfg: &Config,
    change: &Change,
) -> Result<(), String> {
    let id = &change.device.id;
    if cfg.sdr_as_main_slider_for(id) {
        let explicit_sdr = cfg.hdr_brightness_mode_for(id) == HdrBrightnessMode::SdrWhiteLevel;
        if let Some(id) = sdr_id_for(id) {
            match backend.sdr_level(&id) {
                Ok(Some(_)) => return Err("HDR 已启用，请刷新并重新调光".into()),
                Ok(None) => {}
                Err(error) if explicit_sdr => return Err(error),
                Err(_) => {}
            }
        }
    }
    Ok(())
}

pub fn apply(
    backend: &mut impl Backend,
    cfg: &Config,
    changes: &[Change],
    sdr: &[SdrChange],
    current: &(dyn Fn() -> bool + Sync),
) -> (Vec<ChangeResult>, Vec<SdrChangeResult>) {
    if !changes
        .iter()
        .any(|change| cfg.sdr_as_main_slider_for(&change.device.id))
    {
        return backend.apply_brightness_batch(changes, sdr, current);
    }
    let start = Instant::now();
    let mut permitted = Vec::new();
    let mut outcomes = Vec::new();
    for change in changes {
        if !current() {
            outcomes.push(ChangeResult::completed(
                change,
                start,
                Instant::now(),
                Ok(false),
            ));
            continue;
        }
        match standard_preflight(backend, cfg, change) {
            Ok(()) => {
                permitted.push(change.clone());
            }
            Err(error) => outcomes.push(ChangeResult::completed(
                change,
                start,
                Instant::now(),
                Err(format!("{}：{error}", change.device.name)),
            )),
        }
    }
    let (standard, white) = backend.apply_brightness_batch(&permitted, sdr, current);
    outcomes.extend(standard);
    (outcomes, white)
}

pub fn sdr_percent(raw: u32) -> u32 {
    BrightnessValue {
        min: MIN_RAW,
        value: raw,
        max: MAX_RAW,
    }
    .percent()
}

pub fn sdr_raw_at_percent(percent: u32) -> u32 {
    BrightnessValue {
        min: MIN_RAW,
        value: MIN_RAW,
        max: MAX_RAW,
    }
    .raw_at_percent(percent, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_manual_sdr_blocks_only_the_owned_route_or_all_sdr_when_unreadable() {
        let first = r"ddc:\\?\DISPLAY#SIM7777#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let second = r"ddc:\\?\DISPLAY#SIM7777#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let standard = r"wmi:DISPLAY\SIM7777\C_0";
        let provider = sdr_id_for(first).unwrap();
        let unrelated_provider = sdr_id_for(second).unwrap();
        let mut snapshot = Snapshot {
            inventory: Inventory {
                devices: [first, second, standard]
                    .into_iter()
                    .map(|id| {
                        let (kind, min, value, max) = if id == standard {
                            (Kind::Internal, 0, 42, 100)
                        } else {
                            (Kind::External, MIN_RAW, 1763, MAX_RAW)
                        };
                        Device {
                            id: id.into(),
                            name: id.into(),
                            kind,
                            access: Default::default(),
                            min,
                            value,
                            max,
                        }
                    })
                    .collect(),
                warnings: Vec::new(),
            },
            sdr: BTreeMap::from([
                (first.into(), provider.clone()),
                (second.into(), unrelated_provider.clone()),
            ]),
            unavailable: BTreeSet::new(),
        };

        snapshot.exclude_manual_sdr(Ok(Some(provider.to_ascii_uppercase())));
        assert_eq!(
            snapshot
                .inventory
                .devices
                .iter()
                .map(|d| d.id.as_str())
                .collect::<Vec<_>>(),
            [second, standard]
        );
        assert_eq!(
            snapshot.sdr,
            BTreeMap::from([(second.into(), unrelated_provider)])
        );
        assert_eq!(snapshot.unavailable, BTreeSet::from([first.into()]));
        assert_eq!(snapshot.inventory.warnings.len(), 1);

        snapshot.exclude_manual_sdr(Err("恢复记录损坏".into()));
        assert_eq!(snapshot.inventory.devices.len(), 1);
        assert_eq!(snapshot.inventory.devices[0].id, standard);
        assert!(snapshot.sdr.is_empty());
        assert_eq!(
            snapshot.unavailable,
            BTreeSet::from([first.into(), second.into()])
        );
        assert!(snapshot.inventory.warnings[1].contains("恢复记录损坏"));
    }

    #[test]
    fn auto_sdr_discovers_standalone_hdr_strips_stale_ddc_warning_and_honors_hardware_mode() {
        use crate::config::{DisplayPreference, HdrBrightnessMode};

        const OLED_PATH: &str =
            r"\\?\DISPLAY#OLED01#5&hdr&0&UID100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        const HARDWARE_PATH: &str =
            r"\\?\DISPLAY#DELL02#5&hdr&0&UID200#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        const SDR_OFF_PATH: &str =
            r"\\?\DISPLAY#ASUS03#5&sdr&0&UID300#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

        struct MockBackend {
            devices: Vec<Device>,
            warnings: Vec<String>,
            active_hdr: Vec<String>,
            sdr_levels: BTreeMap<String, Option<u32>>,
            standalone: BTreeMap<String, (String, String, Kind, u32)>,
        }

        impl Backend for MockBackend {
            fn scan(&mut self) -> Result<Inventory, String> {
                Ok(Inventory {
                    devices: self.devices.clone(),
                    warnings: self.warnings.clone(),
                })
            }
            fn write(&mut self, _: &str, _: Kind, _: u32) -> Result<(), String> {
                Ok(())
            }
            fn read(&mut self, _: &str, _: Kind) -> Result<u32, String> {
                Ok(50)
            }
            fn active_hdr_display_paths(&mut self) -> Vec<String> {
                self.active_hdr.clone()
            }
            fn sdr_level(&mut self, id: &str) -> Result<Option<u32>, String> {
                Ok(self
                    .sdr_levels
                    .get(&id.to_ascii_lowercase())
                    .copied()
                    .flatten())
            }
            fn standalone_sdr_level(
                &mut self,
                path: &str,
            ) -> Result<Option<(String, String, Kind, u32)>, String> {
                Ok(self.standalone.get(&path.to_ascii_lowercase()).cloned())
            }
            fn cursor(&mut self, _: bool) -> Result<(), String> {
                Ok(())
            }
            fn remote_active(&self) -> bool {
                false
            }
        }

        let hw_id = format!("ddc:{HARDWARE_PATH}");
        let sdr_off_id = format!("ddc:{SDR_OFF_PATH}");
        let oled_id = format!("ddc:{OLED_PATH}");
        let mut backend = MockBackend {
            devices: vec![
                Device {
                    id: hw_id.clone(),
                    name: "Dell Hardware".into(),
                    kind: Kind::External,
                    access: Default::default(),
                    min: 0,
                    value: 64,
                    max: 100,
                },
                Device {
                    id: sdr_off_id.clone(),
                    name: "Asus SDR".into(),
                    kind: Kind::External,
                    access: Default::default(),
                    min: 0,
                    value: 45,
                    max: 100,
                },
            ],
            warnings: vec![
                "LG OLED：DDC 亮度读取失败（已锁定）".into(),
                "LG OLED: DDC/CI unsupported in HDR".into(),
                "Other Monitor：DDC 亮度读取失败".into(),
            ],
            active_hdr: vec![OLED_PATH.into(), HARDWARE_PATH.into()],
            sdr_levels: BTreeMap::from([
                (
                    format!("hdr:{}", HARDWARE_PATH.to_ascii_lowercase()),
                    Some(3000),
                ),
                (format!("hdr:{}", SDR_OFF_PATH.to_ascii_lowercase()), None),
            ]),
            standalone: BTreeMap::from([(
                OLED_PATH.to_ascii_lowercase(),
                (oled_id.clone(), "LG OLED".into(), Kind::External, 2500),
            )]),
        };

        let mut cfg = Config::default();
        assert!(cfg.hdr_auto_sdr);
        cfg.display_preferences.insert(
            HARDWARE_PATH.into(),
            DisplayPreference {
                hdr_brightness_mode: HdrBrightnessMode::Hardware,
                ..DisplayPreference::default()
            },
        );

        let snapshot = scan(&mut backend, &cfg, None).unwrap();
        // OLED discovered standalone via active_hdr_display_paths with SDR white level.
        assert_eq!(snapshot.inventory.devices.len(), 3);
        let oled = snapshot
            .inventory
            .devices
            .iter()
            .find(|d| d.id == oled_id)
            .unwrap();
        assert_eq!((oled.min, oled.value, oled.max), (MIN_RAW, 2500, MAX_RAW));
        assert_eq!(
            snapshot.sdr.get(&oled_id).map(String::as_str),
            Some(format!("hdr:{}", OLED_PATH.to_ascii_lowercase()).as_str())
        );

        // Stale DDC warnings for LG OLED are stripped; unrelated warnings remain.
        assert_eq!(
            snapshot.inventory.warnings,
            vec!["Other Monitor：DDC 亮度读取失败"]
        );

        // Hardware override keeps DDC/CI even though hdr_auto_sdr == true and HDR is active.
        let hw = snapshot
            .inventory
            .devices
            .iter()
            .find(|d| d.id == hw_id)
            .unwrap();
        assert_eq!((hw.min, hw.value, hw.max), (0, 64, 100));
        assert!(!snapshot.sdr.contains_key(&hw_id));

        // Inactive HDR display seamlessly uses hardware DDC/CI.
        let sdr_off = snapshot
            .inventory
            .devices
            .iter()
            .find(|d| d.id == sdr_off_id)
            .unwrap();
        assert_eq!((sdr_off.min, sdr_off.value, sdr_off.max), (0, 45, 100));
        assert!(!snapshot.sdr.contains_key(&sdr_off_id));
    }
}
