use crate::{
    config::SystemTheme,
    preset::BrightnessPreset,
    solar_time::SolarEvent,
    time_events::{select_current, EventDay, Occurrence, TimeEvent, TimeSource},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationAction {
    SimulatedDark,
    SimulatedLight,
    SetBrightness(BTreeMap<String, u32>),
    ApplyPreset(String),
    PhysicalOff,
    PhysicalOn,
    SetSystemTheme(SystemTheme),
    Sequence(Vec<AutomationAction>),
}

pub const MAX_AUTOMATION_ACTIONS: usize = 32;

impl AutomationAction {
    pub fn steps(&self) -> &[Self] {
        match self {
            Self::Sequence(actions) => actions,
            action => std::slice::from_ref(action),
        }
    }

    pub fn is_physical_power(&self) -> bool {
        self.steps()
            .iter()
            .any(|step| matches!(step, Self::PhysicalOff | Self::PhysicalOn))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationTiming {
    #[default]
    Window,
    FixedTime,
    Solar(SolarTiming),
}

pub const MAX_SOLAR_OFFSET_MINUTES: i16 = 24 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SolarTiming {
    pub event: SolarEvent,
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub offset_minutes: i16,
}

impl SolarTiming {
    pub fn validate(self) -> Result<(), String> {
        if !(-90.0..=90.0).contains(&self.latitude) || !(-180.0..=180.0).contains(&self.longitude) {
            return Err("纬度须为 −90 到 90，经度须为 −180 到 180".into());
        }
        if !(-MAX_SOLAR_OFFSET_MINUTES..=MAX_SOLAR_OFFSET_MINUTES).contains(&self.offset_minutes) {
            return Err("日照偏移须在 −1440 到 1440 分钟之间".into());
        }
        Ok(())
    }
}

impl AutomationTiming {
    fn is_window(&self) -> bool {
        *self == Self::Window
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationRule {
    pub id: String,
    pub enabled: bool,
    pub priority: i32,
    #[serde(default, skip_serializing_if = "AutomationTiming::is_window")]
    pub timing: AutomationTiming,
    pub start_minute: u16,
    pub end_minute: u16,
    /// Monday is bit 0 and Sunday is bit 6. Zero means every day.
    pub weekday_mask: u8,
    pub action: AutomationAction,
}

#[derive(Default)]
pub struct RuntimeAutomationRules {
    pub displays: Vec<AutomationRule>,
    pub system_theme: Vec<AutomationRule>,
}

/// Standalone theme changes have their own schedule. Keep sequences together
/// so mixed display and theme actions can execute in the configured order.
pub fn runtime_rules(
    rules: &[AutomationRule],
    presets: &[BrightnessPreset],
) -> RuntimeAutomationRules {
    let mut runtime = RuntimeAutomationRules::default();
    for rule in rules {
        let normalized_action = match &rule.action {
            AutomationAction::Sequence(steps) if steps.len() == 1 => steps[0].clone(),
            other => other.clone(),
        };
        let normalized_rule = AutomationRule {
            action: normalized_action,
            ..rule.clone()
        };
        if matches!(normalized_rule.action, AutomationAction::SetSystemTheme(_)) {
            runtime.system_theme.push(normalized_rule);
            continue;
        }
        if let AutomationAction::ApplyPreset(id) = &normalized_rule.action {
            if let Some((preset, system_theme)) = presets
                .iter()
                .find(|preset| preset.enabled && preset.id.eq_ignore_ascii_case(id))
                .and_then(|preset| {
                    preset
                        .system_theme
                        .map(|system_theme| (preset, system_theme))
                })
            {
                runtime.system_theme.push(AutomationRule {
                    action: AutomationAction::SetSystemTheme(system_theme),
                    ..normalized_rule.clone()
                });
                if preset.values.is_empty() && preset.uniform_level.is_none() {
                    continue;
                }
            }
        }
        runtime.displays.push(normalized_rule);
    }
    runtime
}

pub const RULES_SCHEMA_VERSION: u32 = 1;
pub const RULES_FILE_NAME: &str = "automation-rules.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationRulesFile {
    pub schema_version: u32,
    pub rules: Vec<AutomationRule>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedAutomationRules {
    pub rules: Vec<AutomationRule>,
    pub source: String,
    pub recovered_from: Option<PathBuf>,
}

pub fn default_rules() -> Vec<AutomationRule> {
    vec![
        AutomationRule {
            id: "night-shield".into(),
            enabled: true,
            priority: 10,
            timing: AutomationTiming::Window,
            start_minute: 1380,
            end_minute: 360,
            weekday_mask: 0,
            action: AutomationAction::SimulatedDark,
        },
        AutomationRule {
            id: "morning-light".into(),
            enabled: true,
            priority: 10,
            timing: AutomationTiming::Window,
            start_minute: 420,
            end_minute: 420,
            weekday_mask: 0,
            action: AutomationAction::SimulatedLight,
        },
        AutomationRule {
            id: "workday-dim".into(),
            enabled: true,
            priority: 20,
            timing: AutomationTiming::Window,
            start_minute: 600,
            end_minute: 900,
            weekday_mask: 0b0001_1111,
            action: AutomationAction::SetBrightness(
                [("sim-external".into(), 35), ("sim-internal".into(), 45)]
                    .into_iter()
                    .collect(),
            ),
        },
    ]
}

pub fn validate_rules(rules: &[AutomationRule]) -> Result<(), String> {
    if rules.len() > 256 {
        return Err("自动化规则最多保存 256 条".into());
    }
    let mut ids = BTreeSet::new();
    for rule in rules {
        rule.validate()?;
        if !ids.insert(rule.id.to_ascii_lowercase()) {
            return Err(format!("自动化规则 ID 重复：{}", rule.id));
        }
    }
    Ok(())
}

pub fn decode_rules(text: &str) -> Result<Vec<AutomationRule>, String> {
    let value: AutomationRulesFile = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("自动化规则读取失败：{e}"))?;
    if value.schema_version != RULES_SCHEMA_VERSION {
        return Err(format!("自动化规则版本不受支持：{}", value.schema_version));
    }
    validate_rules(&value.rules)?;
    Ok(value.rules)
}

fn rules_path(dir: &Path) -> PathBuf {
    dir.join(RULES_FILE_NAME)
}

fn invalid_backup_path(path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    path.with_file_name(format!("automation-rules.invalid-{stamp}.json"))
}

pub fn load_or_recover(dir: &Path) -> Result<LoadedAutomationRules, String> {
    let path = rules_path(dir);
    let defaults = default_rules();
    if !path.exists() {
        crate::storage::atomic_json(
            &path,
            &AutomationRulesFile {
                schema_version: RULES_SCHEMA_VERSION,
                rules: defaults.clone(),
            },
        )?;
        return Ok(LoadedAutomationRules {
            rules: defaults,
            source: "defaults_created".into(),
            recovered_from: None,
        });
    }

    let text = fs::read_to_string(&path).map_err(|e| format!("自动化规则读取失败：{e}"))?;
    match decode_rules(&text) {
        Ok(rules) => Ok(LoadedAutomationRules {
            rules,
            source: "file".into(),
            recovered_from: None,
        }),
        Err(error) => {
            let backup = invalid_backup_path(&path);
            fs::copy(&path, &backup)
                .map_err(|copy_error| format!("{error}；原文件保留，但备份失败：{copy_error}"))?;
            crate::storage::atomic_json(
                &path,
                &AutomationRulesFile {
                    schema_version: RULES_SCHEMA_VERSION,
                    rules: defaults.clone(),
                },
            )
            .map_err(|write_error| {
                format!("{error}；已保留原文件，但默认规则写入失败：{write_error}")
            })?;
            Ok(LoadedAutomationRules {
                rules: defaults,
                source: "defaults_recovered".into(),
                recovered_from: Some(backup),
            })
        }
    }
}

pub fn load_if_present(dir: &Path) -> Result<Option<LoadedAutomationRules>, String> {
    let path = rules_path(dir);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("自动化规则读取失败：{error}")),
    };
    let rules = decode_rules(&text)?;
    Ok(Some(LoadedAutomationRules {
        rules,
        source: "file".into(),
        recovered_from: None,
    }))
}

pub fn save_rules(dir: &Path, rules: &[AutomationRule]) -> Result<(), String> {
    validate_rules(rules)?;
    crate::storage::atomic_json(
        &rules_path(dir),
        &AutomationRulesFile {
            schema_version: RULES_SCHEMA_VERSION,
            rules: rules.to_vec(),
        },
    )
}

impl AutomationRule {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty()
            || self.id.len() > 128
            || self.start_minute > 1439
            || self.end_minute > 1439
            || self.weekday_mask & !0x7f != 0
        {
            return Err("自动化规则身份、时间或星期范围无效".into());
        }
        if !(1..=MAX_AUTOMATION_ACTIONS).contains(&self.action.steps().len()) {
            return Err(format!("每项自动化需要 1–{MAX_AUTOMATION_ACTIONS} 个动作"));
        }
        if self.action.is_physical_power()
            && (self.timing != AutomationTiming::Window || self.start_minute != self.end_minute)
        {
            return Err("物理熄屏与亮屏只在指定时刻触发".into());
        }
        match self.timing {
            AutomationTiming::FixedTime if !self.valid_fixed_time() => {
                return Err(
                    "固定时点要求起止时间相同，动作须为设置亮度、应用预设或切换 Windows 模式"
                        .into(),
                );
            }
            AutomationTiming::Solar(solar) => {
                solar.validate()?;
                if !self.supports_timed_trigger() {
                    return Err("日照规则的动作须为设置亮度、应用预设或切换 Windows 模式".into());
                }
            }
            _ => {}
        }
        for action in self.action.steps() {
            validate_action(action)?;
        }
        Ok(())
    }

    /// The current interval, including the legacy exact-minute form.
    pub fn matches(&self, minute: u16, weekday: u8) -> bool {
        if self.timing != AutomationTiming::Window
            || !self.enabled
            || minute > 1439
            || weekday > 6
            || self.start_minute > 1439
            || self.end_minute > 1439
            || self.weekday_mask & !0x7f != 0
            || (self.action.is_physical_power() && self.start_minute != self.end_minute)
        {
            return false;
        }
        let start_day = if self.carries_from_previous_day(minute) {
            (weekday + 6) % 7
        } else {
            weekday
        };
        let day_matches = self.weekday_mask == 0 || self.weekday_mask & (1u8 << start_day) != 0;
        let time_matches = if self.start_minute <= self.end_minute {
            minute >= self.start_minute && minute <= self.end_minute
        } else {
            minute >= self.start_minute || minute <= self.end_minute
        };
        day_matches && time_matches
    }

    fn valid_fixed_time(&self) -> bool {
        self.start_minute == self.end_minute && self.supports_timed_trigger()
    }

    pub(crate) fn fixed_minute(&self) -> Option<u16> {
        (self.timing == AutomationTiming::FixedTime && self.valid_fixed_time())
            .then_some(self.start_minute)
    }

    fn supports_timed_trigger(&self) -> bool {
        self.action.steps().iter().all(|step| {
            matches!(
                step,
                AutomationAction::SetBrightness(_)
                    | AutomationAction::ApplyPreset(_)
                    | AutomationAction::SetSystemTheme(_)
            )
        })
    }

    pub(crate) fn solar_timing(&self) -> Option<SolarTiming> {
        match self.timing {
            AutomationTiming::Solar(timing)
                if self.enabled && self.supports_timed_trigger() && timing.validate().is_ok() =>
            {
                Some(timing)
            }
            _ => None,
        }
    }

    fn carries_from_previous_day(&self, minute: u16) -> bool {
        self.start_minute > self.end_minute && minute <= self.end_minute
    }

    pub(crate) fn decision(&self, now_ms: u64, last_manual_ms: Option<u64>) -> AutomationDecision {
        if last_manual_ms.is_some_and(|manual| now_ms.saturating_sub(manual) < 600_000) {
            AutomationDecision::SkippedManualOverride {
                rule_id: self.id.clone(),
            }
        } else {
            AutomationDecision::Apply {
                rule_id: self.id.clone(),
                action: self.action.clone(),
            }
        }
    }
}

fn validate_action(action: &AutomationAction) -> Result<(), String> {
    match action {
        AutomationAction::Sequence(_) => return Err("自动化动作列表不可嵌套".into()),
        AutomationAction::ApplyPreset(id) => {
            if id.trim().is_empty() || id.len() > 128 {
                return Err("应用亮度预设需要有效的预设身份".into());
            }
        }
        AutomationAction::SetBrightness(values) => {
            let mut ids = BTreeSet::new();
            if values.is_empty()
                || values.len() > 256
                || values.iter().any(|(id, value)| {
                    id.is_empty()
                        || id.len() > 1024
                        || id.trim() != id
                        || id.chars().any(char::is_control)
                        || *value > 100
                        || !ids.insert(id.to_ascii_lowercase())
                })
            {
                return Err("设置亮度需指定 1–256 个不同的显示器，亮度须为 0–100".into());
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn brightness_targets<'a>(
    rule: &'a AutomationRule,
    presets: &'a [BrightnessPreset],
) -> Option<&'a BTreeMap<String, u32>> {
    match &rule.action {
        AutomationAction::SetBrightness(values) => Some(values),
        AutomationAction::ApplyPreset(id) => presets
            .iter()
            .find(|preset| {
                preset.enabled && !preset.values.is_empty() && preset.id.eq_ignore_ascii_case(id)
            })
            .map(|preset| &preset.values),
        AutomationAction::Sequence(actions) => actions.iter().find_map(|action| match action {
            AutomationAction::SetBrightness(values) => Some(values),
            AutomationAction::ApplyPreset(id) => presets
                .iter()
                .find(|preset| {
                    preset.enabled
                        && !preset.values.is_empty()
                        && preset.id.eq_ignore_ascii_case(id)
                })
                .map(|preset| &preset.values),
            _ => None,
        }),
        _ => None,
    }
}

pub(crate) fn interpolate_targets(
    current: &BTreeMap<String, u32>,
    next: &BTreeMap<String, u32>,
    elapsed: u64,
    span: u64,
) -> BTreeMap<String, u32> {
    debug_assert!(elapsed < span);
    let next: BTreeMap<_, _> = next
        .iter()
        .map(|(id, &level)| (id.to_ascii_lowercase(), level))
        .collect();
    current
        .iter()
        .map(|(id, &level)| {
            let target = next.get(&id.to_ascii_lowercase()).map_or(level, |&next| {
                let weighted = u64::from(level) * (span - elapsed) + u64::from(next) * elapsed;
                ((weighted + span / 2) / span) as u32
            });
            (id.clone(), target)
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum AutomationDecision {
    None,
    Apply {
        rule_id: String,
        action: AutomationAction,
    },
    SkippedManualOverride {
        rule_id: String,
    },
}

pub fn evaluate(
    rules: &[AutomationRule],
    minute: u16,
    weekday: u8,
    now_ms: u64,
    last_manual_ms: Option<u64>,
) -> AutomationDecision {
    select_rule(rules, minute, weekday).map_or(AutomationDecision::None, |selection| {
        selection.value.decision(now_ms, last_manual_ms)
    })
}

pub(crate) fn select_rule(
    rules: &[AutomationRule],
    minute: u16,
    weekday: u8,
) -> Option<Occurrence<&AutomationRule>> {
    let window = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.matches(minute, weekday))
        .min_by(|(left_index, left), (right_index, right)| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left_index.cmp(right_index))
        });
    if let Some((_, rule)) = window {
        let day = if rule.carries_from_previous_day(minute) {
            EventDay::Previous
        } else {
            EventDay::Today
        };
        return Some(Occurrence {
            day,
            minute: rule.start_minute,
            value: rule,
        });
    }
    select_current(
        rules.iter().filter_map(|rule| {
            Some(TimeEvent {
                source: TimeSource::Fixed(rule.fixed_minute()?),
                enabled: rule.enabled,
                weekday_mask: rule.weekday_mask,
                value: rule,
            })
        }),
        minute,
        weekday,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(
        id: &str,
        priority: i32,
        start_minute: u16,
        end_minute: u16,
        weekday_mask: u8,
        action: AutomationAction,
    ) -> AutomationRule {
        AutomationRule {
            id: id.into(),
            enabled: true,
            priority,
            timing: AutomationTiming::Window,
            start_minute,
            end_minute,
            weekday_mask,
            action,
        }
    }

    #[test]
    fn cross_midnight_and_weekday_matching_are_explicit() {
        let night = rule("night", 1, 1380, 360, 0, AutomationAction::SimulatedDark);
        assert!(night.matches(1380, 0));
        assert!(night.matches(120, 6));
        assert!(!night.matches(720, 0));
        let monday = rule("monday", 1, 600, 700, 1, AutomationAction::SimulatedLight);
        assert!(monday.matches(650, 0));
        assert!(!monday.matches(650, 1));
    }

    #[test]
    fn priority_wins_and_manual_override_skips_the_selected_rule() {
        let rules = vec![
            rule("low", 1, 600, 700, 0, AutomationAction::SimulatedLight),
            rule(
                "high",
                5,
                600,
                700,
                0,
                AutomationAction::SetBrightness(BTreeMap::from([("a".into(), 30)])),
            ),
        ];
        assert_eq!(
            evaluate(&rules, 650, 0, 1_000_000, None),
            AutomationDecision::Apply {
                rule_id: "high".into(),
                action: AutomationAction::SetBrightness(BTreeMap::from([("a".into(), 30)])),
            }
        );
        assert_eq!(
            evaluate(&rules, 650, 0, 1_000_000, Some(900_001)),
            AutomationDecision::SkippedManualOverride {
                rule_id: "high".into(),
            }
        );
    }

    #[test]
    fn same_priority_window_order_follows_editor_order() {
        let first = rule("first", 10, 600, 700, 0, AutomationAction::SimulatedLight);
        let second = rule("second", 10, 600, 700, 0, AutomationAction::SimulatedDark);
        let first_wins = evaluate(&[first.clone(), second.clone()], 650, 0, 1_000_000, None);
        let second_wins = evaluate(&[second, first], 650, 0, 1_000_000, None);
        assert!(matches!(
            first_wins,
            AutomationDecision::Apply { rule_id, .. } if rule_id == "first"
        ));
        assert!(matches!(
            second_wins,
            AutomationDecision::Apply { rule_id, .. } if rule_id == "second"
        ));
    }

    fn fixed_time(
        id: &str,
        minute: u16,
        priority: i32,
        action: AutomationAction,
    ) -> AutomationRule {
        AutomationRule {
            timing: AutomationTiming::FixedTime,
            ..rule(id, priority, minute, minute, 0, action)
        }
    }

    #[test]
    fn system_theme_rules_roundtrip_in_all_timing_modes() {
        let action = AutomationAction::SetSystemTheme(SystemTheme::Dark);
        let fixed = fixed_time("evening", 18 * 60, 0, action.clone());
        let rules = vec![
            rule("current", 0, 1020, 1380, 0, action),
            fixed.clone(),
            AutomationRule {
                id: "sunset".into(),
                timing: AutomationTiming::Solar(SolarTiming {
                    event: SolarEvent::Sunset,
                    latitude: 31.2304,
                    longitude: 121.4737,
                    offset_minutes: 5,
                }),
                ..fixed
            },
        ];
        let encoded = serde_json::to_string(&AutomationRulesFile {
            schema_version: RULES_SCHEMA_VERSION,
            rules: rules.clone(),
        })
        .unwrap();
        assert_eq!(decode_rules(&encoded).unwrap(), rules);
        for rule in &rules {
            assert_eq!(
                serde_json::to_value(rule).unwrap()["action"]["set_system_theme"],
                "dark"
            );
            assert!(brightness_targets(rule, &[]).is_none());
        }
    }

    #[test]
    fn runtime_rules_keep_display_and_theme_targets_independent() {
        let mut presets = crate::preset::default_presets();
        let day = presets.iter_mut().find(|p| p.id == "day").unwrap();
        day.values.clear();
        day.uniform_level = None;
        day.system_theme = Some(SystemTheme::Light);
        let night = presets.iter_mut().find(|p| p.id == "night").unwrap();
        night.system_theme = Some(SystemTheme::Dark);
        let mut disabled = night.clone();
        disabled.id = "disabled".into();
        disabled.enabled = false;
        presets.push(disabled);
        let rules = [
            ("startup", "DAY"),
            ("bedtime", "night"),
            ("missing", "missing"),
            ("disabled", "disabled"),
        ]
        .map(|(id, preset)| fixed_time(id, 1080, 0, AutomationAction::ApplyPreset(preset.into())));
        let runtime = runtime_rules(&rules, &presets);
        assert_eq!(runtime.displays, rules[1..]);
        assert_eq!(
            runtime.system_theme,
            [
                AutomationRule {
                    action: AutomationAction::SetSystemTheme(SystemTheme::Light),
                    ..rules[0].clone()
                },
                AutomationRule {
                    action: AutomationAction::SetSystemTheme(SystemTheme::Dark),
                    ..rules[1].clone()
                }
            ]
        );
    }

    #[test]
    fn window_overrides_fixed_times_and_only_fixed_times_carry_after_the_minute() {
        let fixed = fixed_time(
            "breakfast",
            420,
            100,
            AutomationAction::ApplyPreset("day".into()),
        );
        let exact = rule("legacy", 1, 430, 430, 0, AutomationAction::SimulatedLight);
        let mut last = fixed.clone();
        last.id = "later-declared".into();
        last.priority = -1;
        let rules = [fixed, last, exact];
        for (minute, expected) in [(430, "legacy"), (431, "later-declared")] {
            assert!(matches!(
                evaluate(&rules, minute, 0, 1_000_000, None),
                AutomationDecision::Apply { rule_id, .. } if rule_id == expected
            ));
        }
        assert_eq!(
            evaluate(&rules[2..], 431, 0, 1_000_000, None),
            AutomationDecision::None
        );
    }

    #[test]
    fn legacy_json_defaults_to_window_and_fixed_times_validate_and_roundtrip() {
        let legacy = r#"{"schema_version":1,"rules":[{"id":"old","enabled":true,"priority":0,"start_minute":420,"end_minute":420,"weekday_mask":0,"action":"simulated_light"}]}"#;
        let rules = decode_rules(legacy).unwrap();
        assert_eq!(rules[0].timing, AutomationTiming::Window);
        assert!(serde_json::to_value(&rules[0])
            .unwrap()
            .get("timing")
            .is_none());

        let fixed = fixed_time(
            "evening",
            1100,
            0,
            AutomationAction::ApplyPreset("dim".into()),
        );
        let json = serde_json::to_value(&fixed).unwrap();
        assert_eq!(json["timing"], "fixed_time");
        assert_eq!(json["action"]["apply_preset"], "dim");
        assert_eq!(
            serde_json::from_value::<AutomationRule>(json).unwrap(),
            fixed
        );
        fixed.validate().unwrap();
        for invalid in [
            AutomationRule {
                end_minute: 1101,
                ..fixed.clone()
            },
            AutomationRule {
                action: AutomationAction::SimulatedDark,
                ..fixed.clone()
            },
            AutomationRule {
                action: AutomationAction::ApplyPreset(String::new()),
                ..fixed
            },
        ] {
            assert!(invalid.validate().is_err());
        }
    }

    #[test]
    fn invalid_rule_is_rejected_before_evaluation() {
        let invalid = rule("bad", 0, 1440, 10, 0, AutomationAction::SimulatedDark);
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn solar_rule_persists_upstream_event_name_and_validates_coordinates_and_offset() {
        let solar = SolarTiming {
            event: SolarEvent::SunsetStart,
            latitude: 0.0,
            longitude: -179.125,
            offset_minutes: -20,
        };
        let rule = AutomationRule {
            timing: AutomationTiming::Solar(solar),
            ..fixed_time("evening", 0, 0, AutomationAction::ApplyPreset("dim".into()))
        };
        validate_rules(std::slice::from_ref(&rule)).unwrap();
        let file = AutomationRulesFile {
            schema_version: RULES_SCHEMA_VERSION,
            rules: vec![rule.clone()],
        };
        let encoded = serde_json::to_string(&file).unwrap();
        assert_eq!(
            serde_json::to_value(&rule).unwrap()["timing"]["solar"]["event"],
            "sunsetStart"
        );
        assert_eq!(decode_rules(&encoded).unwrap(), std::slice::from_ref(&rule));
        for invalid in [
            SolarTiming {
                latitude: f64::NAN,
                ..solar
            },
            SolarTiming {
                longitude: 180.01,
                ..solar
            },
            SolarTiming {
                offset_minutes: MAX_SOLAR_OFFSET_MINUTES + 1,
                ..solar
            },
        ] {
            assert!(invalid.validate().is_err());
        }
        assert!(AutomationRule {
            action: AutomationAction::SimulatedLight,
            ..rule
        }
        .validate()
        .is_err());
    }

    #[test]
    fn scheduled_physical_power_is_valid_only_for_one_local_minute() {
        for (name, action) in [
            ("physical_off", AutomationAction::PhysicalOff),
            ("physical_on", AutomationAction::PhysicalOn),
        ] {
            let exact = rule(name, 0, 420, 420, 1 << 6, action.clone());
            exact.validate().unwrap();
            assert_eq!(serde_json::to_value(&exact).unwrap()["action"], name);
            assert!(matches!(
                evaluate(std::slice::from_ref(&exact), 420, 6, 800_000, None),
                AutomationDecision::Apply { action: selected, .. } if selected == action
            ));
            for (minute, weekday) in [(419, 6), (421, 6), (420, 0)] {
                assert_eq!(
                    evaluate(std::slice::from_ref(&exact), minute, weekday, 800_000, None),
                    AutomationDecision::None
                );
            }
            let invalid_window = AutomationRule {
                end_minute: 425,
                ..exact.clone()
            };
            assert!(invalid_window.validate().is_err());
            assert!(!invalid_window.matches(421, 6));
            assert!(AutomationRule {
                timing: AutomationTiming::FixedTime,
                ..exact
            }
            .validate()
            .is_err());
        }
    }

    #[test]
    fn default_rules_are_valid_and_have_unique_ids() {
        let rules = default_rules();
        validate_rules(&rules).unwrap();
        assert_eq!(rules.len(), 3);
    }

    #[test]
    fn rules_are_persisted_and_corrupt_files_are_preserved_before_recovery() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-automation-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let created = load_or_recover(&dir).unwrap();
        assert_eq!(created.source, "defaults_created");
        assert!(dir.join(RULES_FILE_NAME).exists());

        let custom = AutomationRulesFile {
            schema_version: RULES_SCHEMA_VERSION,
            rules: vec![AutomationRule {
                id: "custom".into(),
                enabled: true,
                priority: 3,
                timing: AutomationTiming::Window,
                start_minute: 10,
                end_minute: 20,
                weekday_mask: 0,
                action: AutomationAction::SimulatedLight,
            }],
        };
        crate::storage::atomic_json(&dir.join(RULES_FILE_NAME), &custom).unwrap();
        let reloaded = load_or_recover(&dir).unwrap();
        assert_eq!(reloaded.source, "file");
        assert_eq!(reloaded.rules, custom.rules);

        fs::write(dir.join(RULES_FILE_NAME), b"{broken").unwrap();
        let recovered = load_or_recover(&dir).unwrap();
        assert_eq!(recovered.source, "defaults_recovered");
        assert!(recovered
            .recovered_from
            .as_ref()
            .is_some_and(|path| path.exists()));
        assert_eq!(recovered.rules, default_rules());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_rules_roundtrips_and_rejects_duplicate_ids() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-automation-save-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let rules = vec![AutomationRule {
            id: "custom".into(),
            enabled: true,
            priority: 1,
            timing: AutomationTiming::Window,
            start_minute: 60,
            end_minute: 120,
            weekday_mask: 0,
            action: AutomationAction::SimulatedLight,
        }];
        assert_eq!(load_if_present(&dir).unwrap(), None);
        assert!(!dir.exists());
        save_rules(&dir, &rules).unwrap();
        assert_eq!(load_if_present(&dir).unwrap().unwrap().rules, rules);
        let duplicate = vec![rules[0].clone(), rules[0].clone()];
        assert!(save_rules(&dir, &duplicate).is_err());
        let invalid_action = vec![AutomationRule {
            action: AutomationAction::SetBrightness(BTreeMap::from([("sim-external".into(), 101)])),
            ..rules[0].clone()
        }];
        assert!(save_rules(&dir, &invalid_action).is_err());
        assert_eq!(load_if_present(&dir).unwrap().unwrap().rules, rules);
        let _ = fs::remove_dir_all(dir);
    }
}
