use crate::{
    brightness::BrightnessValue,
    brightness_route::{self, Snapshot},
    config::Config,
    engine::{
        Backend, BrightnessAccess, Change, ChangeResult, Device, Journal, JournalStore, Kind,
        SdrChange, SdrChangeResult,
    },
    sdr_recovery::FileSdrRecovery,
    sdr_white,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub const PROFILE_SCHEMA_VERSION: u32 = 1;
pub const PROFILE_FILE_NAME: &str = "app-profiles.json";
pub const PROFILE_RECOVERY_FILE_NAME: &str = "app-profile-recovery.json";
pub const PROFILE_SDR_RECOVERY_FILE_NAME: &str = "app-profile-sdr-white-recovery.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppProfile {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub set_brightness: bool,
    pub show_in_menu: bool,
    pub app_paths: Vec<String>,
    pub values: BTreeMap<String, u32>,
    pub overlay_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppProfilesFile {
    pub schema_version: u32,
    pub profiles: Vec<AppProfile>,
}

#[derive(Debug, Default, Serialize)]
pub struct ProfileOutcome {
    pub active: Option<String>,
    pub changes: Vec<ChangeResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sdr_changes: Vec<SdrChangeResult>,
    pub skipped: Vec<String>,
    pub pending: Vec<String>,
    pub unrestored: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn validate_profiles(profiles: &[AppProfile]) -> Result<(), String> {
    if profiles.len() > 64 {
        return Err("应用 profile 最多保存 64 个".into());
    }
    let mut ids = BTreeSet::new();
    for profile in profiles {
        if profile.id.trim().is_empty()
            || profile.id.len() > 128
            || profile.name.trim().is_empty()
            || profile.name.chars().count() > 64
        {
            return Err("应用 profile 名称或身份无效".into());
        }
        if !ids.insert(profile.id.to_ascii_lowercase()) {
            return Err(format!("应用 profile ID 重复：{}", profile.id));
        }
        if profile.app_paths.len() > 32
            || profile.app_paths.iter().any(|path| path.trim().is_empty())
        {
            return Err(format!("应用 profile {} 的路径无效", profile.id));
        }
        if profile.values.len() > 256
            || profile.values.keys().any(|id| {
                id.trim().is_empty() || id.len() > 1024 || id.chars().any(char::is_control)
            })
            || profile.values.values().any(|value| *value > 100)
        {
            return Err(format!("应用 profile {} 的亮度目标无效", profile.id));
        }
        let mut seen_displays = BTreeSet::new();
        if profile
            .values
            .keys()
            .any(|id| !seen_displays.insert(display_key(id)))
        {
            return Err(format!(
                "应用 profile {} 包含同一显示器的重复目标",
                profile.id
            ));
        }
    }
    Ok(())
}

pub fn decode(text: &str) -> Result<Vec<AppProfile>, String> {
    let file: AppProfilesFile = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("应用 profile 读取失败：{e}"))?;
    if file.schema_version != PROFILE_SCHEMA_VERSION {
        return Err(format!(
            "应用 profile 版本不受支持：{}",
            file.schema_version
        ));
    }
    validate_profiles(&file.profiles)?;
    Ok(file.profiles)
}

pub fn load(dir: &Path) -> Result<Vec<AppProfile>, String> {
    match fs::read_to_string(dir.join(PROFILE_FILE_NAME)) {
        Ok(text) => decode(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("无法读取应用规则：{error}")),
    }
}

pub fn save(dir: &Path, profiles: &[AppProfile]) -> Result<(), String> {
    validate_profiles(profiles)?;
    crate::storage::atomic_json(
        &dir.join(PROFILE_FILE_NAME),
        &AppProfilesFile {
            schema_version: PROFILE_SCHEMA_VERSION,
            profiles: profiles.to_vec(),
        },
    )
}

pub fn select<'a>(profiles: &'a [AppProfile], executable_path: &str) -> Option<&'a AppProfile> {
    let path = executable_path.trim().replace('/', "\\").to_lowercase();
    profiles.iter().rev().find(|profile| {
        profile.enabled
            && profile.set_brightness
            && profile.app_paths.iter().any(|candidate| {
                let needle = candidate.trim().replace('/', "\\").to_lowercase();
                !needle.is_empty() && path.contains(&needle)
            })
    })
}

