use crate::{
    brightness::{BrightnessValue, CalibrationCurve},
    config::{brightness_monitor_path, display_is_selected, Config},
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
            if let Some(id) = sdr_id_for(&device.id) {
                match backend.sdr_level(&id) {
                    Ok(None) => {}
                    Ok(Some(raw)) if sdr_white::valid_raw(raw) => {
                        device.min = MIN_RAW;
                        device.value = raw;
                        device.max = MAX_RAW;
                        sdr.insert(device.id.clone(), id);
                    }
                    result => {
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
    // expose an SDR slider when the preference was set in Display Settings.
    for (path, preference) in &cfg.display_preferences {
        if !preference.sdr_as_main_slider || !display_is_selected(path, selected) {
            continue;
        }
        let path = path.to_ascii_lowercase();
        if !seen.insert(path.clone()) {
            continue;
        }
        match backend.standalone_sdr_level(&path) {
            Ok(Some((id, name, kind, raw))) if sdr_white::valid_raw(raw) => {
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
            Err(error) => {
                unavailable.insert(format!("hdr:{path}"));
                inventory.warnings.push(error);
            }
            Ok(None) => {}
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
        if let Some(id) = sdr_id_for(id) {
            if backend.sdr_level(&id)?.is_some() {
                return Err("HDR 已启用，请刷新并重新调光".into());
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
}
