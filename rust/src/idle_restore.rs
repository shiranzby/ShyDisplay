use crate::{
    brightness_route,
    config::Config,
    engine::{
        Backend, Change, ChangeResult, FileJournal, Journal, JournalStore, Kind, SdrChange,
        SdrChangeResult,
    },
    sdr_recovery::FileSdrRecovery,
    sdr_white,
};
use serde::Serialize;
use std::{collections::BTreeMap, path::Path};

pub const RECOVERY_FILE_NAME: &str = "idle-brightness-recovery.json";
pub const SDR_RECOVERY_FILE_NAME: &str = "idle-sdr-white-recovery.json";

#[derive(Debug, Default, Serialize)]
pub struct IdleOutcome {
    pub changes: Vec<ChangeResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sdr_changes: Vec<SdrChangeResult>,
    pub warnings: Vec<String>,
    pub superseded: bool,
    #[serde(skip)]
    preparation_failed: bool,
}

impl IdleOutcome {
    pub fn succeeded(&self) -> bool {
        !self.superseded
            && !self.preparation_failed
            && self
                .changes
                .iter()
                .all(|change| matches!(change.result, Ok(true)))
            && self.sdr_changes.iter().all(|change| change.confirmed)
    }

    fn fail_preparation(&mut self, warning: String) {
        self.preparation_failed = true;
        self.warnings.push(warning);
    }
}

/// Invalid or unreadable records still require attention and must block entry.
pub fn pending(dir: &Path) -> bool {
    [RECOVERY_FILE_NAME, SDR_RECOVERY_FILE_NAME]
        .iter()
        .any(|name| dir.join(name).try_exists().unwrap_or(true))
}

