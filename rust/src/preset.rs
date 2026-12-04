use crate::brightness::{BrightnessAction, BrightnessCommand, BrightnessValue, BrightnessWrite};
use crate::config::{Config, Hotkey, SystemTheme};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const PRESET_SCHEMA_VERSION: u32 = 1;
pub const PRESET_FILE_NAME: &str = "brightness-presets.json";
pub const MAX_PRESET_HOTKEYS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrightnessPreset {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub values: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uniform_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_theme: Option<SystemTheme>,
}

/// Links a keyboard binding to a preset ID so edits and renames take effect immediately.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetHotkey {
    pub key: Hotkey,
    pub preset_id: String,
}

impl PresetHotkey {
    pub fn available_preset<'a>(
        &self,
        presets: &'a [BrightnessPreset],
    ) -> Option<&'a BrightnessPreset> {
        presets
            .iter()
            .find(|preset| preset.id.eq_ignore_ascii_case(&self.preset_id))
            .filter(|preset| preset.is_available())
    }

    pub fn command(&self, presets: &[BrightnessPreset]) -> Option<BrightnessCommand> {
        self.available_preset(presets)
            .and_then(BrightnessPreset::command)
    }
}

/// Validate configurable shortcuts without requiring every referenced preset to still exist.
pub fn validate_hotkey_bindings(
    bindings: &[PresetHotkey],
    occupied: &[Hotkey],
) -> Result<(), String> {
    if bindings.len() > MAX_PRESET_HOTKEYS {
        return Err(format!("亮度预设热键最多保存 {MAX_PRESET_HOTKEYS} 组"));
    }
    let key_identity = |key: Hotkey| (key.modifiers, key.key);
    let mut seen: BTreeSet<_> = occupied.iter().copied().map(key_identity).collect();
    for binding in bindings {
        binding.key.validate()?;
        if binding.key.is_mouse() {
            return Err("亮度预设热键使用键盘组合键或 F1–F24".into());
        }
        if !valid_preset_id(&binding.preset_id) {
            return Err("亮度预设热键需要有效的预设身份".into());
        }
        if !seen.insert(key_identity(binding.key)) {
            return Err(format!(
                "亮度预设热键 {} 与现有绑定冲突",
                binding.key.label()
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrightnessPresetFile {
    pub schema_version: u32,
    pub presets: Vec<BrightnessPreset>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedPresets {
    pub presets: Vec<BrightnessPreset>,
    pub source: String,
    pub recovered_from: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PresetTarget {
    pub device_id: String,
    pub requested: u32,
    pub clamped: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PresetResolution {
    pub preset_id: String,
    pub targets: Vec<PresetTarget>,
    pub skipped: Vec<String>,
}

pub fn default_presets() -> Vec<BrightnessPreset> {
    vec![
        BrightnessPreset {
            id: "night".into(),
            name: "夜间".into(),
            enabled: true,
            values: BTreeMap::new(),
            uniform_level: Some(20),
            system_theme: None,
        },
        BrightnessPreset {
            id: "half".into(),
            name: "50%".into(),
            enabled: true,
            values: BTreeMap::new(),
            uniform_level: Some(50),
            system_theme: None,
        },
        BrightnessPreset {
            id: "three_quarters".into(),
            name: "75%".into(),
            enabled: true,
            values: BTreeMap::new(),
            uniform_level: Some(75),
            system_theme: None,
        },
        BrightnessPreset {
            id: "day".into(),
            name: "白天".into(),
            enabled: true,
            values: BTreeMap::new(),
            uniform_level: Some(100),
            system_theme: None,
        },
    ]
}

fn is_legacy_sim_only_defaults(presets: &[BrightnessPreset]) -> bool {
    presets.len() == 2
        && presets[0].id == "day"
        && presets[0].name == "日常"
        && presets[0].enabled
        && presets[0].uniform_level.is_none()
        && presets[0].system_theme.is_none()
        && presets[0].values
            == BTreeMap::from([("sim-external".into(), 72), ("sim-internal".into(), 38)])
        && presets[1].id == "evening"
        && presets[1].name == "夜间"
        && presets[1].enabled
        && presets[1].uniform_level.is_none()
        && presets[1].system_theme.is_none()
        && presets[1].values
            == BTreeMap::from([("sim-external".into(), 35), ("sim-internal".into(), 20)])
}

fn valid_preset_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 128
}

pub fn validate_presets(presets: &[BrightnessPreset]) -> Result<(), String> {
    if presets.len() > 64 {
        return Err("亮度预设最多保存 64 个".into());
    }
    let mut ids = BTreeSet::new();
    for preset in presets {
        if !valid_preset_id(&preset.id)
            || preset.name.trim().is_empty()
            || preset.name.chars().count() > 64
        {
            return Err("亮度预设名称或身份无效".into());
        }
        if !ids.insert(preset.id.to_ascii_lowercase()) {
            return Err(format!("亮度预设 ID 重复：{}", preset.id));
        }
        if preset.values.len() > 256
            || preset.values.keys().any(|id| {
                id.trim().is_empty() || id.len() > 1024 || id.chars().any(char::is_control)
            })
        {
            return Err(format!("亮度预设 {} 包含无效显示器身份", preset.id));
        }
        let mut seen_displays = BTreeSet::new();
        if preset
            .values
            .keys()
            .any(|id| !seen_displays.insert(id.to_ascii_lowercase()))
        {
            return Err(format!("亮度预设 {} 包含重复显示器身份", preset.id));
        }
        if preset.values.values().any(|value| *value > 100)
            || preset.uniform_level.is_some_and(|value| value > 100)
        {
            return Err(format!("亮度预设 {} 包含超出 0–100 的值", preset.id));
        }
    }
    Ok(())
}

pub fn decode(text: &str) -> Result<Vec<BrightnessPreset>, String> {
    let file: BrightnessPresetFile = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("亮度预设读取失败：{e}"))?;
    if file.schema_version != PRESET_SCHEMA_VERSION {
        return Err(format!("亮度预设版本不受支持：{}", file.schema_version));
    }
    validate_presets(&file.presets)?;
    Ok(file.presets)
}

pub fn load(dir: &Path) -> Result<Vec<BrightnessPreset>, String> {
    match fs::read_to_string(path(dir)) {
        Ok(text) => decode(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("无法读取亮度预设：{error}")),
    }
}

pub fn save(dir: &Path, presets: &[BrightnessPreset]) -> Result<(), String> {
    validate_presets(presets)?;
    crate::storage::atomic_json(
        &path(dir),
        &BrightnessPresetFile {
            schema_version: PRESET_SCHEMA_VERSION,
            presets: presets.to_vec(),
        },
    )
}

impl BrightnessPreset {
    pub fn is_available(&self) -> bool {
        self.enabled
            && (!self.values.is_empty()
                || self.uniform_level.is_some()
                || self.system_theme.is_some())
    }

    pub fn command(&self) -> Option<BrightnessCommand> {
        if !self.enabled {
            return None;
        }
        if let Some(default_percent) = self.uniform_level {
            if self.values.is_empty() {
                return Some(BrightnessCommand {
                    device_ids: vec!["@all".into()],
                    property: "brightness".into(),
                    action: BrightnessAction::SetPercent(default_percent),
                });
            }
            let mut device_ids = vec!["@all".into()];
            device_ids.extend(self.values.keys().cloned());
            return Some(BrightnessCommand {
                device_ids,
                property: "brightness".into(),
                action: BrightnessAction::SetPercentWithOverrides {
                    default_percent,
                    overrides: self.values.clone(),
                },
            });
        }
        (!self.values.is_empty()).then(|| BrightnessCommand {
            device_ids: self.values.keys().cloned().collect(),
            property: "brightness".into(),
            action: BrightnessAction::SetPercentPerDevice(self.values.clone()),
        })
    }
}

fn path(dir: &Path) -> PathBuf {
    dir.join(PRESET_FILE_NAME)
}

fn invalid_path(path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    path.with_file_name(format!("brightness-presets.invalid-{stamp}.json"))
}

pub fn load_or_recover(dir: &Path) -> Result<LoadedPresets, String> {
    let file_path = path(dir);
    let defaults = default_presets();
    if !file_path.exists() {
        crate::storage::atomic_json(
            &file_path,
            &BrightnessPresetFile {
                schema_version: PRESET_SCHEMA_VERSION,
                presets: defaults.clone(),
            },
        )?;
        return Ok(LoadedPresets {
            presets: defaults,
            source: "defaults_created".into(),
            recovered_from: None,
        });
    }
    let text = fs::read_to_string(&file_path).map_err(|e| format!("亮度预设读取失败：{e}"))?;
    match decode(&text) {
        Ok(presets) if is_legacy_sim_only_defaults(&presets) => {
            crate::storage::atomic_json(
                &file_path,
                &BrightnessPresetFile {
                    schema_version: PRESET_SCHEMA_VERSION,
                    presets: defaults.clone(),
                },
            )?;
            Ok(LoadedPresets {
                presets: defaults,
                source: "defaults_upgraded".into(),
                recovered_from: None,
            })
        }
        Ok(presets) => Ok(LoadedPresets {
            presets,
            source: "file".into(),
            recovered_from: None,
        }),
        Err(error) => {
            let backup = invalid_path(&file_path);
            fs::copy(&file_path, &backup)
                .map_err(|copy_error| format!("{error}；原文件保留，但备份失败：{copy_error}"))?;
            crate::storage::atomic_json(
                &file_path,
                &BrightnessPresetFile {
                    schema_version: PRESET_SCHEMA_VERSION,
                    presets: defaults.clone(),
                },
            )
            .map_err(|write_error| {
                format!("{error}；已保留原文件，但默认预设写入失败：{write_error}")
            })?;
            Ok(LoadedPresets {
                presets: defaults,
                source: "defaults_recovered".into(),
                recovered_from: Some(backup),
            })
        }
    }
}

pub fn resolve(
    preset: &BrightnessPreset,
    values: &BTreeMap<String, BrightnessValue>,
    cfg: &Config,
) -> PresetResolution {
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    if let Some(default_percent) = preset.uniform_level {
        for (resolved_id, current) in values {
            let requested = preset
                .values
                .get(resolved_id)
                .copied()
                .or_else(|| {
                    preset
                        .values
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(resolved_id))
                        .map(|(_, value)| *value)
                })
                .unwrap_or(default_percent);
            targets.push(PresetTarget {
                device_id: resolved_id.to_owned(),
                requested,
                clamped: current.raw_at_percent(requested, cfg.calibration_for(resolved_id)),
            });
        }
        for id in preset.values.keys() {
            let matched =
                values.contains_key(id) || values.keys().any(|key| key.eq_ignore_ascii_case(id));
            if !matched {
                skipped.push(id.clone());
            }
        }
        return PresetResolution {
            preset_id: preset.id.clone(),
            targets,
            skipped,
        };
    }
    for (id, requested) in &preset.values {
        let Some((resolved_id, current)) = values.get(id).map(|v| (id.as_str(), v)).or_else(|| {
            values
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(id))
                .map(|(key, v)| (key.as_str(), v))
        }) else {
            skipped.push(id.clone());
            continue;
        };
        targets.push(PresetTarget {
            device_id: resolved_id.to_owned(),
            requested: *requested,
            clamped: current.raw_at_percent(*requested, cfg.calibration_for(resolved_id)),
        });
    }
    PresetResolution {
        preset_id: preset.id.clone(),
        targets,
        skipped,
    }
}

pub fn record_writes(resolution: &PresetResolution, writes: &[BrightnessWrite]) -> usize {
    resolution
        .targets
        .iter()
        .filter(|target| {
            writes.iter().any(|write| {
                write.device_id.eq_ignore_ascii_case(&target.device_id) && write.confirmed
            })
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brightness::BrightnessWrite;

    #[test]
    fn defaults_validate_and_clamp_to_device_ranges() {
        validate_presets(&default_presets()).unwrap();
        let preset = BrightnessPreset {
            id: "test".into(),
            name: "测试".into(),
            enabled: true,
            values: BTreeMap::from([("a".into(), 100), ("missing".into(), 50)]),
            uniform_level: None,
            system_theme: None,
        };
        let values = BTreeMap::from([(
            "a".into(),
            BrightnessValue {
                value: 40,
                min: 10,
                max: 80,
            },
        )]);
        let resolved = resolve(&preset, &values, &Config::default());
        assert_eq!(resolved.targets[0].clamped, 80);
        assert_eq!(resolved.skipped, vec!["missing"]);
    }

    #[test]
    fn duplicate_ids_and_invalid_values_are_rejected() {
        let mut a = default_presets()[0].clone();
        let mut b = default_presets()[1].clone();
        b.id = a.id.clone();
        assert!(validate_presets(&[a.clone(), b]).is_err());
        a.values.insert("bad".into(), 101);
        assert!(validate_presets(&[a]).is_err());
    }

    #[test]
    fn preset_hotkey_follows_the_latest_preset_by_id_and_skips_unavailable_presets() {
        let binding = PresetHotkey {
            key: Hotkey {
                modifiers: 0,
                key: 0x71,
            },
            preset_id: "DAY".into(),
        };
        let mut presets = decode(
            r#"{"schema_version":1,"presets":[{"id":"day","name":"日常","enabled":true,"values":{"sim-external":72,"sim-internal":38}}]}"#,
        )
        .unwrap();
        assert_eq!(presets[0].system_theme, None);
        let initial_values = presets[0].values.clone();
        assert_eq!(
            binding.command(&presets).unwrap().action,
            BrightnessAction::SetPercentPerDevice(initial_values)
        );
        presets[0].name = "重命名后的预设".into();
        presets[0].values.insert("sim-external".into(), 0);
        assert_eq!(
            binding.command(&presets).unwrap().action,
            BrightnessAction::SetPercentPerDevice(presets[0].values.clone())
        );
        presets[0].values.clear();
        assert!(binding.available_preset(&presets).is_none());
        presets[0].system_theme = Some(SystemTheme::Dark);
        let encoded = serde_json::to_string(&BrightnessPresetFile {
            schema_version: PRESET_SCHEMA_VERSION,
            presets: presets.clone(),
        })
        .unwrap();
        assert_eq!(decode(&encoded).unwrap(), presets);
        assert_eq!(
            binding.available_preset(&presets).unwrap().system_theme,
            Some(SystemTheme::Dark)
        );
        assert!(binding.command(&presets).is_none());
        presets[0].enabled = false;
        assert!(binding.available_preset(&presets).is_none());
        presets.remove(0);
        assert!(binding.available_preset(&presets).is_none());
    }

    #[test]
    fn preset_hotkey_validation_rejects_occupied_keys_and_keeps_deleted_ids_editable() {
        let binding = PresetHotkey {
            key: Hotkey {
                modifiers: 0,
                key: 0x71,
            },
            preset_id: "deleted-preset".into(),
        };
        let one = std::slice::from_ref(&binding);
        assert!(validate_hotkey_bindings(one, &[]).is_ok());
        assert!(validate_hotkey_bindings(one, &[binding.key]).is_err());
        assert!(validate_hotkey_bindings(&[binding.clone(), binding.clone()], &[]).is_err());
        assert!(validate_hotkey_bindings(
            &[PresetHotkey {
                key: Hotkey {
                    modifiers: 0,
                    key: 0x05
                },
                ..binding.clone()
            }],
            &[]
        )
        .is_err());
        assert!(validate_hotkey_bindings(
            &[PresetHotkey {
                preset_id: "  ".into(),
                ..binding
            }],
            &[]
        )
        .is_err());
    }

    #[test]
    fn preset_save_keeps_full_ids_and_failed_validation_preserves_file() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".local")
            .join(format!(
                "preset-transaction-{}-{}",
                std::process::id(),
                crate::storage::test_sequence()
            ));
        assert!(load(&dir).unwrap().is_empty());
        assert!(!dir.exists());
        let mut presets = default_presets();
        presets[0].values = BTreeMap::from([
            ("ddc:full-device-1".into(), 0),
            ("ddc:full-device-2".into(), 62),
        ]);
        save(&dir, &presets).unwrap();
        let stored = fs::read(path(&dir)).unwrap();
        assert_eq!(load(&dir).unwrap(), presets);
        presets[0].values.insert("ddc:full-device-1".into(), 101);
        assert!(save(&dir, &presets).is_err());
        assert_eq!(fs::read(path(&dir)).unwrap(), stored);
        save(&dir, &[]).unwrap();
        assert!(load(&dir).unwrap().is_empty());
        fs::remove_file(path(&dir)).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn confirmed_writes_are_counted_per_resolved_target() {
        let resolution = PresetResolution {
            preset_id: "day".into(),
            targets: vec![
                PresetTarget {
                    device_id: "a".into(),
                    requested: 30,
                    clamped: 30,
                },
                PresetTarget {
                    device_id: "b".into(),
                    requested: 40,
                    clamped: 40,
                },
            ],
            skipped: vec![],
        };
        let writes = vec![
            BrightnessWrite {
                device_id: "a".into(),
                property: "brightness".into(),
                requested: 30,
                before: Some(50),
                after: Some(30),
                confirmed_percent: Some(30),
                confirmed: true,
                verify_reads: 1,
                error: None,
            },
            BrightnessWrite {
                device_id: "b".into(),
                property: "brightness".into(),
                requested: 40,
                before: Some(50),
                after: None,
                confirmed_percent: None,
                confirmed: false,
                verify_reads: 1,
                error: Some("offline".into()),
            },
        ];
        assert_eq!(record_writes(&resolution, &writes), 1);
    }

    #[test]
    fn default_presets_include_four_built_ins_with_uniform_levels_and_upgrade_legacy_sim() {
        let defaults = default_presets();
        let names: Vec<_> = defaults.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["夜间", "50%", "75%", "白天"]);
        assert_eq!(defaults[0].uniform_level, Some(20));
        assert_eq!(defaults[1].uniform_level, Some(50));
        assert_eq!(defaults[2].uniform_level, Some(75));
        assert_eq!(defaults[3].uniform_level, Some(100));
        assert!(defaults.iter().all(BrightnessPreset::is_available));
        assert!(defaults.iter().all(|p| p.command().is_some()));

        let mut custom = defaults[1].clone();
        custom.values.insert("ddc:a".into(), 30);
        let values = BTreeMap::from([
            (
                "ddc:a".into(),
                BrightnessValue {
                    value: 80,
                    min: 0,
                    max: 100,
                },
            ),
            (
                "wmi:b".into(),
                BrightnessValue {
                    value: 80,
                    min: 0,
                    max: 100,
                },
            ),
        ]);
        let res = resolve(&custom, &values, &Config::default());
        assert_eq!(res.targets.len(), 2);
        assert_eq!(res.targets[0].requested, 30);
        assert_eq!(res.targets[1].requested, 50);

        // Legacy unedited sim-only defaults upgrade cleanly on load_or_recover.
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".local")
            .join(format!(
                "preset-upgrade-{}-{}",
                std::process::id(),
                crate::storage::test_sequence()
            ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            path(&dir),
            r#"{"schema_version":1,"presets":[{"id":"day","name":"日常","enabled":true,"values":{"sim-external":72,"sim-internal":38}},{"id":"evening","name":"夜间","enabled":true,"values":{"sim-external":35,"sim-internal":20}}]}"#,
        )
        .unwrap();
        let loaded = load_or_recover(&dir).unwrap();
        assert_eq!(loaded.source, "defaults_upgraded");
        assert_eq!(loaded.presets.len(), 4);
        assert_eq!(loaded.presets[0].name, "夜间");
        let _ = fs::remove_dir_all(&dir);
    }
}