/// The caller serializes this with other display writes and uses a separate
/// journal from screen dimming. A focus change never replaces the saved baseline.
pub fn apply(
    backend: &mut impl Backend,
    store: &impl JournalStore,
    sdr_store: &FileSdrRecovery,
    next: Option<&AppProfile>,
    cfg: &Config,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<ProfileOutcome, String> {
    let next = next.filter(|profile| profile.enabled && profile.set_brightness);
    let mut targets = BTreeMap::new();
    for (id, &percent) in next.into_iter().flat_map(|profile| &profile.values) {
        if targets.insert(display_key(id), (id, percent)).is_some() {
            return Err("应用亮度规则包含同一显示器的重复目标".into());
        }
    }
    let mut journal = store.load()?.unwrap_or_else(|| Journal {
        version: 1,
        entries: Vec::new(),
        cursor_hidden: false,
    });
    if journal.cursor_hidden || journal.entries.iter().any(|entry| entry.kind == Kind::Hdr) {
        return Err("应用亮度恢复记录包含不适用的设备状态，原文件已保留".into());
    }
    let mut sdr_originals = sdr_store.load()?;
    let mut saved_screens = sdr_originals.keys().cloned().collect::<BTreeSet<_>>();
    if journal
        .entries
        .iter()
        .any(|entry| !saved_screens.insert(display_key(&entry.id)))
    {
        return Err("应用亮度恢复记录包含同一显示器的重复通道，原文件已保留".into());
    }
    let mut outcome = ProfileOutcome {
        active: next.map(|profile| profile.id.clone()),
        ..ProfileOutcome::default()
    };
    let preliminary = if !targets.is_empty() && current() {
        brightness_route::scan(backend, cfg, None).map(Some)
    } else {
        Ok(None)
    };
    let route = preliminary.as_ref().ok().and_then(Option::as_ref);
    let devices = route.map(device_map).unwrap_or_default();
    let brightness_to_restore = journal
        .entries
        .iter()
        .filter(|entry| {
            let key = display_key(&entry.id);
            !targets.contains_key(&key)
                || (entry.kind == Kind::External
                    && entry.access != cfg.brightness_access_for(&entry.id))
                || devices.get(&key).is_some_and(|device| {
                    route.is_some_and(|snapshot| snapshot.sdr.contains_key(&device.id))
                        || !same_brightness_binding(entry, device)
                })
        })
        .cloned()
        .collect::<Vec<_>>();
    let sdr_to_restore = sdr_originals
        .iter()
        .filter(|(id, _)| {
            !targets.contains_key(*id)
                || !cfg.sdr_as_main_slider_for(id)
                || devices.get(*id).is_some_and(|device| {
                    route.is_some_and(|snapshot| !snapshot.sdr.contains_key(&device.id))
                })
        })
        .map(|(id, &original)| (id.clone(), original))
        .collect::<BTreeMap<_, _>>();
    let mut needs_restore = brightness_to_restore
        .iter()
        .map(|entry| entry.id.clone())
        .chain(sdr_to_restore.keys().cloned())
        .collect::<BTreeSet<_>>();

    let mut restore_brightness = Vec::new();
    let rebound = !brightness_to_restore.is_empty() && current();
    if rebound {
        match backend.prepare_restore(&brightness_to_restore, false) {
            Ok(warnings) => {
                outcome.warnings.extend(warnings);
                restore_brightness.extend(brightness_to_restore.into_iter().map(|device| Change {
                    value: device.value,
                    device,
                }));
            }
            Err(error) => outcome.warnings.push(error),
        }
    }
    let mut restore_sdr = Vec::new();
    for (id, original) in sdr_to_restore {
        if !current() {
            break;
        }
        match backend.sdr_level(&id) {
            Ok(Some(before)) if sdr_white::valid_raw(before) => restore_sdr.push(SdrChange {
                logical_id: id.clone(),
                device_id: id.clone(),
                name: id,
                before,
                value: original,
            }),
            Ok(Some(_)) => outcome
                .warnings
                .push(format!("{id}：当前 SDR 白级超出量程")),
            Ok(None) => outcome
                .warnings
                .push(format!("{id}：等待 HDR 重新开启后恢复 SDR 白级")),
            Err(error) => outcome.warnings.push(format!("{id}：{error}")),
        }
    }
    let restored = current() && (!restore_brightness.is_empty() || !restore_sdr.is_empty());
    if restored {
        (outcome.changes, outcome.sdr_changes) =
            backend.apply_brightness_batch(&restore_brightness, &restore_sdr, current);
        let previous_count = journal.entries.len();
        journal.entries.retain(|entry| {
            let confirmed = needs_restore.contains(&entry.id)
                && outcome.changes.iter().any(|result| {
                    result.id == entry.id
                        && result.kind == entry.kind
                        && matches!(result.result, Ok(true))
                });
            if confirmed {
                needs_restore.remove(&entry.id);
            }
            !confirmed
        });
        if journal.entries.len() != previous_count {
            if journal.entries.is_empty() {
                store.clear()?;
            } else {
                journal.update_version();
                store.save(&journal)?;
            }
        }
        let previous_count = sdr_originals.len();
        sdr_originals.retain(|id, original| {
            let confirmed = needs_restore.contains(id)
                && outcome.sdr_changes.iter().any(|result| {
                    result.device_id.eq_ignore_ascii_case(id)
                        && result.confirmed
                        && result.after == Some(*original)
                });
            if confirmed {
                needs_restore.remove(id);
            }
            !confirmed
        });
        if sdr_originals.len() != previous_count {
            sdr_store.save(&sdr_originals)?;
        }
    }

    if !current() || targets.is_empty() {
        report_pending(&mut outcome, journal, sdr_originals, needs_restore);
        return Ok(outcome);
    }
    // Restore can rebind interfaces or change the current value. The
    // prospective scan selects the channel; only a fresh scan supplies an
    // original value after a restore.
    let mut snapshot = if rebound || restored {
        brightness_route::scan(backend, cfg, None)?
    } else {
        preliminary?.ok_or("应用亮度请求已取消")?
    };
    if !snapshot.sdr.is_empty() {
        let pending = sdr_store
            .0
            .parent()
            .ok_or_else(|| "SDR 白级恢复目录无效".to_owned())
            .and_then(sdr_white::pending_display);
        snapshot.exclude_manual_sdr(pending);
    }
    let devices = device_map(&snapshot);
    let blocked = needs_restore
        .iter()
        .map(|id| display_key(id))
        .collect::<BTreeSet<_>>();
    let mut brightness = Vec::new();
    let mut sdr = Vec::new();
    let mut new_brightness_originals = Vec::new();
    let mut new_sdr_originals = BTreeMap::new();
    for (key, (id, percent)) in targets {
        let Some(&device) = devices.get(&key).filter(|_| !blocked.contains(&key)) else {
            outcome.skipped.push(id.clone());
            continue;
        };
        let saved_brightness = journal
            .entries
            .iter()
            .find(|entry| display_key(&entry.id) == key);
        let sdr_id = snapshot.sdr.get(&device.id);
        if let Some(original) = saved_brightness
            .filter(|entry| sdr_id.is_some() || !same_brightness_binding(entry, device))
        {
            needs_restore.insert(original.id.clone());
            outcome.skipped.push(id.clone());
            continue;
        }
        if sdr_id.is_none() && sdr_originals.contains_key(&key) {
            needs_restore.insert(key);
            outcome.skipped.push(id.clone());
            continue;
        }

        let value = BrightnessValue::from(device)
            .raw_at_percent(percent, snapshot.calibration(cfg, &device.id));
        if value == device.value {
            continue;
        }
        if let Some(change) = snapshot.sdr_change(device, value) {
            if !sdr_originals.contains_key(&change.device_id) {
                new_sdr_originals.insert(change.device_id.clone(), change.before);
            }
            sdr.push(change);
        } else {
            if saved_brightness.is_none() {
                new_brightness_originals.push(device.clone());
            }
            brightness.push(Change {
                device: device.clone(),
                value,
            });
        }
    }
    outcome.warnings.extend(snapshot.inventory.warnings);
    if current() {
        if !new_brightness_originals.is_empty() {
            journal.entries.extend(new_brightness_originals);
            journal.update_version();
            store.save(&journal)?;
        }
        if !new_sdr_originals.is_empty() {
            sdr_originals.extend(new_sdr_originals);
            sdr_store.save(&sdr_originals)?;
        }
        let (changes, sdr_changes) =
            brightness_route::apply(backend, cfg, &brightness, &sdr, current);
        outcome.changes.extend(changes);
        outcome.sdr_changes.extend(sdr_changes);
    }
    report_pending(&mut outcome, journal, sdr_originals, needs_restore);
    Ok(outcome)
}

fn display_key(id: &str) -> String {
    brightness_route::sdr_id_for(id).unwrap_or_else(|| id.to_ascii_lowercase())
}

fn device_map(snapshot: &Snapshot) -> BTreeMap<String, &Device> {
    snapshot
        .inventory
        .devices
        .iter()
        .map(|device| (display_key(&device.id), device))
        .collect()
}

fn report_pending(
    outcome: &mut ProfileOutcome,
    journal: Journal,
    sdr_originals: BTreeMap<String, u32>,
    needs_restore: BTreeSet<String>,
) {
    outcome.pending = journal
        .entries
        .into_iter()
        .map(|entry| entry.id)
        .chain(sdr_originals.into_keys())
        .collect();
    outcome.unrestored = needs_restore.into_iter().collect();
}

fn same_brightness_binding(entry: &Device, device: &Device) -> bool {
    entry.id.eq_ignore_ascii_case(&device.id)
        && entry.kind == device.kind
        && entry.access == device.access
        && (entry.access != BrightnessAccess::Vcp10
            || (entry.min, entry.max) == (device.min, device.max))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn profile() -> AppProfile {
        AppProfile {
            id: "game".into(),
            name: "游戏".into(),
            enabled: true,
            set_brightness: true,
            show_in_menu: true,
            app_paths: vec!["game.exe".into(), "launcher\\".into()],
            values: BTreeMap::from([("a".into(), 20)]),
            overlay_type: "normal".into(),
        }
    }

    const DISPLAYS: [&str; 2] = [
        r"ddc:\\?\DISPLAY#SIM2000#5&test&0&UID4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
        r"ddc:\\?\DISPLAY#SIM2000#5&test&0&UID4200#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
    ];

    struct RoutedDisplays {
        percent: [u32; 2],
        vcp_max: u32,
        configured: [BrightnessAccess; 2],
        bound: [Option<BrightnessAccess>; 2],
        writes: Vec<(usize, BrightnessAccess, u32)>,
        sdr: [Result<Option<u32>, String>; 2],
        sdr_writes: Vec<(usize, u32)>,
    }

    impl RoutedDisplays {
        fn new(percent: [u32; 2]) -> Self {
            Self {
                percent,
                vcp_max: 250,
                configured: [BrightnessAccess::Dxva2; 2],
                bound: [None; 2],
                writes: Vec::new(),
                sdr: [Ok(None), Ok(None)],
                sdr_writes: Vec::new(),
            }
        }

        fn reading(&self, index: usize, access: BrightnessAccess) -> Device {
            let (min, max) = match access {
                BrightnessAccess::Dxva2 => (20, 220),
                BrightnessAccess::Vcp10 | BrightnessAccess::CustomVcp(_) => (0, self.vcp_max),
            };
            Device {
                id: DISPLAYS[index].into(),
                name: "同型号显示器".into(),
                kind: Kind::External,
                access,
                min,
                max,
                value: min + (max - min) * self.percent[index] / 100,
            }
        }

        fn index(id: &str) -> usize {
            DISPLAYS
                .iter()
                .position(|candidate| {
                    *candidate == id
                        || brightness_route::sdr_id_for(candidate).as_deref() == Some(id)
                })
                .unwrap()
        }
    }

    impl Backend for RoutedDisplays {
        fn configure_brightness(&mut self, cfg: &Config) {
            self.configured = DISPLAYS.map(|id| cfg.brightness_access_for(id));
        }

        fn scan(&mut self) -> Result<crate::engine::Inventory, String> {
            self.bound = self.configured.map(Some);
            Ok(crate::engine::Inventory {
                devices: self
                    .configured
                    .iter()
                    .enumerate()
                    .map(|(index, &access)| self.reading(index, access))
                    .collect(),
                warnings: Vec::new(),
            })
        }

        fn prepare_restore(&mut self, entries: &[Device], _: bool) -> Result<Vec<String>, String> {
            self.bound = [None; 2];
            for entry in entries {
                let index = Self::index(&entry.id);
                let live = self.reading(index, entry.access);
                if (live.min, live.max) == (entry.min, entry.max) {
                    self.bound[index] = Some(entry.access);
                }
            }
            Ok(Vec::new())
        }

        fn write(&mut self, id: &str, _: Kind, value: u32) -> Result<(), String> {
            let index = Self::index(id);
            let access = self.bound[index].ok_or("unbound device")?;
            let device = self.reading(index, access);
            if !(device.min..=device.max).contains(&value) {
                return Err("raw brightness is out of range".into());
            }
            self.writes.push((index, access, value));
            // Both interfaces address the same backlight through different raw ranges.
            self.percent[index] = (value - device.min) * 100 / (device.max - device.min);
            Ok(())
        }

        fn read(&mut self, id: &str, _: Kind) -> Result<u32, String> {
            let index = Self::index(id);
            let access = self.bound[index].ok_or("unbound device")?;
            Ok(self.reading(index, access).value)
        }

        fn sdr_level(&mut self, id: &str) -> Result<Option<u32>, String> {
            self.sdr[Self::index(id)].clone()
        }

        fn read_sdr(&mut self, id: &str) -> Result<u32, String> {
            self.sdr_level(id)?.ok_or_else(|| "HDR off".into())
        }

        fn write_sdr(
            &mut self,
            id: &str,
            value: u32,
            current: &(dyn Fn() -> bool + Sync),
        ) -> Result<(), String> {
            assert!(current());
            self.read_sdr(id)?;
            let index = Self::index(id);
            self.sdr[index] = Ok(Some(value));
            self.sdr_writes.push((index, value));
            Ok(())
        }

        fn cursor(&mut self, _: bool) -> Result<(), String> {
            panic!("application brightness must not change the cursor")
        }

        fn remote_active(&self) -> bool {
            false
        }
    }

    struct TestRecovery {
        journal: crate::engine::FileJournal,
        sdr: FileSdrRecovery,
    }

    impl TestRecovery {
        fn new() -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                "test-data-profile-{}-{}.json",
                std::process::id(),
                crate::storage::test_sequence()
            ));
            Self {
                sdr: FileSdrRecovery(path.with_extension("sdr.json")),
                journal: crate::engine::FileJournal(path),
            }
        }
    }

    impl Drop for TestRecovery {
        fn drop(&mut self) {
            let _ = self.journal.clear();
            let _ = fs::remove_file(&self.sdr.0);
        }
    }

    fn apply_vcp_profile() -> (RoutedDisplays, TestRecovery, Config, AppProfile) {
        let store = TestRecovery::new();
        let first_path = DISPLAYS[0].strip_prefix("ddc:").unwrap();
        let cfg = Config {
            display_preferences: BTreeMap::from([(
                first_path.into(),
                crate::config::DisplayPreference {
                    brightness_access: BrightnessAccess::Vcp10,
                    ..Default::default()
                },
            )]),
            ..Config::default()
        };
        cfg.validate().unwrap();
        let selected = AppProfile {
            values: BTreeMap::from([(DISPLAYS[0].into(), 20), (DISPLAYS[1].into(), 40)]),
            ..profile()
        };
        let mut backend = RoutedDisplays::new([70, 60]);
        let outcome = apply(
            &mut backend,
            &store.journal,
            &store.sdr,
            Some(&selected),
            &cfg,
            &|| true,
        )
        .unwrap();
        assert_eq!(outcome.changes.len(), 2);
        assert!(outcome
            .changes
            .iter()
            .all(|change| change.result == Ok(true)));
        (backend, store, cfg, selected)
    }

    #[test]
    fn profile_restart_restores_each_same_model_screen_through_its_saved_interface() {
        let (backend, store, _, _) = apply_vcp_profile();
        assert_eq!(
            backend.writes,
            [
                (0, BrightnessAccess::Vcp10, 50),
                (1, BrightnessAccess::Dxva2, 100)
            ]
        );
        let recovery = store.journal.load().unwrap().unwrap();
        assert_eq!(recovery.version, 2);
        assert_eq!(recovery.entries[0].id, DISPLAYS[0]);
        assert_eq!(recovery.entries[0].access, BrightnessAccess::Vcp10);
        assert_eq!(
            (recovery.entries[0].value, recovery.entries[0].max),
            (175, 250)
        );
        assert_eq!(recovery.entries[1].id, DISPLAYS[1]);
        assert_eq!(recovery.entries[1].access, BrightnessAccess::Dxva2);
        assert_eq!(recovery.entries[1].value, 140);

        let mut restarted = RoutedDisplays::new(backend.percent);
        let outcome = apply(
            &mut restarted,
            &store.journal,
            &store.sdr,
            None,
            &Config::default(),
            &|| true,
        )
        .unwrap();
        assert!(outcome.pending.is_empty());
        assert_eq!(
            restarted.writes,
            [
                (0, BrightnessAccess::Vcp10, 175),
                (1, BrightnessAccess::Dxva2, 140)
            ]
        );
        assert_eq!(restarted.percent, [70, 60]);
        assert!(store.journal.load().unwrap().is_none());
    }

    #[test]
    fn profile_switch_restores_before_sampling_the_new_interface() {
        let (mut backend, store, _, selected) = apply_vcp_profile();
        backend.writes.clear();
        let cfg = Config::default();
        apply(
            &mut backend,
            &store.journal,
            &store.sdr,
            Some(&selected),
            &cfg,
            &|| true,
        )
        .unwrap();
        assert_eq!(
            backend.writes,
            [
                (0, BrightnessAccess::Vcp10, 175),
                (0, BrightnessAccess::Dxva2, 60)
            ]
        );
        let recovery = store.journal.load().unwrap().unwrap();
        assert_eq!(recovery.version, 1);
        let first = recovery
            .entries
            .iter()
            .find(|entry| entry.id == DISPLAYS[0])
            .unwrap();
        assert_eq!(first.access, BrightnessAccess::Dxva2);
        assert_eq!((first.min, first.value, first.max), (20, 160, 220));
        apply(
            &mut backend,
            &store.journal,
            &store.sdr,
            None,
            &cfg,
            &|| true,
        )
        .unwrap();
        assert_eq!(backend.percent, [70, 60]);
        assert!(store.journal.load().unwrap().is_none());
    }

    #[test]
    fn profile_range_change_keeps_old_baseline_and_blocks_new_interface_writes() {
        let (mut backend, store, cfg, mut selected) = apply_vcp_profile();
        backend.writes.clear();
        backend.vcp_max = 500;
        selected.values.insert(DISPLAYS[0].into(), 48);
        let saved = fs::read(&store.journal.0).unwrap();
        for cfg in [cfg, Config::default()] {
            let outcome = apply(
                &mut backend,
                &store.journal,
                &store.sdr,
                Some(&selected),
                &cfg,
                &|| true,
            )
            .unwrap();
            assert!(outcome.skipped.iter().any(|id| id == DISPLAYS[0]));
            assert!(outcome.pending.iter().any(|id| id == DISPLAYS[0]));
            assert!(backend.writes.is_empty());
            assert_eq!(fs::read(&store.journal.0).unwrap(), saved);
        }
    }

    #[test]
    fn profile_switch_preserves_sdr_original_and_blocks_other_channel_until_restored() {
        let first_display = DISPLAYS[0];
        let hdr = brightness_route::sdr_id_for(first_display).unwrap();
        let store = TestRecovery::new();
        let mut backend = RoutedDisplays::new([70, 60]);
        backend.sdr[0] = Ok(Some(1777));
        let cfg_sdr = Config {
            display_preferences: BTreeMap::from([(
                first_display.strip_prefix("ddc:").unwrap().into(),
                crate::config::DisplayPreference {
                    sdr_as_main_slider: true,
                    ..Default::default()
                },
            )]),
            ..Config::default()
        };
        let first = AppProfile {
            values: BTreeMap::from([(first_display.into(), 20)]),
            ..profile()
        };
        let second = AppProfile {
            id: "evening".into(),
            values: BTreeMap::from([(first_display.into(), 0)]),
            ..profile()
        };
        for next in [&first, &second] {
            let outcome = apply(
                &mut backend,
                &store.journal,
                &store.sdr,
                Some(next),
                &cfg_sdr,
                &|| true,
            )
            .unwrap();
            assert!(outcome.changes.is_empty());
            assert_eq!(outcome.sdr_changes.len(), 1);
            assert!(outcome.sdr_changes[0].confirmed);
            assert_eq!(store.sdr.load().unwrap()[&hdr], 1777);
        }
        assert_eq!(backend.sdr_writes, [(0, 2000), (0, sdr_white::MIN_RAW)]);
        assert!(store.journal.load().unwrap().is_none());

        backend.sdr[0] = Err("SDR device disconnected".into());
        let cfg_standard = Config {
            hdr_auto_sdr: false,
            ..Config::default()
        };
        let outcome = apply(
            &mut backend,
            &store.journal,
            &store.sdr,
            Some(&first),
            &cfg_standard,
            &|| true,
        )
        .unwrap();
        assert_eq!(outcome.unrestored, std::slice::from_ref(&hdr));
        assert_eq!(outcome.skipped, [first_display]);
        assert!(backend.writes.is_empty());
        assert_eq!(store.sdr.load().unwrap()[&hdr], 1777);

        backend.sdr[0] = Ok(Some(sdr_white::MIN_RAW));
        let outcome = apply(
            &mut backend,
            &store.journal,
            &store.sdr,
            Some(&first),
            &cfg_standard,
            &|| true,
        )
        .unwrap();
        assert!(outcome.unrestored.is_empty());
        assert_eq!(backend.sdr_writes[2..], [(0, 1777)]);
        assert_eq!(backend.writes, [(0, BrightnessAccess::Dxva2, 60)]);
        assert!(store.sdr.load().unwrap().is_empty());
        assert_eq!(store.journal.load().unwrap().unwrap().entries[0].value, 160);
    }

    #[test]
    fn matching_is_case_insensitive_and_last_profile_wins() {
        let first = profile();
        let mut second = profile();
        second.id = "game-override".into();
        let profiles = [first, second];
        let selected = select(&profiles, r"C:\Games\GAME.EXE").unwrap();
        assert_eq!(selected.id, "game-override");
    }

    #[test]
    fn profile_values_are_percentages_for_non_standard_ranges() {
        let device = crate::engine::Device {
            id: "b".into(),
            name: "外接".into(),
            kind: Kind::External,
            access: BrightnessAccess::Dxva2,
            min: 20,
            value: 40,
            max: 200,
        };
        let reading = BrightnessValue::from(&device);
        assert_eq!(reading.raw_at_percent(25, None), 65);
        assert_eq!(reading.raw_at_percent(100, None), 200);
    }

    #[test]
    fn save_roundtrips_profiles_and_rejects_invalid_values() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-profile-save-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ));
        let _ = fs::remove_dir_all(&dir);
        let value = profile();
        save(&dir, std::slice::from_ref(&value)).unwrap();
        assert_eq!(load(&dir).unwrap(), vec![value.clone()]);

        let mut invalid = value;
        invalid.values.insert("a".into(), 101);
        let error = save(&dir, &[invalid]).unwrap_err();
        assert!(error.contains("亮度目标无效"));
        assert_eq!(load(&dir).unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn select_skips_non_brightness_profiles_and_normalizes_slashes() {
        let mut skipped = profile();
        skipped.set_brightness = false;
        let mut active = profile();
        active.id = "active".into();
        active.app_paths = vec!["tools/editor.exe".into()];
        let profiles = vec![skipped, active];
        assert!(select(&profiles, r"C:\Games\game.exe").is_none());
        assert_eq!(
            select(&profiles, r"D:\Apps\Tools\Editor.exe").map(|p| p.id.as_str()),
            Some("active")
        );
    }
}