/// The caller serializes this with other display writes and recovery layers.
pub fn enter(
    backend: &mut impl Backend,
    dir: &Path,
    cfg: &Config,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<IdleOutcome, String> {
    let store = FileJournal(dir.join(RECOVERY_FILE_NAME));
    let sdr_store = FileSdrRecovery(dir.join(SDR_RECOVERY_FILE_NAME));
    if pending(dir) {
        return Err("上次空闲压暗的亮度原值尚未恢复".into());
    }
    if !current() {
        return Ok(IdleOutcome {
            superseded: true,
            ..IdleOutcome::default()
        });
    }
    let mut snapshot = brightness_route::scan(backend, cfg, cfg.selected_displays.as_deref())?;
    if !snapshot.sdr.is_empty() {
        snapshot.exclude_manual_sdr(sdr_white::pending_display(dir));
    }
    let mut outcome = IdleOutcome {
        warnings: snapshot.inventory.warnings,
        preparation_failed: snapshot
            .unavailable
            .iter()
            .any(|id| !cfg.skips_auto_reapply(id)),
        ..IdleOutcome::default()
    };
    let mut journal = Journal {
        version: 1,
        entries: Vec::new(),
        cursor_hidden: false,
    };
    let mut standard = Vec::new();
    let mut sdr = Vec::new();
    let mut sdr_originals = BTreeMap::new();
    for device in snapshot.inventory.devices {
        if device.value == device.min || cfg.skips_auto_reapply(&device.id) {
            continue;
        }
        if let Some(id) = snapshot.sdr.get(&device.id) {
            if sdr_originals
                .insert(id.to_ascii_lowercase(), device.value)
                .is_some()
            {
                return Err("检测到重复的 SDR 显示器身份，已取消空闲压暗".into());
            }
            sdr.push(SdrChange {
                logical_id: device.id,
                device_id: id.clone(),
                name: device.name,
                before: device.value,
                value: device.min,
            });
        } else {
            let change = Change {
                value: device.min,
                device,
            };
            if let Err(error) = brightness_route::standard_preflight(backend, cfg, &change) {
                outcome.fail_preparation(format!("{}：{error}", change.device.name));
                continue;
            }
            journal.entries.push(change.device.clone());
            standard.push(change);
        }
    }
    if !current() {
        outcome.superseded = true;
        return Ok(outcome);
    }
    if !journal.entries.is_empty() {
        journal.update_version();
        store.save(&journal)?;
    }
    if !sdr_originals.is_empty() {
        sdr_store.save(&sdr_originals)?;
    }
    apply(backend, &standard, &sdr, outcome, current)
}

pub fn restore(
    backend: &mut impl Backend,
    dir: &Path,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<IdleOutcome, String> {
    let store = FileJournal(dir.join(RECOVERY_FILE_NAME));
    let sdr_store = FileSdrRecovery(dir.join(SDR_RECOVERY_FILE_NAME));
    let mut outcome = IdleOutcome::default();
    let journal = match store.load() {
        Ok(Some(journal))
            if journal.cursor_hidden
                || journal.entries.iter().any(|entry| entry.kind == Kind::Hdr) =>
        {
            outcome.fail_preparation("空闲亮度恢复记录包含其他显示状态，原文件已保留".into());
            None
        }
        Ok(journal) => journal,
        Err(error) => {
            outcome.fail_preparation(error);
            None
        }
    };
    let mut sdr_originals = match sdr_store.load() {
        Ok(originals) => Some(originals),
        Err(error) => {
            outcome.fail_preparation(error);
            None
        }
    };
    if !current() {
        outcome.superseded = true;
        return Ok(outcome);
    }
    let mut standard = Vec::new();
    if let Some(journal) = journal
        .as_ref()
        .filter(|journal| !journal.entries.is_empty())
    {
        match backend.prepare_restore(&journal.entries, false) {
            Ok(warnings) => {
                outcome.warnings.extend(warnings);
                standard.extend(journal.entries.iter().cloned().map(|device| Change {
                    value: device.value,
                    device,
                }));
            }
            Err(error) => outcome.fail_preparation(error),
        }
    }
    let mut sdr = Vec::new();
    for (id, &original) in sdr_originals.iter().flat_map(BTreeMap::iter) {
        if !current() {
            outcome.superseded = true;
            return Ok(outcome);
        }
        match backend.sdr_level(id) {
            Ok(Some(before)) if sdr_white::valid_raw(before) => sdr.push(SdrChange {
                logical_id: id.clone(),
                device_id: id.clone(),
                name: id.clone(),
                before,
                value: original,
            }),
            Ok(Some(_)) => outcome.fail_preparation(format!("{id}：当前 SDR 白级超出量程")),
            Ok(None) => outcome.fail_preparation(format!("{id}：等待 HDR 重新开启后恢复 SDR 白级")),
            Err(error) => outcome.fail_preparation(format!("{id}：{error}")),
        }
    }
    let outcome = apply(backend, &standard, &sdr, outcome, current)?;
    let standard_cleanup = if let Some(mut journal) = journal {
        let original_count = journal.entries.len();
        journal.entries.retain(|entry| {
            !outcome.changes.iter().any(|change| {
                change.id == entry.id
                    && change.kind == entry.kind
                    && matches!(change.result, Ok(true))
            })
        });
        if journal.entries.is_empty() {
            store.clear()
        } else if journal.entries.len() < original_count {
            journal.update_version();
            store.save(&journal)
        } else {
            Ok(())
        }
    } else {
        Ok(())
    };
    let sdr_cleanup = if let Some(originals) = sdr_originals.as_mut() {
        let original_count = originals.len();
        originals.retain(|id, original| {
            !outcome.sdr_changes.iter().any(|change| {
                change.device_id.eq_ignore_ascii_case(id)
                    && change.confirmed
                    && change.after == Some(*original)
            })
        });
        if originals.len() < original_count || (originals.is_empty() && sdr_store.0.exists()) {
            sdr_store.save(originals)
        } else {
            Ok(())
        }
    } else {
        Ok(())
    };
    standard_cleanup.and(sdr_cleanup)?;
    Ok(outcome)
}

fn apply(
    backend: &mut impl Backend,
    standard: &[Change],
    sdr: &[SdrChange],
    mut outcome: IdleOutcome,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<IdleOutcome, String> {
    if !current() {
        outcome.superseded = true;
        return Ok(outcome);
    }
    if standard.is_empty() && sdr.is_empty() {
        return Ok(outcome);
    }
    let (changes, sdr_changes) = backend.apply_brightness_batch(standard, sdr, current);
    if changes.len() != standard.len() || sdr_changes.len() != sdr.len() {
        return Err("空闲亮度操作的设备结果不完整，原值记录已保留".into());
    }
    outcome.warnings.extend(
        changes
            .iter()
            .filter_map(|change| change.result.as_ref().err().cloned()),
    );
    outcome
        .warnings
        .extend(sdr_changes.iter().filter_map(|change| change.error.clone()));
    outcome.superseded = !current()
        || changes
            .iter()
            .any(|change| matches!(change.result, Ok(false)))
        || sdr_changes
            .iter()
            .any(|change| !change.confirmed && change.error.is_none());
    outcome.changes = changes;
    outcome.sdr_changes = sdr_changes;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{BrightnessAccess, Device, Inventory};
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
    };

    const EXTERNAL: &str =
        r"ddc:\\?\DISPLAY#SIM2000#5&test&0&UID4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const EXCLUDED: &str =
        r"ddc:\\?\DISPLAY#SIM2000#5&test&0&UID4200#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const INTERNAL: &str = r"wmi:DISPLAY\SIM1000\5&test&0&UID100_0";
    const INTERNAL_PATH: &str =
        r"\\?\DISPLAY#SIM1000#5&test&0&UID100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const SDR_EXTERNAL: &str =
        r"hdr:\\?\display#sim2000#5&test&0&uid4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const SDR_EXCLUDED: &str =
        r"hdr:\\?\display#sim2000#5&test&0&uid4200#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn test_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-idle-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ))
    }

    struct Displays<'a> {
        dir: &'a Path,
        devices: Vec<Device>,
        writes: Vec<(String, u32)>,
        rebound: Vec<Vec<(String, BrightnessAccess)>>,
        disconnected: Option<&'static str>,
        cancel_after_write: Option<&'a AtomicBool>,
        sdr: BTreeMap<String, Option<u32>>,
    }

    impl<'a> Displays<'a> {
        fn new(dir: &'a Path) -> Self {
            let devices = [
                (
                    EXTERNAL,
                    Kind::External,
                    BrightnessAccess::Vcp10,
                    0,
                    179,
                    255,
                ),
                (
                    EXCLUDED,
                    Kind::External,
                    BrightnessAccess::Dxva2,
                    10,
                    57,
                    100,
                ),
                (
                    INTERNAL,
                    Kind::Internal,
                    BrightnessAccess::Dxva2,
                    0,
                    72,
                    100,
                ),
            ]
            .into_iter()
            .map(|(id, kind, access, min, value, max)| Device {
                id: id.into(),
                name: id.into(),
                kind,
                access,
                min,
                value,
                max,
            })
            .collect();
            Self {
                dir,
                devices,
                writes: Vec::new(),
                rebound: Vec::new(),
                disconnected: None,
                cancel_after_write: None,
                sdr: BTreeMap::new(),
            }
        }
    }

    impl Backend for Displays<'_> {
        fn scan(&mut self) -> Result<Inventory, String> {
            Ok(Inventory {
                devices: self.devices.clone(),
                warnings: Vec::new(),
            })
        }
        fn prepare_restore(
            &mut self,
            entries: &[Device],
            allow_reuse: bool,
        ) -> Result<Vec<String>, String> {
            assert!(!allow_reuse);
            self.rebound.push(
                entries
                    .iter()
                    .map(|entry| (entry.id.clone(), entry.access))
                    .collect(),
            );
            Ok(Vec::new())
        }
        fn write(&mut self, id: &str, kind: Kind, value: u32) -> Result<(), String> {
            assert!(pending(self.dir), "write without a durable baseline");
            if self.disconnected == Some(id) {
                return Err("disconnected".into());
            }
            self.devices
                .iter_mut()
                .find(|d| d.id == id && d.kind == kind)
                .unwrap()
                .value = value;
            self.writes.push((id.into(), value));
            if let Some(current) = self.cancel_after_write {
                current.store(false, Ordering::Release);
            }
            Ok(())
        }
        fn read(&mut self, id: &str, kind: Kind) -> Result<u32, String> {
            self.devices
                .iter()
                .find(|d| d.id == id && d.kind == kind)
                .map(|d| d.value)
                .ok_or_else(|| "missing display".into())
        }
        fn sdr_level(&mut self, id: &str) -> Result<Option<u32>, String> {
            self.sdr
                .get(&id.to_ascii_lowercase())
                .copied()
                .ok_or_else(|| "missing SDR display".into())
        }
        fn read_sdr(&mut self, id: &str) -> Result<u32, String> {
            self.sdr_level(id)?.ok_or_else(|| "HDR is off".into())
        }
        fn write_sdr(
            &mut self,
            id: &str,
            value: u32,
            current: &(dyn Fn() -> bool + Sync),
        ) -> Result<(), String> {
            assert!(self.dir.join(SDR_RECOVERY_FILE_NAME).is_file());
            assert!(current());
            let id = id.to_ascii_lowercase();
            *self.sdr.get_mut(&id).unwrap() = Some(value);
            self.writes.push((id, value));
            if let Some(current) = self.cancel_after_write {
                current.store(false, Ordering::Release);
            }
            Ok(())
        }
        fn cursor(&mut self, _hidden: bool) -> Result<(), String> {
            panic!("idle brightness must not touch the cursor")
        }
        fn present(&mut self, _dark: bool, _hidden: bool) -> Result<(), String> {
            panic!("idle brightness must not touch presentation")
        }
        fn remote_active(&self) -> bool {
            false
        }
    }

    #[test]
    fn restores_exact_raw_values_and_only_retries_unconfirmed_devices() {
        let dir = test_dir();
        let mut backend = Displays::new(&dir);
        let cfg = Config {
            selected_displays: Some(vec![
                EXTERNAL.strip_prefix("ddc:").unwrap().into(),
                INTERNAL_PATH.into(),
            ]),
            ..Config::default()
        };
        let store = FileJournal(dir.join(RECOVERY_FILE_NAME));
        assert!(enter(&mut backend, &dir, &cfg, &|| true)
            .unwrap()
            .succeeded());
        assert_eq!(backend.writes, [(EXTERNAL.into(), 0), (INTERNAL.into(), 0)]);
        let baseline = fs::read(&store.0).unwrap();
        assert_eq!(store.load().unwrap().unwrap().version, 2);
        assert!(enter(&mut backend, &dir, &Config::default(), &|| true).is_err());
        assert_eq!(fs::read(&store.0).unwrap(), baseline);

        backend.disconnected = Some(INTERNAL);
        let result = restore(&mut backend, &dir, &|| true).unwrap();
        assert!(!result.succeeded());
        let remaining = store.load().unwrap().unwrap();
        assert_eq!(remaining.version, 1);
        assert_eq!(remaining.entries.len(), 1);
        assert_eq!(remaining.entries[0].id, INTERNAL);
        assert_eq!(remaining.entries[0].value, 72);
        assert_eq!(
            backend.rebound[0][0],
            (EXTERNAL.into(), BrightnessAccess::Vcp10)
        );
        assert_eq!(backend.writes[2], (EXTERNAL.into(), 179));

        backend.disconnected = None;
        assert!(restore(&mut backend, &dir, &|| true).unwrap().succeeded());
        assert!(!pending(&dir));
        assert_eq!(
            backend.rebound[1],
            [(INTERNAL.into(), BrightnessAccess::Dxva2)]
        );
        assert_eq!(backend.writes[3..], [(INTERNAL.into(), 72)]);
        assert_eq!(backend.read(EXCLUDED, Kind::External).unwrap(), 57);
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cancellation_after_commit_preserves_the_baseline_and_skips_writes() {
        let dir = test_dir();
        let mut backend = Displays::new(&dir);
        let result = enter(&mut backend, &dir, &Config::default(), &|| !pending(&dir)).unwrap();
        assert!(result.superseded);
        assert!(pending(&dir));
        assert!(backend.writes.is_empty());
        assert!(restore(&mut backend, &dir, &|| true).unwrap().succeeded());
        assert!(backend.writes.is_empty());
        assert!(!pending(&dir));
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn idle_exclusion_preserves_existing_journal_and_targets_one_device_instance() {
        let dir = test_dir();
        let mut backend = Displays::new(&dir);
        let mut cfg = Config::default();
        enter(&mut backend, &dir, &cfg, &|| true).unwrap();

        for id in [EXCLUDED.strip_prefix("ddc:").unwrap(), INTERNAL_PATH] {
            cfg.display_preferences.insert(
                id.into(),
                crate::config::DisplayPreference {
                    skip_auto_reapply: true,
                    ..Default::default()
                },
            );
        }

        // A new exclusion only affects entry. All previously dimmed devices
        // must still recover the raw values recorded before the change.
        assert!(restore(&mut backend, &dir, &|| true).unwrap().succeeded());
        assert_eq!(backend.read(EXCLUDED, Kind::External).unwrap(), 57);
        assert_eq!(backend.read(INTERNAL, Kind::Internal).unwrap(), 72);
        backend.writes.clear();

        assert!(enter(&mut backend, &dir, &cfg, &|| true)
            .unwrap()
            .succeeded());
        assert_eq!(backend.writes, [(EXTERNAL.into(), 0)]);
        let store = FileJournal(dir.join(RECOVERY_FILE_NAME));
        let journal = store.load().unwrap().unwrap();
        assert_eq!(journal.entries.len(), 1);
        assert_eq!(journal.entries[0].id, EXTERNAL);
        assert!(restore(&mut backend, &dir, &|| true).unwrap().succeeded());
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn restore_cancelled_after_write_is_rechecked_before_clearing() {
        let dir = test_dir();
        let current = AtomicBool::new(true);
        let mut backend = Displays::new(&dir);
        let cfg = Config {
            selected_displays: Some(vec![INTERNAL_PATH.into()]),
            ..Config::default()
        };
        enter(&mut backend, &dir, &cfg, &|| true).unwrap();
        backend.cancel_after_write = Some(&current);
        let result = restore(&mut backend, &dir, &|| current.load(Ordering::Acquire)).unwrap();
        assert!(result.superseded);
        assert!(matches!(result.changes[0].result, Ok(false)));
        assert_eq!(backend.writes[1..], [(INTERNAL.into(), 72)]);
        assert!(pending(&dir));

        assert!(restore(&mut backend, &dir, &|| true).unwrap().succeeded());
        assert_eq!(backend.writes.len(), 2);
        assert!(!pending(&dir));
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn hdr_off_preserves_the_sdr_original_while_regular_brightness_recovers() {
        let dir = test_dir();
        let mut backend = Displays::new(&dir);
        backend.sdr = BTreeMap::from([
            (SDR_EXTERNAL.into(), Some(1777)),
            (SDR_EXCLUDED.into(), Some(2444)),
        ]);
        let mut cfg = Config::default();
        for (id, skip) in [(EXTERNAL, false), (EXCLUDED, true)] {
            cfg.display_preferences.insert(
                id.strip_prefix("ddc:").unwrap().into(),
                crate::config::DisplayPreference {
                    skip_auto_reapply: skip,
                    sdr_as_main_slider: true,
                    ..Default::default()
                },
            );
        }
        let standard_store = FileJournal(dir.join(RECOVERY_FILE_NAME));
        let sdr_store = FileSdrRecovery(dir.join(SDR_RECOVERY_FILE_NAME));
        let result = enter(&mut backend, &dir, &cfg, &|| {
            if pending(&dir) {
                let standard = standard_store.load().unwrap().unwrap().entries;
                assert_eq!(standard.len(), 1);
                assert_eq!(standard[0].id, INTERNAL);
                assert_eq!(
                    sdr_store.load().unwrap(),
                    BTreeMap::from([(SDR_EXTERNAL.into(), 1777)])
                );
            }
            true
        })
        .unwrap();
        assert!(result.succeeded());
        assert_eq!(result.sdr_changes.len(), 1);
        assert_eq!(
            backend.writes,
            [
                (INTERNAL.into(), 0),
                (SDR_EXTERNAL.into(), sdr_white::MIN_RAW)
            ]
        );
        assert_eq!(backend.sdr[SDR_EXCLUDED], Some(2444));

        backend.sdr.insert(SDR_EXTERNAL.into(), None);
        let result = restore(&mut backend, &dir, &|| true).unwrap();
        assert!(!result.succeeded());
        assert!(!result.superseded);
        assert!(result
            .warnings
            .iter()
            .any(|warning| warning.contains("HDR")));
        assert_eq!(backend.writes[2], (INTERNAL.into(), 72));
        assert!(!standard_store.0.exists());
        assert!(pending(&dir));
        assert_eq!(sdr_store.load().unwrap()[SDR_EXTERNAL], 1777);

        backend
            .sdr
            .insert(SDR_EXTERNAL.into(), Some(sdr_white::MIN_RAW));
        assert!(restore(&mut backend, &dir, &|| true).unwrap().succeeded());
        assert_eq!(backend.writes[3..], [(SDR_EXTERNAL.into(), 1777)]);
        assert!(!pending(&dir));
        fs::remove_dir(dir).unwrap();
    }
}
