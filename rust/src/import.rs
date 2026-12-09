mod adjustment_times;
mod display_sources;
mod vcp_hotkeys;
pub use adjustment_times::ImportAdjustmentTime;

use crate::automation::{self, AutomationRulesFile, RULES_FILE_NAME, RULES_SCHEMA_VERSION};
use crate::preset::{
    BrightnessPreset, BrightnessPresetFile, PRESET_FILE_NAME, PRESET_SCHEMA_VERSION,
};
use crate::profile::{
    self, AppProfile, AppProfilesFile, PROFILE_FILE_NAME, PROFILE_SCHEMA_VERSION,
};
use crate::{
    brightness::{BrightnessAction, CalibrationCurve},
    config::{
        brightness_monitor_path, BrightnessHotkeySequence, BrightnessHotkeys, Config,
        DisplayPreference, Hotkey, VcpHotkey,
    },
    vcp::VcpProperty,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportDisplay {
    pub source_id: String,
    pub name: Option<String>,
    pub last_brightness: Option<u32>,
    pub mapped_device_id: Option<String>,
    pub status: String,
    pub custom_name: Option<String>,
    pub order: Option<u16>,
    pub hide_from_tray: bool,
    #[serde(skip)]
    hide_from_tray_specified: bool,
    pub calibration: Option<CalibrationCurve>,
    pub skip_auto_reapply: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdr_as_main_slider: Option<bool>,
}

impl ImportDisplay {
    pub fn tray_visibility(&self) -> Option<bool> {
        self.hide_from_tray_specified
            .then_some(!self.hide_from_tray)
    }

    fn has_preferences(&self) -> bool {
        self.custom_name.is_some()
            || self.order.is_some()
            || self.hide_from_tray_specified
            || self.calibration.is_some()
            || self.skip_auto_reapply
            || self.sdr_as_main_slider.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportProfile {
    pub source_id: String,
    pub name: String,
    pub enabled: bool,
    pub show_in_menu: bool,
    pub app_path: Option<String>,
    pub overlay_type: Option<String>,
    pub presets: Vec<BrightnessPreset>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportHotkey {
    pub source_id: String,
    pub accelerator: String,
    pub action: String,
    pub value: Option<i64>,
    pub cycle_percentages: Option<Vec<u32>>,
    pub sequence_actions: Option<Vec<BrightnessAction>>,
    pub target_property: Option<VcpProperty>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vcp_binding: Option<VcpHotkey>,
    pub source_actions: Value,
    pub selected_displays: Option<Vec<String>>,
    pub mapped: Option<Hotkey>,
    pub status: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ImportAutomation {
    pub idle_enabled: Option<bool>,
    pub idle_after_seconds: Option<u32>,
    pub idle_pause_fullscreen: Option<bool>,
    pub idle_pause_media: Option<bool>,
    pub automation_transition_ms: Option<u32>,
    pub automation_interpolation_enabled: Option<bool>,
    pub restore_brightness_at_startup: Option<bool>,
    pub restore_brightness_on_resume: Option<bool>,
    pub restore_brightness_on_reconnect: Option<bool>,
    pub unavailable: BTreeMap<String, Value>,
    pub notes: Vec<String>,
}

impl ImportAutomation {
    pub fn supported_count(&self) -> usize {
        [
            self.idle_enabled.is_some(),
            self.idle_after_seconds.is_some(),
            self.idle_pause_fullscreen.is_some(),
            self.idle_pause_media.is_some(),
            self.automation_transition_ms.is_some(),
            self.automation_interpolation_enabled.is_some(),
            self.restore_brightness_at_startup.is_some(),
            self.restore_brightness_on_resume.is_some(),
            self.restore_brightness_on_reconnect.is_some(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count()
    }

    fn apply(&self, config: &mut Config) -> usize {
        let mut count = 0;
        for (target, imported) in [
            (&mut config.idle.enabled, self.idle_enabled),
            (
                &mut config.automation_interpolation_enabled,
                self.automation_interpolation_enabled,
            ),
            (
                &mut config.idle.pause_fullscreen,
                self.idle_pause_fullscreen,
            ),
            (&mut config.idle.pause_media, self.idle_pause_media),
            (
                &mut config.restore_brightness_at_startup,
                self.restore_brightness_at_startup,
            ),
            (
                &mut config.restore_brightness_on_resume,
                self.restore_brightness_on_resume,
            ),
            (
                &mut config.restore_brightness_on_reconnect,
                self.restore_brightness_on_reconnect,
            ),
        ] {
            if let Some(value) = imported {
                *target = value;
                count += 1;
            }
        }
        for (target, imported) in [
            (&mut config.idle.after_seconds, self.idle_after_seconds),
            (
                &mut config.automation_transition_ms,
                self.automation_transition_ms,
            ),
        ] {
            if let Some(value) = imported {
                *target = value;
                count += 1;
            }
        }
        count
    }

    fn preserve(&mut self, settings: &Value, keys: &[&str]) {
        for &key in keys {
            if let Some(value) = settings.get(key) {
                self.unavailable.insert(key.into(), value.clone());
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImportPreview {
    pub source: String,
    pub settings_path: String,
    pub known_displays_path: Option<String>,
    pub displays: Vec<ImportDisplay>,
    pub profiles: Vec<ImportProfile>,
    pub hotkeys: Vec<ImportHotkey>,
    pub automation: ImportAutomation,
    pub adjustment_times: Vec<ImportAdjustmentTime>,
    pub skipped: Vec<String>,
    pub safe_to_apply: bool,
}

impl ImportPreview {
    /// Whether this preview contains a supported change to prepare for import.
    pub fn has_changes(&self) -> bool {
        self.displays
            .iter()
            .any(|display| display.mapped_device_id.is_some() && display.has_preferences())
            || !self.profiles.is_empty()
            || self.hotkeys.iter().any(|hotkey| hotkey.mapped.is_some())
            || self.automation.supported_count() != 0
            || self
                .adjustment_times
                .iter()
                .any(|time| time.mapped.is_some())
    }
}

/// Source files are read once. Binding changes resolve against this snapshot.
pub struct ImportSource {
    settings_path: PathBuf,
    known_displays_path: Option<PathBuf>,
    settings: Value,
    known: Option<Value>,
}

impl ImportSource {
    pub fn load(settings_path: &Path, known_displays_path: Option<&Path>) -> Result<Self, String> {
        let settings = read_object(settings_path, "Twinkle Tray 设置")?;
        let known = known_displays_path
            .map(|path| read_object(path, "Twinkle Tray known-displays"))
            .transpose()?;
        Ok(Self {
            settings_path: settings_path.to_owned(),
            known_displays_path: known_displays_path.map(Path::to_owned),
            settings,
            known,
        })
    }

    pub fn preview(&self, bindings: &[(String, String)]) -> Result<ImportPreview, String> {
        self.preview_with(
            bindings
                .iter()
                .map(|(source, target)| (source.as_str(), target.as_str())),
        )
    }
}

fn read_object(path: &Path, label: &str) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{label}读取失败：{e}"))?;
    let object: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{label} JSON 无效：{e}"))?;
    if !object.is_object() {
        return Err(format!("{label} 须为 JSON 对象"));
    }
    Ok(object)
}

fn normalized_id(id: &str) -> String {
    let provider_path = brightness_monitor_path(id);
    let id = provider_path
        .as_deref()
        .unwrap_or(id)
        .trim()
        .to_ascii_lowercase();
    let normalized = id
        .trim_start_matches("ddc:")
        .trim_start_matches("wmi:")
        .trim_start_matches(r"\\?\")
        .replace('\\', "#");
    // Twinkle Tray also uses PnP instance IDs without a monitor interface GUID.
    if normalized.starts_with("display#") {
        normalized
            .strip_suffix("#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}")
            .map(str::to_owned)
            .unwrap_or(normalized)
    } else {
        normalized
    }
}

fn known_aliases<'a>(key: &'a str, display: &'a Value) -> impl Iterator<Item = String> + 'a {
    [Some(key), display["id"].as_str(), display["key"].as_str()]
        .into_iter()
        .flatten()
        .map(normalized_id)
        .filter(|key| !key.is_empty())
}

fn source_model<'a>(display: Option<&'a Value>, id: &'a str) -> Option<&'a str> {
    display
        .and_then(|display| display["hwid"].get(1))
        .and_then(Value::as_str)
        .or_else(|| {
            id.split(['#', '\\'])
                .skip_while(|part| !part.eq_ignore_ascii_case("DISPLAY"))
                .nth(1)
        })
}

fn source_aliases(known: Option<&Value>) -> BTreeMap<String, Option<String>> {
    let mut aliases = BTreeMap::<String, Option<String>>::new();
    for (key, display) in known.into_iter().filter_map(Value::as_object).flatten() {
        let identity = normalized_id(display["id"].as_str().unwrap_or(key));
        for alias in known_aliases(key, display) {
            let owner = aliases
                .entry(alias)
                .or_insert_with(|| Some(identity.clone()));
            if owner.as_ref() != Some(&identity) {
                *owner = None;
            }
        }
    }

    aliases
}

fn binding_entries(current_ids: &[String]) -> impl Iterator<Item = (&str, &str)> {
    current_ids
        .iter()
        .map(|entry| entry.split_once('=').unwrap_or((entry, entry)))
}

fn current_map<'a>(
    bindings: impl IntoIterator<Item = (&'a str, &'a str)>,
    aliases: &BTreeMap<String, Option<String>>,
) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::<String, String>::new();
    let mut source_by_target = BTreeMap::new();
    for (source, target) in bindings {
        let target = target.trim();
        let source = normalized_id(source);
        if source.is_empty() || target.is_empty() {
            return Err("显示器映射需提供来源与目标".into());
        }
        let source = match aliases.get(&source) {
            Some(Some(identity)) => identity.clone(),
            Some(None) => return Err(format!("显示器别名对应多个来源：{source}")),
            None => source,
        };
        let previous = map.entry(source.clone()).or_insert_with(|| target.into());
        if !previous.eq_ignore_ascii_case(target) {
            return Err(format!("同一来源显示器不能指定多个目标：{source}"));
        }
        if let Some(previous) = source_by_target.insert(normalized_id(target), source.clone()) {
            if previous != source {
                return Err(format!(
                    "多个原版显示器指向同一目标：{previous}、{source} → {target}"
                ));
            }
        }
    }
    // A target can also appear as an existing source. Require an explicit
    // mapping for that source before assigning its screen to another device.
    for (source, target) in &map {
        if let Some(Some(other)) = aliases.get(&normalized_id(target)) {
            if other != source && !map.contains_key(other) {
                return Err(format!(
                    "多个原版显示器指向同一目标：{source}、{other} → {target}"
                ));
            }
        }
    }
    for (alias, identity) in aliases {
        if let Some(target) = identity.as_ref().and_then(|identity| map.get(identity)) {
            map.insert(alias.clone(), target.clone());
        }
    }
    Ok(map)
}

fn object_string(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn object_bool(object: &serde_json::Map<String, Value>, key: &str) -> bool {
    object.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn object_u32(object: &serde_json::Map<String, Value>, key: &str) -> Option<u32> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .map(|value| value as u32)
}

fn parse_accelerator(accelerator: &str) -> Option<Hotkey> {
    let mut modifiers = 0;
    let mut key = None;
    for token in accelerator.split('+').map(str::trim) {
        let token = token.to_ascii_lowercase();
        let modifier = match token.as_str() {
            "ctrl" | "control" | "cmdorctrl" | "commandorcontrol" => 2,
            "alt" | "option" => 1,
            "shift" => 4,
            "win" | "super" | "meta" => 8,
            _ => 0,
        };
        if modifier != 0 {
            if modifiers & modifier != 0 {
                return None;
            }
            modifiers |= modifier;
            continue;
        }
        if key.is_some() {
            return None;
        }
        key = Some(match token.as_str() {
            "space" => 0x20,
            "pageup" => 0x21,
            "pagedown" => 0x22,
            "end" => 0x23,
            "home" => 0x24,
            "left" => 0x25,
            "up" => 0x26,
            "right" => 0x27,
            "down" => 0x28,
            "insert" => 0x2d,
            "delete" => 0x2e,
            value if value.len() == 1 && value.as_bytes()[0].is_ascii_alphanumeric() => {
                u32::from(value.as_bytes()[0].to_ascii_uppercase())
            }
            value if value.starts_with('f') => {
                let number = value[1..]
                    .parse::<u32>()
                    .ok()
                    .filter(|value| (1..=24).contains(value))?;
                0x6f + number
            }
            _ => return None,
        });
    }
    let hotkey = Hotkey {
        modifiers,
        key: key?,
    };
    hotkey.validate().ok().map(|_| hotkey)
}

fn source_integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn source_setting<T>(
    settings: &Value,
    key: &str,
    parse: impl FnOnce(&Value) -> Option<T>,
    skipped: &mut Vec<String>,
) -> Option<T> {
    let value = settings.get(key)?;
    let parsed = parse(value);
    if parsed.is_none() {
        skipped.push(format!("自动化设置 {key} 的值无效：{value}"));
    }
    parsed
}

fn uses_legacy_idle(version: &Value) -> Option<bool> {
    let version = version.as_str()?.split('-').next()?.trim_start_matches('v');
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    parts.next()?.parse::<u32>().ok()?;
    parts.next().is_none().then_some((major, minor) < (1, 15))
}

fn imported_automation(settings: &Value, skipped: &mut Vec<String>) -> ImportAutomation {
    let mut imported = ImportAutomation::default();
    let no_apply = source_setting(settings, "disableAutoApply", Value::as_bool, skipped);
    let no_refresh = source_setting(settings, "disableAutoRefresh", Value::as_bool, skipped);
    imported.restore_brightness_at_startup =
        source_setting(settings, "brightnessAtStartup", Value::as_bool, skipped);
    imported.restore_brightness_on_resume = (no_apply.is_some() || no_refresh.is_some())
        .then_some(!no_apply.unwrap_or(false) && !no_refresh.unwrap_or(false));
    imported.restore_brightness_on_reconnect = no_apply.map(|disabled| !disabled);
    if [
        imported.restore_brightness_at_startup,
        imported.restore_brightness_on_resume,
        imported.restore_brightness_on_reconnect,
    ]
    .contains(&Some(true))
    {
        imported.notes.push(
            "恢复开关使用 Screen Toggle 保存并确认过的亮度。Twinkle Tray 的上次亮度仅供预览。"
                .into(),
        );
    }

    let idle_keys = [
        "detectIdleTimeEnabled",
        "detectIdleTimeMinutes",
        "detectIdleTimeSeconds",
    ];
    let explicit_idle = source_setting(settings, idle_keys[0], Value::as_bool, skipped);
    let seconds = |value: &Value| u32::try_from(source_integer(value)?).ok();
    let minutes = source_setting(settings, idle_keys[1], seconds, skipped);
    let remainder = source_setting(settings, idle_keys[2], seconds, skipped);
    let mut legacy = None;
    if settings.get("detectIdleTime").is_some() {
        let has_explicit_idle = idle_keys.iter().any(|key| settings.get(key).is_some());
        match settings
            .get("settingsVer")
            .map(uses_legacy_idle)
            .unwrap_or_else(|| (!has_explicit_idle).then_some(true))
        {
            Some(true) => {
                legacy = source_setting(settings, "detectIdleTime", seconds, skipped);
            }
            Some(false) => imported.preserve(settings, &["detectIdleTime"]),
            None => {
                imported.preserve(settings, &["detectIdleTime", "settingsVer"]);
                imported.preserve(settings, &idle_keys);
                skipped.push("旧版空闲计时字段的生效条件无法确认，请核对来源版本".into());
            }
        }
    }
    let legacy_positive = legacy.filter(|value| *value > 0);
    imported.idle_enabled = if no_apply == Some(true) {
        if legacy_positive.is_some() || explicit_idle == Some(true) {
            imported
                .notes
                .push("上游已关闭亮度自动应用，空闲压暗保持关闭".into());
        }
        Some(false)
    } else {
        legacy.map(|value| value > 0).or(explicit_idle)
    };
    let uses_idle_defaults = imported.idle_enabled == Some(true);
    if legacy_positive.is_some() || minutes.is_some() || remainder.is_some() || uses_idle_defaults {
        let total = legacy_positive.map_or_else(
            || u64::from(minutes.unwrap_or(5)) * 60 + u64::from(remainder.unwrap_or(0)),
            u64::from,
        );
        if (1..=86_400).contains(&total) {
            imported.idle_after_seconds = Some(total as u32);
        } else if total == 0 && imported.idle_enabled == Some(false) {
            imported.preserve(settings, &idle_keys[1..]);
            imported
                .notes
                .push("空闲压暗处于关闭状态，保留现有阈值".into());
        } else {
            imported.preserve(settings, &idle_keys[1..]);
            imported.preserve(settings, &["detectIdleTime"]);
            skipped.push(format!("空闲压暗阈值 {total} 秒超出 1–86400 秒范围"));
        }
    }
    imported.idle_pause_fullscreen = source_setting(
        settings,
        "detectIdleCheckFullscreen",
        Value::as_bool,
        skipped,
    )
    .or(uses_idle_defaults.then_some(false));
    imported.idle_pause_media =
        source_setting(settings, "detectIdleMedia", Value::as_bool, skipped)
            .or(uses_idle_defaults.then_some(false));

    if let Some((interval_multiplier, step)) = source_setting(
        settings,
        "adjustmentTimeSpeed",
        |value| match value.as_str()? {
            "instant" => Some((0, 1_u32)),
            "slowest" => Some((10, 1)),
            "slow" => Some((4, 1)),
            // v1.17.2 renders "faster" in SettingsWindow but only "fast"
            // changes the step size in electron.js.
            "normal" | "faster" => Some((1, 1)),
            "fast" => Some((1, 3)),
            "fastest" => Some((1, 6)),
            _ => None,
        },
        skipped,
    ) {
        if interval_multiplier == 0 {
            imported.automation_transition_ms = Some(0);
        } else {
            let interval = source_setting(
                settings,
                "updateInterval",
                |value| seconds(value).filter(|value| (1..=60_000).contains(value)),
                skipped,
            )
            .unwrap_or(500);
            let interval = if interval == 999 { 100 } else { interval };
            let duration = interval * interval_multiplier * 10_u32.div_ceil(step);
            imported.automation_transition_ms = Some(duration.clamp(501, 30_000));
            imported.notes.push(
                "按上游调光节奏估算 10 个百分比点所需的过渡时间，限制在 501–30000 ms。".into(),
            );
        }
    }

    imported.automation_interpolation_enabled =
        source_setting(settings, "adjustmentTimeAnimate", Value::as_bool, skipped);
    if settings["adjustmentTimes"]
        .as_array()
        .is_some_and(|times| !times.is_empty())
    {
        if settings["checkTimeAtStartup"].as_bool() == Some(false) {
            imported.preserve(settings, &["checkTimeAtStartup"]);
            imported.notes.push(
                "原版关闭了启动时检查时点。开启自动化后，Screen Toggle 会在启动时应用当前规则。"
                    .into(),
            );
        }
        imported
            .notes
            .push("导入的时点仅使用已确认映射的显示器，自动化总开关保持原设置。".into());
    }
    if settings
        .get("idleTransitionSpeed")
        .is_some_and(|value| source_integer(value) != Some(0))
    {
        imported.preserve(settings, &["idleTransitionSpeed"]);
        imported
            .notes
            .push("上游空闲压暗速度已保留，当前空闲压暗使用单次亮度写入".into());
    }
    for key in [
        "idleRestoreSeconds",
        "wakeRestoreSeconds",
        "hardwareRestoreSeconds",
    ] {
        if settings
            .get(key)
            .is_some_and(|value| source_integer(value) != Some(0))
        {
            imported.preserve(settings, &[key]);
            imported.notes.push(format!(
                "保留上游参数 {key}，由 Screen Toggle 的独立亮度恢复流程处理时机"
            ));
        }
    }
    if settings
        .get("restartOnWake")
        .is_some_and(|value| value != &Value::Bool(false))
    {
        imported.preserve(settings, &["restartOnWake"]);
        imported
            .notes
            .push("唤醒后重启应用保留在预览中，当前只导入亮度恢复开关".into());
    }
    imported
}

fn source_cycle(action: &Value) -> Option<Vec<u32>> {
    let levels: Vec<_> = action
        .get("values")?
        .as_array()?
        .iter()
        .map(|value| u32::try_from(source_integer(value)?).ok())
        .collect::<Option<_>>()?;
    BrightnessHotkeys::validate_cycle(&levels, true).ok()?;
    Some(levels)
}

fn source_brightness_action(action: &Value) -> Result<BrightnessAction, String> {
    if action.get("target").and_then(Value::as_str) != Some("brightness") {
        let target = action
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let reason = VcpProperty::from_twinkle_target(target)
            .map(|property| match property.code() {
                Some(code) => format!("{}需要设备能力确认（VCP 0x{code:02X}）", property.label()),
                None => format!("{}需要设备能力确认", property.label()),
            })
            .unwrap_or_else(|| format!("未知显示属性 {target} 需要设备能力确认"));
        return Err(reason);
    }
    let action_type = action
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match action_type {
        "set" => {
            let value = action
                .get("value")
                .and_then(source_integer)
                .filter(|value| (0..=100).contains(value))
                .ok_or("固定亮度值无效")?;
            Ok(BrightnessAction::SetPercent(value as u32))
        }
        "offset" => {
            let value = action
                .get("value")
                .and_then(source_integer)
                .filter(|value| (-100..=100).contains(value) && *value != 0)
                .ok_or("亮度偏移值无效")?;
            Ok(BrightnessAction::OffsetPercent(value as i32))
        }
        "cycle" => Ok(BrightnessAction::CyclePercent(
            source_cycle(action).ok_or("循环亮度档位无效")?,
        )),
        _ => Err("组合亮度动作不受当前快捷键支持".into()),
    }
}

fn source_scope(
    action: &Value,
    map: &BTreeMap<String, String>,
) -> Result<Option<Vec<String>>, String> {
    if action.get("allMonitors").and_then(Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let monitors = action
        .get("monitors")
        .and_then(Value::as_object)
        .ok_or("缺少明确的显示器范围")?;
    let mut paths = BTreeSet::new();
    for (source, enabled) in monitors {
        match enabled.as_bool() {
            Some(false) => continue,
            Some(true) => {}
            None => return Err("显示器范围无效".into()),
        }
        let path = map
            .get(&normalized_id(source))
            .and_then(|target| brightness_monitor_path(target))
            .ok_or("热键指定的显示器尚未映射")?;
        paths.insert(path.to_ascii_lowercase());
    }
    if paths.is_empty() {
        return Err("原版快捷键没有选择显示器".into());
    }
    Ok(Some(paths.into_iter().collect()))
}

fn imported_hotkeys(
    settings: &Value,
    known: Option<&Value>,
    map: &BTreeMap<String, String>,
) -> Result<Vec<ImportHotkey>, String> {
    enum Binding {
        Brightness {
            key: Hotkey,
            scope: Option<Vec<String>>,
            sequence: Option<Vec<BrightnessAction>>,
        },
        Vcp(VcpHotkey),
    }

    let Some(entries) = settings.get("hotkeys") else {
        return Ok(Vec::new());
    };
    let entries = entries.as_array().ok_or("Twinkle Tray 热键列表格式无效")?;
    let linked = settings.get("linkedLevelsActive").and_then(Value::as_bool) == Some(true);
    let any_hidden = settings
        .get("hideDisplays")
        .and_then(Value::as_object)
        .is_some_and(|entries| {
            entries
                .values()
                .any(|hidden| hidden.as_bool() == Some(true))
        });
    Ok(entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let accelerator = entry.get("accelerator").and_then(Value::as_str);
            let source_actions = entry.get("actions").cloned().unwrap_or(Value::Null);
            let actions = source_actions.as_array();
            let action = actions.and_then(|actions| actions.first());
            let action_type = action
                .and_then(|action| action.get("type"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let target = action
                .and_then(|action| action.get("target"))
                .and_then(Value::as_str);
            let target_property = target.and_then(VcpProperty::from_twinkle_target);
            let value = action
                .and_then(|action| action.get("value"))
                .and_then(source_integer);
            let cycle_percentages = action
                .filter(|_| target == Some("brightness") && action_type == "cycle")
                .and_then(source_cycle);
            let disabled = accelerator == Some("");
            let binding: Result<Binding, String> = (|| {
                let key = accelerator
                    .and_then(parse_accelerator)
                    .ok_or_else(|| "无法解析组合键".to_string())?;
                let actions = actions.ok_or_else(|| "缺少亮度动作".to_string())?;
                if actions.is_empty() || actions.len() > 8 {
                    return Err("组合亮度动作数量须为 1–8 个".into());
                }
                if target_property == Some(VcpProperty::SdrWhiteLevel) {
                    if actions.len() != 1 {
                        return Err("SDR 白级热键只能导入一个独立动作".into());
                    }
                    return vcp_hotkeys::sdr_binding(settings, known, &actions[0], map, key)
                        .map(Binding::Vcp);
                }
                if let Some(property @ (VcpProperty::Contrast | VcpProperty::Volume)) =
                    target_property
                {
                    if actions.len() != 1 {
                        return Err("高级属性热键只能导入一个独立的属性动作".into());
                    }
                    return vcp_hotkeys::binding(settings, known, &actions[0], map, key, property)
                        .map(Binding::Vcp);
                }
                let parsed = actions
                    .iter()
                    .map(source_brightness_action)
                    .collect::<Result<Vec<_>, _>>()?;
                if linked || any_hidden {
                    return Err("请先核对原版联动或隐藏屏幕对热键目标的影响".into());
                }
                let scope = source_scope(&actions[0], map)?;
                for action in actions.iter().skip(1) {
                    if source_scope(action, map)? != scope {
                        return Err("组合亮度动作必须使用同一显示器范围".into());
                    }
                }
                Ok(Binding::Brightness {
                    key,
                    scope,
                    sequence: (parsed.len() > 1).then_some(parsed),
                })
            })();
            let (mapped, selected_displays, sequence_actions, vcp_binding, reason) = match binding {
                Ok(Binding::Brightness {
                    key,
                    scope,
                    sequence,
                }) => (Some(key), scope, sequence, None, None),
                Ok(Binding::Vcp(binding)) => (
                    Some(binding.key),
                    Some(vec![binding.device_id.clone()]),
                    None,
                    Some(binding),
                    None,
                ),
                Err(error) => (None, None, None, None, (!disabled).then_some(error)),
            };
            ImportHotkey {
                source_id: entry
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("hotkey-{index}")),
                accelerator: accelerator.unwrap_or_default().into(),
                action: action_type,
                value,
                cycle_percentages,
                sequence_actions,
                target_property,
                vcp_binding,
                source_actions,
                selected_displays,
                mapped,
                status: if disabled {
                    "disabled"
                } else if mapped.is_some() {
                    "mapped"
                } else {
                    "needs_confirmation"
                }
                .into(),
                reason,
            }
        })
        .collect())
}

pub fn preview(
    settings_path: &Path,
    known_displays_path: Option<&Path>,
    current_ids: &[String],
) -> Result<ImportPreview, String> {
    ImportSource::load(settings_path, known_displays_path)?
        .preview_with(binding_entries(current_ids))
}

impl ImportSource {
    fn preview_with<'a>(
        &self,
        bindings: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<ImportPreview, String> {
        let settings = &self.settings;
        let known = self.known.as_ref();
        let aliases = source_aliases(known);
        let map = current_map(bindings, &aliases)?;
        let mut skipped = Vec::new();
        let mut automation = imported_automation(settings, &mut skipped);
        let displays = display_sources::preview(
            settings,
            known,
            &aliases,
            &map,
            &mut skipped,
            &mut automation,
        );

        let mut profiles = Vec::new();
        let profile_values = settings
            .as_object()
            .and_then(|object| object.get("profiles"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut profile_ids = BTreeSet::new();
        for (index, profile) in profile_values.into_iter().enumerate() {
            let Some(object) = profile.as_object() else {
                skipped.push(format!("配置中的 profile #{index} 不是对象"));
                continue;
            };
            let source_id = object_string(object, "uuid")
                .or_else(|| object_string(object, "id"))
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("profile-{index}"));
            if source_id.len() > 120 {
                skipped.push(format!("profile 身份过长：{source_id}"));
                continue;
            }
            if !profile_ids.insert(source_id.to_ascii_lowercase()) {
                skipped.push(format!("profile 身份重复：{source_id}"));
                continue;
            }
            let name = object_string(object, "name")
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| format!("导入预设 {}", index + 1));
            if name.chars().count() > 64 {
                skipped.push(format!("profile 名称超过 64 个字符：{name}"));
                continue;
            }
            let enabled = object_bool(object, "setBrightness");
            let show_in_menu = object_bool(object, "showInMenu");
            let app_path = object_string(object, "path")
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            let overlay_type = object_string(object, "overlayType");
            let mut values = BTreeMap::new();
            if let Some(monitors) = object.get("monitors").and_then(Value::as_object) {
                for (source_id, value) in monitors {
                    let Some(value) = source_integer(value)
                        .filter(|value| (0..=100).contains(value))
                        .map(|value| value as u32)
                    else {
                        skipped.push(format!("profile {name} 的亮度值无效：{source_id}"));
                        continue;
                    };
                    if let Some(mapped) = map.get(&normalized_id(source_id)) {
                        if values
                            .insert(mapped.clone(), value)
                            .is_some_and(|previous| previous != value)
                        {
                            skipped.push(format!("profile {name} 的显示器亮度值冲突：{source_id}"));
                        }
                    } else {
                        skipped.push(format!("profile {name} 的显示器未映射：{source_id}"));
                    }
                }
            }
            let preset = BrightnessPreset {
                id: format!("twinkle-{source_id}"),
                name: name.clone(),
                enabled,
                values,
                uniform_level: None,
                system_theme: None,
            };
            profiles.push(ImportProfile {
                source_id,
                name,
                enabled,
                show_in_menu,
                app_path,
                overlay_type,
                presets: vec![preset],
            });
        }

        let hotkeys = imported_hotkeys(settings, known, &map)?;
        for hotkey in &hotkeys {
            if let Some(reason) = &hotkey.reason {
                skipped.push(format!("快捷键 {}：{reason}", hotkey.accelerator));
            }
        }
        let adjustment_times = match adjustment_times::preview(settings, known, &map) {
            Ok(times) => times,
            Err(error) => {
                automation.preserve(settings, &["adjustmentTimes"]);
                skipped.push(error);
                Vec::new()
            }
        };
        for entry in &adjustment_times {
            if let Some(reason) = &entry.reason {
                skipped.push(format!(
                    "定时调光第 {} 项：{reason}",
                    entry.source_index + 1
                ));
            }
        }
        Ok(ImportPreview {
            source: "twinkle_tray_v1.17.2".into(),
            settings_path: self.settings_path.display().to_string(),
            known_displays_path: self
                .known_displays_path
                .as_ref()
                .map(|path| path.display().to_string()),
            displays,
            profiles,
            hotkeys,
            automation,
            adjustment_times,
            safe_to_apply: skipped.is_empty(),
            skipped,
        })
    }
}

fn prepare_config(
    original: Option<&[u8]>,
    preview: &ImportPreview,
    if_missing: &Config,
) -> Result<(Config, usize, usize, usize), String> {
    let mut config = match original {
        Some(bytes) => Config::decode(
            std::str::from_utf8(bytes).map_err(|error| format!("现有设置不是 UTF-8：{error}"))?,
        )?,
        None => if_missing.clone(),
    };
    let mut count = 0;
    for display in &preview.displays {
        let Some(id) = &display.mapped_device_id else {
            continue;
        };
        if !display.has_preferences() {
            continue;
        }
        let config_id = brightness_monitor_path(id)
            .ok_or_else(|| format!("导入的显示器配置缺少完整身份：{id}"))?;
        if display.custom_name.is_some()
            || display.order.is_some()
            || display.hide_from_tray_specified
            || display.skip_auto_reapply
            || display.sdr_as_main_slider.is_some()
        {
            let mut preference = config
                .display_preference_for(id)
                .cloned()
                .unwrap_or_default();
            if let Some(name) = &display.custom_name {
                preference.name.clone_from(name);
            }
            if let Some(order) = display.order {
                preference.order = Some(order);
            }
            if display.hide_from_tray_specified {
                preference.hide_from_tray = display.hide_from_tray;
            }
            if let Some(enabled) = display.sdr_as_main_slider {
                preference.sdr_as_main_slider = enabled;
                if !enabled
                    && preference.hdr_brightness_mode
                        == crate::config::HdrBrightnessMode::SdrWhiteLevel
                {
                    preference.hdr_brightness_mode = crate::config::HdrBrightnessMode::Auto;
                }
            }
            preference.skip_auto_reapply |= display.skip_auto_reapply;
            config
                .display_preferences
                .retain(|key, _| !key.eq_ignore_ascii_case(&config_id));
            if preference != DisplayPreference::default() {
                config
                    .display_preferences
                    .insert(config_id.clone(), preference);
            }
        }
        if let Some(curve) = display.calibration.clone() {
            config
                .brightness_calibration
                .retain(|key, _| !key.eq_ignore_ascii_case(&config_id));
            config.brightness_calibration.insert(config_id, curve);
        }
        count += 1;
    }
    let mut hotkey_count = 0;
    let mut has_scope = config.brightness_hotkeys.selected_displays.is_some()
        || config.brightness_hotkeys.keys.iter().any(Option::is_some);
    for hotkey in preview
        .hotkeys
        .iter()
        .filter(|hotkey| hotkey.status == "mapped")
    {
        let Some(mapped) = hotkey.mapped else {
            continue;
        };
        if let Some(binding) = &hotkey.vcp_binding {
            if let Some(existing) = config
                .vcp_hotkeys
                .iter()
                .find(|existing| existing.key == binding.key)
            {
                if existing.property != binding.property
                    || existing.adjustment != binding.adjustment
                    || !existing.device_id.eq_ignore_ascii_case(&binding.device_id)
                {
                    return Err(format!("高级属性热键 {} 已有其他绑定", hotkey.accelerator));
                }
            } else {
                config.vcp_hotkeys.push(binding.clone());
            }
            hotkey_count += 1;
            continue;
        }
        let prefs = &mut config.brightness_hotkeys;
        let scope = |paths: Option<&[String]>| {
            paths.map(|paths| {
                paths
                    .iter()
                    .map(|id| id.to_ascii_lowercase())
                    .collect::<BTreeSet<_>>()
            })
        };
        if let Some(actions) = &hotkey.sequence_actions {
            let sequence = BrightnessHotkeySequence {
                key: mapped,
                actions: actions.clone(),
                selected_displays: hotkey.selected_displays.clone(),
            };
            let sequence_same = |existing: &BrightnessHotkeySequence| {
                existing.key == sequence.key
                    && existing.actions == sequence.actions
                    && scope(existing.selected_displays.as_deref())
                        == scope(sequence.selected_displays.as_deref())
            };
            if prefs
                .sequences
                .iter()
                .any(|existing| existing.key == sequence.key && !sequence_same(existing))
            {
                return Err(format!(
                    "组合快捷键 {} 对应的动作已有其他绑定",
                    hotkey.accelerator
                ));
            }
            if !prefs.sequences.iter().any(sequence_same) {
                prefs.sequences.push(sequence);
            }
            hotkey_count += 1;
            continue;
        }
        let (slot, value) = match (hotkey.action.as_str(), hotkey.value) {
            ("set", Some(value @ 0..=100)) => (0, Some(value as u32)),
            ("offset", Some(value @ 1..=100)) => (1, Some(value as u32)),
            ("offset", Some(value @ -100..=-1)) => (2, Some((-value) as u32)),
            ("cycle", _) if hotkey.cycle_percentages.is_some() => (3, None),
            _ => return Err(format!("快捷键 {} 无法导入", hotkey.accelerator)),
        };
        if prefs.keys[slot].is_some_and(|key| key != mapped) {
            return Err(format!(
                "快捷键 {} 对应的动作已有其他绑定",
                hotkey.accelerator
            ));
        }
        if has_scope
            && scope(prefs.selected_displays.as_deref())
                != scope(hotkey.selected_displays.as_deref())
        {
            return Err("当前调光热键共用显示器范围，导入的范围与其他绑定不同".into());
        }
        if !has_scope {
            prefs
                .selected_displays
                .clone_from(&hotkey.selected_displays);
            has_scope = true;
        }
        match (slot, value) {
            (0, Some(value)) => {
                if prefs.keys[slot].is_some() && prefs.set_percent != value {
                    return Err("现有固定亮度热键使用不同的百分比".into());
                }
                prefs.set_percent = value;
            }
            (_, Some(step)) => {
                if (prefs.keys[1].is_some() || prefs.keys[2].is_some())
                    && prefs.step_percent != step
                {
                    return Err("提高和降低亮度共用步长，导入的步长与其他绑定不同".into());
                }
                prefs.step_percent = step;
            }
            (_, None) => {
                let levels = hotkey
                    .cycle_percentages
                    .as_ref()
                    .ok_or("导入的循环热键缺少档位")?;
                if prefs.keys[slot].is_some()
                    && (!prefs.cycle_by_trigger || prefs.cycle_percentages != *levels)
                {
                    return Err("现有循环热键使用不同的档位或切换方式".into());
                }
                prefs.cycle_percentages.clone_from(levels);
                prefs.cycle_by_trigger = true;
            }
        }
        prefs.keys[slot] = Some(mapped);
        hotkey_count += 1;
    }
    let automation_settings_count = preview.automation.apply(&mut config);
    config.validate()?;
    Ok((config, count, hotkey_count, automation_settings_count))
}

pub fn write_preview(path: &Path, preview: &ImportPreview) -> Result<(), String> {
    crate::storage::atomic_json(path, preview)
}

fn merge_imports<T: PartialEq>(
    mut existing: Vec<T>,
    imported: impl IntoIterator<Item = T>,
    id: impl Fn(&T) -> &str,
) -> Result<Vec<T>, String> {
    for item in imported {
        if let Some(previous) = existing
            .iter()
            .find(|entry| id(entry).eq_ignore_ascii_case(id(&item)))
        {
            if previous != &item {
                return Err(format!("现有项目与导入身份冲突：{}", id(&item)));
            }
        } else {
            existing.push(item);
        }
    }
    Ok(existing)
}

fn imported_profile(imported: &ImportProfile) -> AppProfile {
    let values = imported
        .presets
        .first()
        .map(|preset| preset.values.clone())
        .unwrap_or_default();
    AppProfile {
        id: format!("twinkle-{}", imported.source_id),
        name: imported.name.clone(),
        enabled: imported.enabled,
        set_brightness: imported.enabled,
        show_in_menu: imported.show_in_menu,
        app_paths: imported.app_path.iter().cloned().collect(),
        values,
        overlay_type: imported
            .overlay_type
            .clone()
            .unwrap_or_else(|| "normal".into()),
    }
}

#[derive(Debug, Serialize)]
pub struct ImportCounts {
    pub display_settings_count: usize,
    pub hotkey_count: usize,
    pub automation_settings_count: usize,
    pub preset_count: usize,
    pub profile_count: usize,
    pub automation_rule_count: usize,
}

struct PlannedWrite {
    path: PathBuf,
    backup: PathBuf,
    original: Option<Vec<u8>>,
    replacement: Vec<u8>,
}

impl PlannedWrite {
    fn new(
        dir: &Path,
        name: &str,
        backup: &str,
        original: Option<Vec<u8>>,
        replacement: Vec<u8>,
    ) -> Self {
        Self {
            path: dir.join(name),
            backup: dir.join(backup),
            original,
            replacement,
        }
    }
}

/// A prepared import holds the target files as they were at preflight.
pub struct ImportPlan {
    writes: Vec<PlannedWrite>,
    counts: ImportCounts,
}

fn read_original(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("读取导入目标 {} 失败：{error}", path.display())),
    }
}

pub fn prepare(dir: &Path, preview: &ImportPreview) -> Result<ImportPlan, String> {
    prepare_with_defaults(dir, preview, &Config::default())
}

/// Use the running instance's loaded preferences when settings.json is absent.
pub fn prepare_with_defaults(
    dir: &Path,
    preview: &ImportPreview,
    if_missing: &Config,
) -> Result<ImportPlan, String> {
    if !preview.safe_to_apply {
        return Err("导入预览仍有未映射或无效项，请先检查预览明细".into());
    }
    let original = read_original(&dir.join("settings.json"))?;
    let (config, display_settings_count, hotkey_count, automation_settings_count) =
        prepare_config(original.as_deref(), preview, if_missing)?;
    let mut writes = Vec::new();
    let encode =
        |value: Value| serde_json::to_vec_pretty(&value).map_err(|error| error.to_string());
    if display_settings_count != 0 || hotkey_count != 0 || automation_settings_count != 0 {
        writes.push(PlannedWrite::new(
            dir,
            "settings.json",
            "settings.before-twinkle-import.json",
            original,
            encode(serde_json::json!(config))?,
        ));
    }
    let preset_count = preview
        .profiles
        .iter()
        .map(|entry| entry.presets.len())
        .sum();
    let profile_count = preview.profiles.len();
    if preset_count != 0 {
        let original = read_original(&dir.join(PRESET_FILE_NAME))?;
        let existing = match original.as_deref() {
            Some(bytes) => {
                let text = std::str::from_utf8(bytes)
                    .map_err(|error| format!("亮度预设读取失败：{error}"))?;
                crate::preset::decode(text)?
            }
            None => Vec::new(),
        };
        let presets = merge_imports(
            existing,
            preview
                .profiles
                .iter()
                .flat_map(|entry| entry.presets.iter().cloned()),
            |entry| &entry.id,
        )?;
        crate::preset::validate_presets(&presets)?;
        let file = BrightnessPresetFile {
            schema_version: PRESET_SCHEMA_VERSION,
            presets,
        };
        writes.push(PlannedWrite::new(
            dir,
            PRESET_FILE_NAME,
            "brightness-presets.before-twinkle-import.json",
            original,
            encode(serde_json::json!(file))?,
        ));
    }
    if profile_count != 0 {
        let original = read_original(&dir.join(PROFILE_FILE_NAME))?;
        let existing = match original.as_deref() {
            Some(bytes) => {
                let text = std::str::from_utf8(bytes)
                    .map_err(|error| format!("应用 profile 读取失败：{error}"))?;
                profile::decode(text)?
            }
            None => Vec::new(),
        };
        let imported: Vec<_> = preview.profiles.iter().map(imported_profile).collect();
        for entry in imported.iter().filter(|entry| entry.enabled) {
            for path in &entry.app_paths {
                if let Some(previous) = profile::select(&existing, path) {
                    if !previous.id.eq_ignore_ascii_case(&entry.id) {
                        return Err(format!("应用 {path} 已匹配现有规则「{}」", previous.name));
                    }
                }
            }
        }
        let profiles = merge_imports(existing, imported, |entry| &entry.id)?;
        profile::validate_profiles(&profiles)?;
        let file = AppProfilesFile {
            schema_version: PROFILE_SCHEMA_VERSION,
            profiles,
        };
        writes.push(PlannedWrite::new(
            dir,
            PROFILE_FILE_NAME,
            "app-profiles.before-twinkle-import.json",
            original,
            encode(serde_json::json!(file))?,
        ));
    }
    let automation_rule_count = preview.adjustment_times.len();
    if automation_rule_count != 0 {
        let original = read_original(&dir.join(RULES_FILE_NAME))?;
        let imported = preview
            .adjustment_times
            .iter()
            .map(|entry| {
                entry
                    .mapped
                    .clone()
                    .ok_or_else(|| format!("定时调光第 {} 项仍需确认", entry.source_index + 1))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let existing = match original.as_deref() {
            Some(bytes) => {
                let text = std::str::from_utf8(bytes)
                    .map_err(|error| format!("自动化规则读取失败：{error}"))?;
                automation::decode_rules(text)?
            }
            None => Vec::new(),
        };
        let rules = merge_imports(existing, imported, |rule| &rule.id)?;
        automation::validate_rules(&rules)?;
        let file = AutomationRulesFile {
            schema_version: RULES_SCHEMA_VERSION,
            rules,
        };
        writes.push(PlannedWrite::new(
            dir,
            RULES_FILE_NAME,
            "automation-rules.before-twinkle-import.json",
            original,
            encode(serde_json::json!(file))?,
        ));
    }
    writes.retain(|write| write.original.as_ref() != Some(&write.replacement));
    Ok(ImportPlan {
        writes,
        counts: ImportCounts {
            display_settings_count,
            hotkey_count,
            automation_settings_count,
            preset_count,
            profile_count,
            automation_rule_count,
        },
    })
}

fn write_backup_if_absent(path: &Path, bytes: &[u8]) -> Result<bool, String> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建备份目录 {}：{error}", parent.display()))?;
    }
    match fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
    {
        Ok(mut file) => {
            if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(path);
                return Err(format!("无法写入导入备份 {}：{error}", path.display()));
            }
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(format!("无法创建导入备份 {}：{error}", path.display())),
    }
}

impl ImportPlan {
    pub fn counts(&self) -> &ImportCounts {
        &self.counts
    }

    pub fn commit(self) -> Result<ImportCounts, String> {
        for write in &self.writes {
            if read_original(&write.path)? != write.original {
                return Err(format!(
                    "导入预检后配置已变化，请重新预览：{}",
                    write.path.display()
                ));
            }
        }
        let mut created_backups = Vec::new();
        for write in &self.writes {
            if let Some(bytes) = write.original.as_ref() {
                match write_backup_if_absent(&write.backup, bytes) {
                    Ok(true) => created_backups.push(&write.backup),
                    Ok(false) => {}
                    Err(error) => {
                        for backup in created_backups {
                            let _ = fs::remove_file(backup);
                        }
                        return Err(error);
                    }
                }
            }
        }
        for (index, write) in self.writes.iter().enumerate() {
            if let Err(error) = crate::storage::atomic_write(&write.path, &write.replacement) {
                let mut failures = Vec::new();
                for previous in self.writes[..index].iter().rev() {
                    let restored = match &previous.original {
                        Some(bytes) => crate::storage::atomic_write(&previous.path, bytes),
                        None => fs::remove_file(&previous.path).map_err(|error| error.to_string()),
                    };
                    if let Err(error) = restored {
                        failures.push(format!("{}：{error}", previous.path.display()));
                    }
                }
                if failures.is_empty() {
                    for backup in created_backups {
                        let _ = fs::remove_file(backup);
                    }
                    return Err(error);
                }
                return Err(format!(
                    "{error}；部分文件回滚失败：{}",
                    failures.join("；")
                ));
            }
        }
        Ok(self.counts)
    }
}

pub fn apply(dir: &Path, preview: &ImportPreview) -> Result<ImportCounts, String> {
    prepare(dir, preview)?.commit()
}

pub fn apply_with_defaults(
    dir: &Path,
    preview: &ImportPreview,
    if_missing: &Config,
) -> Result<ImportCounts, String> {
    prepare_with_defaults(dir, preview, if_missing)?.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_entries(
        entries: &[String],
        known: Option<&Value>,
    ) -> Result<BTreeMap<String, String>, String> {
        current_map(binding_entries(entries), &source_aliases(known))
    }

    #[test]
    fn display_mapping_rejects_distinct_sources_sharing_a_target_or_channel_alias() {
        let path_a = r"\\?\DISPLAY#SIM7777#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let path_b = r"\\?\DISPLAY#SIM7777#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let known = serde_json::json!({
            "left": {"id": path_a, "name": "Same model"},
            "right": {"id": path_b, "name": "Same model"}
        });
        for entries in [
            vec![format!("{path_a}=ddc:{path_b}")],
            vec![
                format!("{path_a}=ddc:{path_b}"),
                format!("{path_b}=DDC:{}", path_b.to_ascii_lowercase()),
            ],
            vec![
                format!("{path_a}=ddc:{path_b}"),
                format!(r"{path_b}=wmi:DISPLAY\SIM7777\B_0"),
            ],
        ] {
            let message = map_entries(&entries, Some(&known)).unwrap_err();
            assert!(message.contains("多个原版显示器指向同一目标"), "{message}");
        }
        let remapped = map_entries(
            &[format!("left=ddc:{path_b}"), format!("right=ddc:{path_a}")],
            Some(&known),
        )
        .unwrap();
        assert_eq!(remapped[&normalized_id(path_a)], format!("ddc:{path_b}"));
        assert_eq!(remapped[&normalized_id(path_b)], format!("ddc:{path_a}"));
    }

    #[test]
    fn display_mapping_keeps_confirmed_source_aliases_only() {
        let target = r"ddc:\\?\DISPLAY#SIM7777#C#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let known = serde_json::json!({"record": {"id": "original", "key": "source-key"}});
        let map = map_entries(
            &[
                format!("DDC:ORIGINAL={target}"),
                format!("source-key={}", target.to_ascii_lowercase()),
            ],
            Some(&known),
        )
        .unwrap();
        assert_eq!(
            map.keys().cloned().collect::<Vec<_>>(),
            ["original", "record", "source-key"]
        );
        assert!(map.values().all(|value| value == target));
        let shared = serde_json::json!({
            "left": {"id": "one", "key": "shared"},
            "right": {"id": "two", "key": "shared"}
        });
        let result = map_entries(&[format!("shared={target}")], Some(&shared));
        assert!(result.unwrap_err().contains("显示器别名对应多个来源"));
    }

    #[test]
    fn profile_ids_map_to_full_screen_toggle_ids_without_writing_config() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "screen-toggle-import-{}-{stamp}",
            std::process::id()
        ));
        let settings = dir.join("settings.json");
        let known = dir.join("known.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            &settings,
            r#"{"profiles":[{"uuid":"p1","name":"夜间","setBrightness":true,"showInMenu":true,"monitors":{"\\\\?\\DISPLAY#ABC#1":25}}]}"#,
        )
        .unwrap();
        fs::write(
            &known,
            r#"{"x":{"id":"\\\\?\\DISPLAY#ABC#1","name":"Type-C","brightness":50}}"#,
        )
        .unwrap();
        let preview = preview(
            &settings,
            Some(&known),
            &["ddc:\\\\?\\display#abc#1".into()],
        )
        .unwrap();
        assert!(preview.safe_to_apply);
        assert_eq!(preview.profiles[0].presets[0].values.len(), 1);
        assert_eq!(
            preview.profiles[0].presets[0].values.values().next(),
            Some(&25)
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_import_preserves_application_paths_and_targets() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "screen-toggle-import-apply-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let preview = ImportPreview {
            source: "test".into(),
            settings_path: "settings.json".into(),
            known_displays_path: None,
            displays: Vec::new(),
            profiles: vec![ImportProfile {
                source_id: "p1".into(),
                name: "夜间".into(),
                enabled: true,
                show_in_menu: true,
                app_path: Some(r"C:\Games\game.exe".into()),
                overlay_type: Some("normal".into()),
                presets: vec![BrightnessPreset {
                    id: "p1".into(),
                    name: "夜间".into(),
                    enabled: true,
                    values: BTreeMap::from([("ddc:screen".into(), 25)]),
                    uniform_level: None,
                    system_theme: None,
                }],
            }],
            hotkeys: Vec::new(),
            automation: ImportAutomation::default(),
            adjustment_times: Vec::new(),
            skipped: Vec::new(),
            safe_to_apply: true,
        };
        assert_eq!(apply(&dir, &preview).unwrap().profile_count, 1);
        let profiles = profile::load(&dir).unwrap();
        assert_eq!(profiles[0].app_paths, vec![r"C:\Games\game.exe"]);
        assert_eq!(profiles[0].values.get("ddc:screen"), Some(&25));
        assert_eq!(profile::load(&dir).unwrap(), profiles);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn preview_and_apply_preserve_display_preferences_and_calibration() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "screen-toggle-import-display-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        let known = dir.join("known.json");
        let id = r"\\?\DISPLAY#ABC#1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        fs::write(
            &settings,
            serde_json::json!({
                "names": { id: "主屏" },
                "order": [{"id": id, "order": 2}],
                "hideDisplays": { id: true },
                "remaps": { id: {"calibration": [
                    {"input": 0, "output": 20},
                    {"input": 50, "output": 70},
                    {"input": 100, "output": 80}
                ]}},
                "profiles": []
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            &known,
            serde_json::json!({"monitor": {"id": id, "name": "原生屏"}}).to_string(),
        )
        .unwrap();
        let target = format!("ddc:{id}");
        let preview = preview(&settings, Some(&known), std::slice::from_ref(&target)).unwrap();
        assert!(preview.safe_to_apply);
        assert_eq!(preview.displays[0].custom_name.as_deref(), Some("主屏"));
        assert_eq!(preview.displays[0].order, Some(2));
        assert!(preview.displays[0].hide_from_tray);
        assert!(preview.displays[0].calibration.is_some());
        let data = dir.join("data");
        fs::create_dir_all(&data).unwrap();
        let counts = apply(&data, &preview).unwrap();
        assert_eq!((counts.display_settings_count, counts.hotkey_count), (1, 0));
        let cfg = Config::decode(&fs::read_to_string(data.join("settings.json")).unwrap()).unwrap();
        assert_eq!(cfg.display_preference_for(&target).unwrap().name, "主屏");
        assert_eq!(cfg.display_preference_for(&target).unwrap().order, Some(2));
        assert!(cfg.display_preference_for(&target).unwrap().hide_from_tray);
        assert!(cfg.calibration_for(&target).is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_only_preview_binds_referenced_displays_and_preserves_unspecified_fields() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-settings-only-import-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ));
        fs::create_dir(&dir).unwrap();
        let source_path = dir.join("twinkle.json");
        let first = r"\\?\DISPLAY#SIM7100#A";
        let first_full = format!("{first}#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}");
        let second = "DISPLAY#SIM7100#B";
        let third = r"DISPLAY\SIM7100\C";
        let input = serde_json::json!({
            "names": {first: "自定义主屏"},
            "profiles": [{"uuid":"evening","name":"夜间","setBrightness":true,"monitors":{first_full:42}}],
            "hotkeys": [{"accelerator":"Ctrl+Alt+F3","actions":[
                {"type":"set","target":"brightness","allMonitors":false,"monitors":{second:true},"value":33}
            ]}],
            "adjustmentTimeIndividualDisplays": true,
            "adjustmentTimes": [{"time":"7:30","brightness":70,"monitors":{third:20,"unused-model":-1}}]
        });
        fs::write(&source_path, input.to_string()).unwrap();
        let source = ImportSource::load(&source_path, None).unwrap();
        let unbound = source.preview(&[]).unwrap();
        assert!(!unbound.safe_to_apply);
        assert_eq!(unbound.displays.len(), 3);
        assert_eq!(unbound.displays[0].source_id, first);
        assert_eq!(unbound.displays[1].source_id, second);
        assert_eq!(unbound.displays[2].source_id, third);

        let first_path = r"\\?\DISPLAY#LOCAL01#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let second_path = r"\\?\DISPLAY#LOCAL01#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let first_target = format!("ddc:{first_path}");
        let third_target = r"wmi:DISPLAY\LOCAL01\C_0";
        let bindings = [
            (first.to_owned(), first_target.clone()),
            (second.to_owned(), format!("ddc:{second_path}")),
            (third.to_owned(), third_target.into()),
        ];
        // A source edited after load cannot change a preview that the user is reviewing.
        fs::write(&source_path, "[]").unwrap();
        assert!(ImportSource::load(&source_path, None).is_err());
        let preview = source.preview(&bindings).unwrap();
        assert!(preview.safe_to_apply, "{:?}", preview.skipped);
        assert!(preview.has_changes());
        assert_eq!(preview.profiles[0].presets[0].values[&first_target], 42);
        assert!(matches!(
            &preview.adjustment_times[0].mapped.as_ref().unwrap().action,
            crate::automation::AutomationAction::SetBrightness(values) if values[third_target] == 20
        ));
        let settings_path = dir.join("settings.json");
        let mut defaults = Config {
            delay_ms: 37,
            autostart: true,
            ..Config::default()
        };
        defaults.display_preferences.insert(
            first_path.into(),
            DisplayPreference {
                name: "旧名称".into(),
                order: Some(4),
                hide_from_tray: true,
                brightness_access: crate::engine::BrightnessAccess::Vcp10,
                skip_auto_reapply: true,
                sdr_as_main_slider: false,
                ..DisplayPreference::default()
            },
        );
        let applied = apply_with_defaults(&dir, &preview, &defaults).unwrap();
        assert_eq!(
            (
                applied.display_settings_count,
                applied.hotkey_count,
                applied.automation_rule_count
            ),
            (1, 1, 1)
        );
        let cfg = Config::decode(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        let preference = cfg.display_preference_for(&first_target).unwrap();
        assert_eq!(preference.name, "自定义主屏");
        assert_eq!(preference.order, Some(4));
        assert!(preference.hide_from_tray);
        assert!(preference.skip_auto_reapply);
        assert_eq!(
            preference.brightness_access,
            crate::engine::BrightnessAccess::Vcp10
        );
        assert_eq!(cfg.delay_ms, 37);
        assert!(cfg.autostart);
        assert!(!cfg.automation_rules_enabled);
        assert_eq!(fs::read(&source_path).unwrap(), b"[]");
        for file in [
            source_path,
            settings_path,
            dir.join(PRESET_FILE_NAME),
            dir.join(PROFILE_FILE_NAME),
            dir.join(RULES_FILE_NAME),
        ] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn restore_exclusions_require_one_binding_per_matching_display() {
        let first = r"\\?\DISPLAY#sim7100#A";
        let second = "DISPLAY#SIM7100#B";
        let built_in = "DISPLAY#DEL41D9#C";
        let other = "DISPLAY#SIM7200#D";
        let first_path = r"\\?\DISPLAY#LOCAL01#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let second_target = r"wmi:DISPLAY\LOCAL01\B_0";
        let third_target = r"ddc:\\?\DISPLAY#LOCAL02#C#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let other_path = r"\\?\DISPLAY#LOCAL03#D#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let first_target = format!("ddc:{first_path}");
        let other_target = format!("ddc:{other_path}");
        let source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: Some(PathBuf::from("known-displays.json")),
            settings: serde_json::json!({"userSkipReapply":["SIM7100","SIM7100"]}),
            known: Some(serde_json::json!({
                "first": {"id":first,"key":"first-instance","hwid":[r"\\?\DISPLAY","SIM7100","A"]},
                "second": {"id":second,"key":"second-instance"},
                "built-in": {"id":built_in},
                "other": {"id":other}
            })),
        };
        let one_binding = (first.into(), first_target.clone());
        let partial = source.preview(std::slice::from_ref(&one_binding)).unwrap();
        assert!(!partial.safe_to_apply);
        assert!(partial
            .skipped
            .iter()
            .any(|message| message.contains(second)));
        assert!(source
            .preview(&[
                one_binding.clone(),
                ("second-instance".into(), first_target.clone()),
            ])
            .is_err());

        let preview = source
            .preview(&[
                one_binding,
                ("second-instance".into(), second_target.into()),
                (built_in.into(), third_target.into()),
                (other.into(), other_target.clone()),
            ])
            .unwrap();
        assert!(preview.safe_to_apply, "{:?}", preview.skipped);
        assert!(preview.has_changes());
        assert!(preview.automation.unavailable.is_empty());
        let excluded: BTreeSet<_> = preview
            .displays
            .iter()
            .filter(|row| row.skip_auto_reapply)
            .map(|row| row.source_id.as_str())
            .collect();
        assert_eq!(excluded, BTreeSet::from([first, second, built_in]));

        let mut local = Config::default();
        let first_preferences = DisplayPreference {
            name: "本地名称".into(),
            order: Some(9),
            hide_from_tray: true,
            brightness_access: crate::engine::BrightnessAccess::Vcp10,
            ..DisplayPreference::default()
        };
        let other_preferences = DisplayPreference {
            name: "另一块屏".into(),
            ..DisplayPreference::default()
        };
        local
            .display_preferences
            .insert(first_path.into(), first_preferences.clone());
        local
            .display_preferences
            .insert(other_path.into(), other_preferences.clone());
        let (config, display_count, _, _) = prepare_config(None, &preview, &local).unwrap();
        assert_eq!(display_count, 3);
        assert_eq!(
            config.display_preference_for(&first_target),
            Some(&DisplayPreference {
                skip_auto_reapply: true,
                ..first_preferences
            })
        );
        for device in [second_target, third_target] {
            assert!(
                config
                    .display_preference_for(device)
                    .unwrap()
                    .skip_auto_reapply
            );
        }
        assert_eq!(
            config.display_preference_for(&other_target),
            Some(&other_preferences)
        );
    }

    #[test]
    fn sdr_main_slider_import_applies_explicit_values_and_preserves_absent_preferences() {
        let first = "DISPLAY#SIM7100#A";
        let second = "DISPLAY#SIM7100#B";
        let third = "DISPLAY#SIM7100#C";
        let first_target = r"ddc:\\?\DISPLAY#LOCAL01#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let second_target = r"wmi:DISPLAY\LOCAL01\B_0";
        let third_target = r"ddc:\\?\DISPLAY#LOCAL01#C#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: Some(PathBuf::from("known-displays.json")),
            settings: serde_json::json!({
                "sdrAsMainSliderDisplays": {"instance-a": true, first: true, "instance-b": false}
            }),
            known: Some(serde_json::json!({
                "record-a": {"id": first, "key": "instance-a"},
                "record-b": {"id": second, "key": "instance-b"},
                "record-c": {"id": third, "key": "instance-c"}
            })),
        };
        let partial = source.preview_with([(first, first_target)]).unwrap();
        assert!(!partial.safe_to_apply);
        assert!(partial.skipped.iter().any(|reason| reason.contains(second)));
        let preview = source
            .preview_with([
                ("record-a", first_target),
                ("instance-b", second_target),
                (third, third_target),
            ])
            .unwrap();
        assert!(preview.safe_to_apply, "{:?}", preview.skipped);
        assert!(preview.has_changes());
        assert_eq!(
            preview
                .displays
                .iter()
                .map(|display| display.sdr_as_main_slider)
                .collect::<Vec<_>>(),
            [Some(true), Some(false), None]
        );

        let named = DisplayPreference {
            name: "现有名称".into(),
            skip_auto_reapply: true,
            sdr_as_main_slider: true,
            ..DisplayPreference::default()
        };
        let local = Config {
            display_preferences: BTreeMap::from([
                (
                    brightness_monitor_path(second_target).unwrap(),
                    named.clone(),
                ),
                (
                    brightness_monitor_path(third_target).unwrap(),
                    named.clone(),
                ),
            ]),
            ..Config::default()
        };
        let (config, count, _, _) = prepare_config(None, &preview, &local).unwrap();
        assert_eq!(count, 2);
        assert!(config.sdr_as_main_slider_for(first_target));
        let second_preference = config.display_preference_for(second_target).unwrap();
        assert_eq!(
            second_preference,
            &DisplayPreference {
                sdr_as_main_slider: false,
                ..named.clone()
            }
        );
        assert!(!serde_json::to_value(second_preference)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("sdr_as_main_slider"));
        assert_eq!(config.display_preference_for(third_target), Some(&named));
    }

    #[test]
    fn sdr_main_slider_import_rejects_ambiguous_conflicting_or_invalid_mappings() {
        let first = "DISPLAY#SIM7100#A";
        let second = "DISPLAY#SIM7100#B";
        let first_target = r"ddc:\\?\DISPLAY#LOCAL01#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let second_target = r"ddc:\\?\DISPLAY#LOCAL01#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let mut source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: Some(PathBuf::from("known-displays.json")),
            settings: serde_json::json!({"sdrAsMainSliderDisplays": {"shared": true}}),
            known: Some(serde_json::json!({
                "record-a": {"id": first, "key": "shared"},
                "record-b": {"id": second, "key": "shared"}
            })),
        };
        let bindings = [(first, first_target), (second, second_target)];
        let ambiguous = source.preview_with(bindings).unwrap();
        assert!(!ambiguous.safe_to_apply);
        assert!(ambiguous
            .skipped
            .iter()
            .any(|reason| reason.contains("无法唯一识别")));
        assert!(source
            .preview_with([("shared", first_target)])
            .unwrap_err()
            .contains("别名对应多个来源"));

        for (values, reason) in [
            (serde_json::json!({first: true, "record-a": false}), "冲突"),
            (serde_json::json!({first: "true"}), "值无效"),
            (serde_json::json!([true]), "须为逐屏布尔值映射"),
        ] {
            source.settings["sdrAsMainSliderDisplays"] = values;
            let preview = source.preview_with(bindings).unwrap();
            assert!(!preview.safe_to_apply);
            assert!(preview
                .skipped
                .iter()
                .any(|message| message.contains(reason)));
        }

        source.settings["sdrAsMainSliderDisplays"] = serde_json::json!({first: true});
        let invalid = source.preview_with([(first, "ddc:DISPLAY3")]).unwrap();
        assert!(!invalid.safe_to_apply);
        assert!(invalid
            .skipped
            .iter()
            .any(|reason| reason.contains("完整的目标显示器身份")));
    }

    #[test]
    fn restore_exclusions_preserve_unresolved_rules_and_allow_an_absent_default() {
        let mut source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: Some(PathBuf::from("known-displays.json")),
            settings: serde_json::json!({"brightnessAtStartup":true}),
            known: Some(serde_json::json!({
                "unrelated": {"id":"DISPLAY#SIM8100#A"},
                "incomplete": {"id":"instance-only","hwid":["DISPLAY","SIM8200","instance-only"]}
            })),
        };
        let absent_default = source.preview(&[]).unwrap();
        assert!(absent_default.safe_to_apply);
        assert!(absent_default.has_changes());
        assert!(absent_default.automation.unavailable.is_empty());

        let entries = [
            (serde_json::json!(["SIM9999"]), "未匹配"),
            (serde_json::json!(["sim8100"]), "未匹配"),
            (serde_json::json!(["SIM8200"]), "缺少完整身份"),
            (serde_json::json!(["SIM8100", 123]), "必须为有效型号的数组"),
        ];
        for (rule, expected_error) in entries {
            source.settings["userSkipReapply"] = rule.clone();
            let preview = source.preview(&[]).unwrap();
            assert!(!preview.safe_to_apply);
            assert!(preview
                .skipped
                .iter()
                .any(|message| message.contains(expected_error)));
            assert_eq!(preview.automation.unavailable["userSkipReapply"], rule);
        }
    }

    #[test]
    fn prepared_import_refuses_to_replace_settings_changed_after_preflight() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-import-preflight-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("twinkle.json");
        let destination = dir.join("settings.json");
        fs::write(&source, br#"{"brightnessAtStartup":true}"#).unwrap();
        fs::write(&destination, br#"{"delay_ms":18}"#).unwrap();
        let preview = preview(&source, None, &[]).unwrap();
        assert_eq!(preview.automation.supported_count(), 1);
        let stale = prepare(&dir, &preview).unwrap();
        assert_eq!(stale.counts().automation_settings_count, 1);
        let intervening = br#"{"delay_ms":19}"#;
        fs::write(&destination, intervening).unwrap();
        assert!(stale.commit().unwrap_err().contains("预检后配置已变化"));
        assert_eq!(fs::read(&destination).unwrap(), intervening);
        let backup = dir.join("settings.before-twinkle-import.json");
        assert!(!backup.exists());
        prepare(&dir, &preview).unwrap().commit().unwrap();
        assert_eq!(fs::read(&backup).unwrap(), intervening);
        let cfg = Config::decode(&fs::read_to_string(&destination).unwrap()).unwrap();
        assert_eq!(cfg.delay_ms, 19);
        assert!(cfg.restore_brightness_at_startup);
        for file in [source, destination, backup] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn hotkey_migration_keeps_action_slots_and_preflights_conflicts() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-import-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("twinkle.json");
        let settings = dir.join("settings.json");
        let entries = serde_json::json!({"hotkeys": [
            {"accelerator":"Ctrl+Alt+F3","actions":[
                {"type":"offset","target":"brightness","allMonitors":true,"value":"-7"}]},
            {"accelerator":"Ctrl+Alt+F1","actions":[
                {"type":"set","target":"brightness","allMonitors":true,"value":0}]},
            {"accelerator":"Ctrl+Alt+F2","actions":[
                {"type":"offset","target":"brightness","allMonitors":true,"value":7}]},
            {"accelerator":"Ctrl+Alt+F4","actions":[
                {"type":"cycle","target":"brightness","allMonitors":true,"values":[0,"40",0]}]},
            {"accelerator":"","actions":[]}
        ]});
        fs::write(&source, entries.to_string()).unwrap();
        fs::write(&settings, r#"{"delay_ms":18}"#).unwrap();
        let valid = preview(&source, None, &[]).unwrap();
        assert!(valid.safe_to_apply);
        assert_eq!(valid.hotkeys[3].cycle_percentages, Some(vec![0, 40, 0]));
        assert_eq!(apply(&dir, &valid).unwrap().hotkey_count, 4);
        let saved = fs::read(&settings).unwrap();
        let cfg = Config::decode(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(cfg.delay_ms, 18);
        assert_eq!(
            cfg.brightness_hotkeys
                .keys
                .map(|key| key.map(|key| key.key)),
            [Some(0x70), Some(0x71), Some(0x72), Some(0x73)]
        );
        assert_eq!(
            (
                cfg.brightness_hotkeys.set_percent,
                cfg.brightness_hotkeys.step_percent
            ),
            (0, 7)
        );
        assert!(cfg.brightness_hotkeys.cycle_by_trigger);
        assert_eq!(cfg.brightness_hotkeys.cycle_percentages, [0, 40, 0]);
        assert_eq!(apply(&dir, &valid).unwrap().hotkey_count, 4);
        assert_eq!(
            fs::read(dir.join("settings.before-twinkle-import.json")).unwrap(),
            br#"{"delay_ms":18}"#
        );
        for (slot, field, replacement) in [
            (2, "value", serde_json::json!(9)),
            (2, "type", serde_json::json!("cycle")),
            (2, "allMonitors", serde_json::json!(false)),
            (3, "values", serde_json::json!([])),
            (3, "values", serde_json::json!([0, 50, 0])),
            (3, "values", serde_json::json!([110])),
        ] {
            let mut changed = entries.clone();
            changed["hotkeys"][slot]["actions"][0][field] = replacement;
            fs::write(&source, changed.to_string()).unwrap();
            let invalid = preview(&source, None, &[]).unwrap();
            assert!(apply(&dir, &invalid).is_err());
            assert_eq!(fs::read(&settings).unwrap(), saved);
            assert!(!dir.join(PRESET_FILE_NAME).exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fixed_vcp_hotkeys_require_ddc_binding_merge_and_preflight_conflicts() {
        use crate::vcp::VcpAdjustment;

        let original = "DISPLAY#SIM7100#A";
        let target = r"ddc:\\?\DISPLAY#LOCAL01#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: None,
            settings: serde_json::json!({
                "monitorFeaturesSettings":{"SIM7100":{"0x62":{"min":"0","max":100}}},
                "hotkeys": [
                    {"accelerator":"Ctrl+Alt+F9","actions":[
                        {"type":"set","target":"contrast","allMonitors":false,"monitors":{original:true},"value":"140"}
                    ]},
                    {"accelerator":"Ctrl+Alt+F10","actions":[
                        {"type":"set","target":"volume","allMonitors":false,"monitors":{original:true},"value":0}
                    ]}
                ]
            }),
            known: None,
        };
        let unbound = source.preview(&[]).unwrap();
        assert_eq!(unbound.displays[0].source_id, original);
        assert!(!unbound.safe_to_apply);
        assert!(unbound.skipped[0].contains("尚未映射"));
        let internal = source
            .preview(&[(original.into(), r"wmi:DISPLAY\SIM1000\X_0".into())])
            .unwrap();
        assert!(!internal.safe_to_apply);
        assert!(internal.skipped[0].contains("外接 DDC/CI"));

        let preview = source.preview(&[(original.into(), target.into())]).unwrap();
        assert!(preview.safe_to_apply, "{:?}", preview.skipped);
        assert!(preview.has_changes());
        let contrast = preview.hotkeys[0].vcp_binding.as_ref().unwrap();
        let volume = preview.hotkeys[1].vcp_binding.as_ref().unwrap();
        assert_eq!(contrast.property, VcpProperty::Contrast);
        assert_eq!(contrast.adjustment, VcpAdjustment::SetRaw(140));
        assert_eq!(volume.property, VcpProperty::Volume);
        assert_eq!(volume.adjustment, VcpAdjustment::SetRaw(0));
        assert_eq!(contrast.device_id, target[4..].to_ascii_lowercase());

        let unrelated = VcpHotkey {
            key: parse_accelerator("Ctrl+Alt+F11").unwrap(),
            adjustment: VcpAdjustment::OffsetRaw(-7),
            ..volume.clone()
        };
        let local = Config {
            vcp_hotkeys: vec![unrelated.clone()],
            ..Config::default()
        };
        let (mut config, _, hotkey_count, _) = prepare_config(None, &preview, &local).unwrap();
        assert_eq!(hotkey_count, 2);
        assert_eq!(
            config.vcp_hotkeys,
            [unrelated, contrast.clone(), volume.clone()]
        );
        assert_eq!(
            prepare_config(None, &preview, &config)
                .unwrap()
                .0
                .vcp_hotkeys,
            config.vcp_hotkeys
        );
        config.vcp_hotkeys[1].adjustment = VcpAdjustment::SetRaw(45);
        assert!(prepare_config(None, &preview, &config)
            .unwrap_err()
            .contains("已有其他绑定"));

        let mut conflicting = local;
        conflicting.brightness_hotkeys.keys[0] = Some(contrast.key);
        assert!(prepare_config(None, &preview, &conflicting)
            .unwrap_err()
            .contains("冲突"));
    }

    #[test]
    fn unsupported_vcp_hotkeys_keep_actions_and_specific_reasons() {
        let original = "DISPLAY#SIM7100#A";
        let target = r"ddc:\\?\DISPLAY#LOCAL01#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let baseline = serde_json::json!({
            "hotkeys":[{"accelerator":"Ctrl+Alt+F9","actions":[
                {"type":"set","target":"contrast","allMonitors":false,"monitors":{original:true},"value":50}
            ]}]
        });
        for (field, value, message) in [
            ("allMonitors", serde_json::json!(true), "明确选择一台"),
            (
                "monitors",
                serde_json::json!({original:true,"DISPLAY#SIM7100#B":true}),
                "明确选择一台",
            ),
            ("value", serde_json::json!(-1), "0–65535"),
            ("type", serde_json::json!("cycle"), "固定值或偏移"),
            ("target", serde_json::json!("0xE5"), "能力确认"),
        ] {
            let mut settings = baseline.clone();
            settings["hotkeys"][0]["actions"][0][field] = value;
            let source = ImportSource {
                settings_path: PathBuf::from("twinkle.json"),
                known_displays_path: None,
                settings,
                known: None,
            };
            let preview = source.preview(&[(original.into(), target.into())]).unwrap();
            assert!(!preview.safe_to_apply);
            assert!(preview.hotkeys[0].vcp_binding.is_none());
            assert_eq!(
                preview.hotkeys[0].source_actions,
                source.settings["hotkeys"][0]["actions"]
            );
            assert!(preview
                .skipped
                .iter()
                .any(|reason| reason.contains(message)));
        }
        let mut source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: None,
            settings: baseline,
            known: None,
        };
        source.settings["monitorFeaturesSettings"] =
            serde_json::json!({"SIM7100":{"0x12":{"min":10,"max":80}}});
        let narrowed = source.preview(&[(original.into(), target.into())]).unwrap();
        assert!(!narrowed.safe_to_apply);
        assert!(narrowed.skipped[0].contains("VCP 范围会改变写入值"));

        let offset = serde_json::json!({
            "hotkeys":[{"accelerator":"Ctrl+Alt+F9","actions":[
                {"type":"offset","target":"contrast","allMonitors":false,
                 "monitors":{original:true},"value":5}
            ]}]
        });
        let offset_source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: None,
            settings: offset,
            known: None,
        };
        let offset_preview = offset_source
            .preview(&[(original.into(), target.into())])
            .unwrap();
        assert!(offset_preview.safe_to_apply, "{:?}", offset_preview.skipped);
        assert_eq!(
            offset_preview.hotkeys[0]
                .vcp_binding
                .as_ref()
                .map(|binding| binding.adjustment),
            Some(crate::vcp::VcpAdjustment::OffsetRaw(5))
        );

        let sdr = serde_json::json!({
            "hotkeys":[{"accelerator":"Ctrl+Alt+F10","actions":[
                {"type":"set","target":"sdr","allMonitors":false,
                 "monitors":{original:true},"value":50}
            ]}]
        });
        let sdr_source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: None,
            settings: sdr,
            known: None,
        };
        let sdr_preview = sdr_source
            .preview(&[(original.into(), target.into())])
            .unwrap();
        assert!(sdr_preview.safe_to_apply, "{:?}", sdr_preview.skipped);
        let binding = sdr_preview.hotkeys[0].vcp_binding.as_ref().unwrap();
        assert_eq!(binding.property, VcpProperty::SdrWhiteLevel);
        assert_eq!(binding.adjustment, crate::vcp::VcpAdjustment::SetRaw(280));
        assert_eq!(
            binding.device_id,
            format!("hdr:{}", target[4..].to_ascii_lowercase())
        );
    }

    #[test]
    fn brightness_sequences_preserve_the_independent_single_action_scope() {
        let original = "DISPLAY#SIM7100#A";
        let path = r"\\?\DISPLAY#LOCAL01#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let preset_scope = r"\\?\DISPLAY#LOCAL02#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let source = ImportSource {
            settings_path: PathBuf::from("twinkle.json"),
            known_displays_path: None,
            settings: serde_json::json!({
                "hotkeys":[{"accelerator":"Ctrl+Alt+F9","actions":[
                    {"type":"set","target":"brightness","allMonitors":false,"monitors":{original:true},"value":18},
                    {"type":"offset","target":"brightness","allMonitors":false,"monitors":{original:true},"value":4}
                ]}]
            }),
            known: None,
        };
        let preview = source
            .preview(&[(original.into(), format!("ddc:{path}"))])
            .unwrap();
        assert!(preview.safe_to_apply, "{:?}", preview.skipped);
        let mut local = Config::default();
        let unconfigured = prepare_config(None, &preview, &local).unwrap().0;
        assert!(unconfigured.brightness_hotkeys.selected_displays.is_none());
        local.brightness_hotkeys.selected_displays = Some(vec![preset_scope.into()]);
        local.brightness_hotkeys.keys[0] = parse_accelerator("Ctrl+Alt+F8");
        local.brightness_hotkeys.set_percent = 42;
        let (applied, _, _, _) = prepare_config(None, &preview, &local).unwrap();
        let mut persisted = applied.brightness_hotkeys;
        let sequences = std::mem::take(&mut persisted.sequences);
        assert_eq!(persisted, local.brightness_hotkeys);
        assert_eq!(sequences.len(), 1);
        assert_eq!(
            sequences[0].selected_displays,
            Some(vec![path.to_ascii_lowercase()])
        );
    }

    #[test]
    fn automation_only_import_applies_explicit_options_without_losing_local_settings() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-automation-import-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("twinkle.json");
        let settings = dir.join("settings.json");
        let original = br#"{"delay_ms":18,"restore_brightness_at_startup":true,"restore_brightness_on_resume":true}"#;
        fs::write(&settings, original).unwrap();
        fs::write(
            &source,
            serde_json::json!({
                "settingsVer": "v1.17.2",
                "detectIdleTimeEnabled": true,
                "detectIdleTimeMinutes": "2",
                "detectIdleTimeSeconds": "35",
                "detectIdleCheckFullscreen": true,
                "detectIdleMedia": false,
                "brightnessAtStartup": false,
                "disableAutoApply": false,
                "disableAutoRefresh": true,
                "adjustmentTimeSpeed": "fastest",
                "adjustmentTimes": []
            })
            .to_string(),
        )
        .unwrap();
        let plan = preview(&source, None, &[]).unwrap();
        assert!(plan.safe_to_apply);
        assert_eq!(plan.automation.idle_after_seconds, Some(155));
        assert_eq!(plan.automation.automation_transition_ms, Some(1_000));
        assert_eq!(fs::read(&settings).unwrap(), original);
        assert_eq!(apply(&dir, &plan).unwrap().automation_settings_count, 8);
        let cfg = Config::decode(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert!(cfg.idle.enabled);
        assert_eq!(cfg.idle.after_seconds, 155);
        assert!(cfg.idle.pause_fullscreen);
        assert!(!cfg.idle.pause_media);
        assert!(!cfg.restore_brightness_at_startup);
        assert!(!cfg.restore_brightness_on_resume);
        assert!(cfg.restore_brightness_on_reconnect);
        assert_eq!(cfg.automation_transition_ms, 1_000);
        assert_eq!(cfg.delay_ms, 18);
        let backup = dir.join("settings.before-twinkle-import.json");
        assert_eq!(fs::read(&backup).unwrap(), original);
        let installed = fs::read(&settings).unwrap();
        let unsupported = serde_json::json!({
            "brightnessAtStartup": true,
            "userSkipReapply": ["DISPLAY_MODEL"]
        });
        fs::write(&source, unsupported.to_string()).unwrap();
        let plan = preview(&source, None, &[]).unwrap();
        assert!(!plan.safe_to_apply);
        assert_eq!(
            plan.automation.unavailable["userSkipReapply"],
            unsupported["userSkipReapply"]
        );
        assert!(apply(&dir, &plan).is_err());
        assert_eq!(fs::read(&settings).unwrap(), installed);
        for file in [source, settings, backup] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn legacy_idle_and_restore_blockers_follow_the_pinned_source() {
        let mut skipped = Vec::new();
        let source = serde_json::json!({
            "settingsVer": "v1.14.4",
            "detectIdleTime": "45",
            "detectIdleTimeEnabled": false,
            "brightnessAtStartup": true,
            "disableAutoApply": true,
            "adjustmentTimeSpeed": "faster",
            "updateInterval": 999
        });
        let settings = imported_automation(&source, &mut skipped);
        assert!(skipped.is_empty());
        assert_eq!(settings.idle_enabled, Some(false));
        assert_eq!(settings.idle_after_seconds, Some(45));
        assert_eq!(settings.restore_brightness_at_startup, Some(true));
        assert_eq!(settings.restore_brightness_on_resume, Some(false));
        assert_eq!(settings.restore_brightness_on_reconnect, Some(false));
        assert_eq!(settings.automation_transition_ms, Some(1_000));

        let mut current_source = source;
        current_source["settingsVer"] = serde_json::json!("v1.17.2");
        let settings = imported_automation(&current_source, &mut skipped);
        assert!(skipped.is_empty());
        assert_eq!(settings.idle_after_seconds, None);
        assert_eq!(settings.unavailable["detectIdleTime"], "45");

        let missing = imported_automation(&serde_json::json!({}), &mut skipped);
        assert_eq!(missing, ImportAutomation::default());
    }

    #[test]
    fn source_schedule_extras_are_visible_and_ambiguous_idle_is_not_applied() {
        let mut skipped = Vec::new();
        let source = serde_json::json!({
            "detectIdleTime": 50,
            "detectIdleTimeEnabled": true,
            "detectIdleTimeMinutes": 0,
            "detectIdleTimeSeconds": 0,
            "idleTransitionSpeed": 2,
            "adjustmentTimes": [{"id":"event-1","time":"07:30","brightness":80}],
            "adjustmentTimeAnimate": true,
            "checkTimeAtStartup": false
        });
        let settings = imported_automation(&source, &mut skipped);
        assert_eq!(skipped.len(), 2);
        assert_eq!(settings.idle_after_seconds, None);
        assert_eq!(settings.automation_interpolation_enabled, Some(true));
        for key in [
            "detectIdleTime",
            "detectIdleTimeMinutes",
            "idleTransitionSpeed",
            "checkTimeAtStartup",
        ] {
            assert_eq!(settings.unavailable.get(key), source.get(key));
        }
    }

    #[test]
    fn adjustment_times_import_fixed_and_solar_rules_with_device_defaults() {
        use crate::automation::{AutomationAction, AutomationTiming};
        use crate::solar_time::SolarEvent;

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-twinkle-schedule-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ));
        fs::create_dir(&root).unwrap();
        let settings = root.join("source-settings.json");
        let known = root.join("known-displays.json");
        let target_a = r"ddc:\\?\DISPLAY#DELL001#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let target_b = r"wmi:DISPLAY\BOE0001\B_0";
        let target_c = r"ddc:\\?\DISPLAY#DELL001#C#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let existing = automation::default_rules().remove(0);
        automation::save_rules(&root, std::slice::from_ref(&existing)).unwrap();
        let old_rules = fs::read(root.join(RULES_FILE_NAME)).unwrap();
        let master_config = br#"{"automation_rules_enabled":false,"delay_ms":91}"#;
        fs::write(root.join("settings.json"), master_config).unwrap();
        fs::write(
            &known,
            serde_json::json!({
                "instance-a": {"id":"original-a","key":"source-a","type":"ddcci"},
                "instance-c": {"id":"original-c","key":"source-c","type":"ddcci"}
            })
            .to_string(),
        )
        .unwrap();
        let source = serde_json::json!({
            "adjustmentTimes": [
                {"time":"6:59","brightness":55,"monitors":{"source-a":0,"original-c":95,"old-unplugged":-1}},
                {"time":"06:59","brightness":60,"monitors":{"original-a":1}},
                {"time":"ignored","brightness":17,"useSunCalc":true,"sunCalc":"goldenHour"},
                {"hour":"12","minute":20,"am":"PM","brightness":30}
            ],
            "adjustmentTimeIndividualDisplays": true,
            "adjustmentTimeLatitude": "0",
            "adjustmentTimeLongitude": "121.5",
            "hideDisplays": {"source-c":true},
            "sdrAsMainSliderDisplays": {"source-a":true},
            "sdrAsMainSlider": true,
            "adjustmentTimeAnimate": true,
            "checkTimeAtStartup": false
        });
        fs::write(&settings, source.to_string()).unwrap();
        let mappings = [
            format!("original-a={target_a}"),
            format!("original-b={target_b}"),
            format!("original-c={target_c}"),
        ];
        let imported = preview(&settings, Some(&known), &mappings).unwrap();
        assert!(imported.safe_to_apply, "{:?}", imported.skipped);
        assert_eq!(
            imported.automation.automation_interpolation_enabled,
            Some(true)
        );
        assert!(imported
            .automation
            .unavailable
            .contains_key("checkTimeAtStartup"));
        let rules = imported
            .adjustment_times
            .iter()
            .map(|entry| entry.mapped.as_ref().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(rules[0].start_minute, 419);
        assert_eq!(rules[1].start_minute, 419);
        assert_eq!(rules[3].start_minute, 740);
        assert_eq!(rules[0].timing, AutomationTiming::FixedTime);
        assert!(rules
            .iter()
            .all(|rule| rule.weekday_mask == 0 && rule.enabled));
        assert_eq!(
            rules[0].action,
            AutomationAction::SetBrightness(BTreeMap::from([
                (target_a.into(), 0),
                (target_b.into(), 55),
            ]))
        );
        assert!(matches!(
            rules[2].timing,
            AutomationTiming::Solar(solar)
                if solar.event == SolarEvent::GoldenHour && solar.latitude == 0.0
                    && solar.longitude == 121.5 && solar.offset_minutes == 0
        ));
        assert_eq!(
            rules[2].action,
            AutomationAction::SetBrightness(BTreeMap::from([
                (target_a.into(), 17),
                (target_b.into(), 17),
            ]))
        );
        assert_eq!(apply(&root, &imported).unwrap().automation_rule_count, 4);
        let saved = automation::load_if_present(&root).unwrap().unwrap().rules;
        assert_eq!(saved[0], existing);
        assert_eq!(saved[1..].iter().collect::<Vec<_>>(), rules);
        assert_eq!(
            fs::read(root.join("automation-rules.before-twinkle-import.json")).unwrap(),
            old_rules
        );
        let updated_config = fs::read(root.join("settings.json")).unwrap();
        let config: Config = serde_json::from_slice(&updated_config).unwrap();
        assert!(config.automation_interpolation_enabled);
        assert!(!config.automation_rules_enabled);
        assert!(config
            .display_preference_for(target_a)
            .is_some_and(|pref| pref.sdr_as_main_slider));
        assert!(config.display_preference_for(target_b).is_none());
        assert_eq!(config.delay_ms, 91);
        assert_eq!(
            fs::read(root.join("settings.before-twinkle-import.json")).unwrap(),
            master_config
        );
        assert_eq!(apply(&root, &imported).unwrap().automation_rule_count, 4);
        assert_eq!(
            automation::load_if_present(&root).unwrap().unwrap().rules,
            saved
        );

        let mut source_changed = source;
        source_changed["adjustmentTimes"][0]["brightness"] = serde_json::json!(75);
        source_changed["brightnessAtStartup"] = serde_json::json!(true);
        fs::write(&settings, source_changed.to_string()).unwrap();
        let conflict = preview(&settings, Some(&known), &mappings).unwrap();
        assert!(conflict.safe_to_apply);
        assert!(apply(&root, &conflict)
            .unwrap_err()
            .contains("twinkle-time-1"));
        assert_eq!(
            automation::load_if_present(&root).unwrap().unwrap().rules,
            saved
        );
        assert_eq!(
            fs::read(root.join("settings.json")).unwrap(),
            updated_config
        );
        assert_eq!(
            fs::read(root.join("settings.before-twinkle-import.json")).unwrap(),
            master_config
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unresolved_adjustment_time_keeps_original_rule_and_disallows_writes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-twinkle-schedule-preview-{}-{}",
            std::process::id(),
            crate::storage::test_sequence()
        ));
        fs::create_dir(&root).unwrap();
        let settings = root.join("source-settings.json");
        let target = r"ddc:\\?\DISPLAY#DELL001#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let mappings = [format!("original-a={target}")];
        let source = serde_json::json!({
            "adjustmentTimeIndividualDisplays": true,
            "adjustmentTimeLatitude": 10,
            "adjustmentTimeLongitude": 120,
            "adjustmentTimes":[
                {"time":"12:00","brightness":55,"monitors":{"unknown-screen":0}},
                {"time":"12:00","brightness":55,"useSunCalc":true,"sunCalc":"unknown-event"}
            ]
        });
        fs::write(&settings, source.to_string()).unwrap();
        let result = preview(&settings, None, &mappings).unwrap();
        assert!(!result.safe_to_apply);
        for (index, message) in [(0, "unknown-screen"), (1, "日照事件")] {
            let rule = &result.adjustment_times[index];
            assert!(rule.mapped.is_none());
            assert_eq!(rule.source, source["adjustmentTimes"][index]);
            assert!(rule.reason.as_deref().unwrap().contains(message));
        }
        assert!(apply(&root, &result).is_err());
        assert!(!root.join(RULES_FILE_NAME).exists());
        assert!(!root.join("settings.json").exists());

        let invalid = serde_json::json!({"adjustmentTimes": {"not":"an-array"}});
        fs::write(&settings, invalid.to_string()).unwrap();
        let result = preview(&settings, None, &mappings).unwrap();
        assert!(!result.safe_to_apply);
        assert_eq!(
            result.automation.unavailable["adjustmentTimes"],
            invalid["adjustmentTimes"]
        );
        fs::remove_dir_all(root).unwrap();
    }
}
