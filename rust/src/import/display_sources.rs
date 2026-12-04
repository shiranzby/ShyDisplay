use super::{
    normalized_id, object_string, object_u32, source_integer, source_model, ImportAutomation,
    ImportDisplay,
};
use crate::{
    brightness::{CalibrationCurve, CalibrationPoint},
    config::{brightness_monitor_path, valid_display_id},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const SKIP_REAPPLY_SETTING: &str = "userSkipReapply";
// Twinkle Tray v1.17.2, src/monitor-rules.json.
const DEFAULT_SKIP_REAPPLY_MODEL: &str = "DEL41D9";

struct Sources<'a> {
    aliases: &'a BTreeMap<String, Option<String>>,
    bindings: &'a BTreeMap<String, String>,
    skipped: &'a mut Vec<String>,
    rows: BTreeMap<String, ImportDisplay>,
}

impl Sources<'_> {
    fn row(&mut self, id: &str, field: Option<&str>) -> Option<&mut ImportDisplay> {
        let normalized = normalized_id(id);
        let identity = match self.aliases.get(&normalized) {
            Some(Some(identity)) => identity.clone(),
            None if self.bindings.contains_key(&normalized)
                || precise_identity(id, &normalized) =>
            {
                normalized
            }
            _ => {
                if let Some(field) = field {
                    self.skipped
                        .push(format!("{field} 的显示器身份无法唯一识别：{id}"));
                }
                return None;
            }
        };
        let mapped_device_id = self.bindings.get(&identity).cloned();
        Some(self.rows.entry(identity).or_insert_with(|| {
            ImportDisplay {
                source_id: id.to_owned(),
                name: None,
                last_brightness: None,
                status: if mapped_device_id.is_some() {
                    "mapped"
                } else {
                    "needs_confirmation"
                }
                .into(),
                mapped_device_id,
                custom_name: None,
                order: None,
                hide_from_tray: false,
                hide_from_tray_specified: false,
                calibration: None,
                skip_auto_reapply: false,
                sdr_as_main_slider: None,
            }
        }))
    }

    fn preference<T: Eq>(
        &mut self,
        source: &str,
        field: &str,
        value: Option<T>,
        get: impl FnOnce(&mut ImportDisplay) -> &mut Option<T>,
    ) {
        let Some(value) = value else {
            self.skipped.push(format!("{field} 的值无效：{source}"));
            return;
        };
        if let Some(row) = self.row(source, Some(field)) {
            let slot = get(row);
            if slot.as_ref().is_some_and(|previous| previous != &value) {
                self.skipped
                    .push(format!("同一来源显示器的{field}冲突：{source}"));
            } else {
                *slot = Some(value);
            }
        }
    }

    fn restore_exclusions(
        &mut self,
        settings: &Value,
        known: Option<&Value>,
        automation: &mut ImportAutomation,
    ) {
        let mut keep_original = false;
        let requested = match settings.get(SKIP_REAPPLY_SETTING).map(skip_reapply_models) {
            Some(Some(models)) => models,
            Some(None) => {
                self.skipped
                    .push("自动亮度排除 userSkipReapply 必须为有效型号的数组".into());
                keep_original = true;
                BTreeSet::new()
            }
            None => BTreeSet::new(),
        };
        let mut unmatched = requested.clone();
        for (key, display) in known.and_then(Value::as_object).into_iter().flatten() {
            let id = display["id"].as_str().unwrap_or(key);
            let Some(model) = source_model(Some(display), id) else {
                continue;
            };
            let user_rule = requested.contains(model);
            if !user_rule && model != DEFAULT_SKIP_REAPPLY_MODEL {
                continue;
            }
            unmatched.remove(model);
            if !precise_identity(id, &normalized_id(id)) {
                self.skipped.push(format!(
                    "自动亮度排除的原版显示器缺少完整身份：{model}（{id}）"
                ));
                keep_original |= user_rule;
                continue;
            }
            if let Some(row) = self.row(id, Some("自动亮度排除")) {
                row.skip_auto_reapply = true;
            } else {
                keep_original |= user_rule;
            }
        }
        keep_original |= !unmatched.is_empty();
        for model in unmatched {
            self.skipped.push(format!(
                "自动亮度排除型号 {model} 未匹配到已知显示器，请检查 known-displays.json"
            ));
        }
        if keep_original {
            automation.preserve(settings, &[SKIP_REAPPLY_SETTING]);
        }
    }
}

fn skip_reapply_models(value: &Value) -> Option<BTreeSet<&str>> {
    value
        .as_array()?
        .iter()
        .map(|entry| {
            let model = entry.as_str()?;
            (!model.is_empty() && model.trim() == model && !model.chars().any(char::is_control))
                .then_some(model)
        })
        .collect()
}

fn precise_identity(raw: &str, normalized: &str) -> bool {
    raw.trim() == raw
        && raw.len() <= 1024
        && !raw.chars().any(char::is_control)
        && valid_display_id(&format!(
            r"\\?\{normalized}#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}"
        ))
}

fn object<'a>(value: &'a Value, field: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    value[field].as_object().into_iter().flatten()
}

fn list<'a>(value: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    value[field].as_array().into_iter().flatten()
}

fn curve(points: &[Value]) -> Option<CalibrationCurve> {
    let coordinate = |value: &Value| {
        value
            .as_f64()
            .filter(|value| (0.0..=100.0).contains(value))
            .map(|value| value.round() as u32)
    };
    let points = points
        .iter()
        .map(|point| {
            Some(CalibrationPoint {
                input: coordinate(&point["input"])?,
                output: coordinate(&point["output"])?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    CalibrationCurve::new(points).ok()
}

pub(super) fn preview(
    settings: &Value,
    known: Option<&Value>,
    aliases: &BTreeMap<String, Option<String>>,
    bindings: &BTreeMap<String, String>,
    skipped: &mut Vec<String>,
    automation: &mut ImportAutomation,
) -> Vec<ImportDisplay> {
    let mut sources = Sources {
        aliases,
        bindings,
        skipped,
        rows: BTreeMap::new(),
    };
    for (key, value) in known.and_then(Value::as_object).into_iter().flatten() {
        let Some(item) = value.as_object() else {
            sources.skipped.push(format!("显示器 {key} 不是对象"));
            continue;
        };
        let id = value["id"].as_str().unwrap_or(key);
        if let Some(row) = sources.row(id, Some("已知显示器")) {
            row.name = row.name.take().or_else(|| object_string(item, "name"));
            row.last_brightness = row
                .last_brightness
                .or_else(|| object_u32(item, "brightness"))
                .or_else(|| object_u32(item, "brightnessRaw"));
        }
    }

    for (id, name) in object(settings, "names") {
        let valid_name = name
            .as_str()
            .map(str::trim)
            .filter(|text| {
                !text.is_empty()
                    && text.chars().count() <= 64
                    && !text.chars().any(char::is_control)
            })
            .map(str::to_owned);
        sources.preference(id, "名称", valid_name, |row| &mut row.custom_name);
    }
    let zero_based = list(settings, "order").any(|item| item["order"].as_u64() == Some(0));
    for item in list(settings, "order") {
        if let Some(id) = item["id"].as_str() {
            let order = item["order"]
                .as_u64()
                .and_then(|order| order.checked_add(u64::from(zero_based)))
                .filter(|value| (1..=256).contains(value))
                .map(|value| value as u16);
            sources.preference(id, "排序", order, |row| &mut row.order);
        }
    }
    for (id, hidden) in object(settings, "hideDisplays") {
        let Some(hidden) = hidden.as_bool() else {
            sources.skipped.push(format!("托盘可见性的值无效：{id}"));
            continue;
        };
        if let Some(row) = sources.row(id, Some("托盘可见性")) {
            if row.hide_from_tray_specified && row.hide_from_tray != hidden {
                sources
                    .skipped
                    .push(format!("同一来源显示器的托盘可见性冲突：{id}"));
            } else {
                row.hide_from_tray_specified = true;
                row.hide_from_tray = hidden;
            }
        }
    }
    if let Some(value) = settings.get("sdrAsMainSliderDisplays") {
        if let Some(displays) = value.as_object() {
            for (id, enabled) in displays {
                sources.preference(id, "SDR 主亮度设置", enabled.as_bool(), |row| {
                    &mut row.sdr_as_main_slider
                });
            }
        } else {
            sources
                .skipped
                .push("SDR 主亮度设置 sdrAsMainSliderDisplays 须为逐屏布尔值映射".into());
        }
    }
    for (id, remap) in object(settings, "remaps") {
        let Some(points) = remap.get("calibration") else {
            continue;
        };
        if !points.as_array().is_some_and(Vec::is_empty) {
            sources.preference(
                id,
                "亮度校准",
                points.as_array().and_then(|points| curve(points)),
                |row| &mut row.calibration,
            );
        }
    }
    for profile in list(settings, "profiles") {
        for (id, _) in object(profile, "monitors") {
            sources.row(id, None);
        }
    }
    for hotkey in list(settings, "hotkeys").filter(|hotkey| {
        hotkey["accelerator"]
            .as_str()
            .is_some_and(|key| !key.is_empty())
    }) {
        for action in list(hotkey, "actions").filter(|action| {
            let target = action["target"].as_str();
            let supported_target = target.is_some_and(|target| {
                target.eq_ignore_ascii_case("brightness")
                    || matches!(
                        crate::vcp::VcpProperty::from_twinkle_target(target),
                        Some(
                            crate::vcp::VcpProperty::Contrast
                                | crate::vcp::VcpProperty::Volume
                                | crate::vcp::VcpProperty::SdrWhiteLevel
                        )
                    )
            });
            supported_target && action["allMonitors"] != true
        }) {
            for (id, _) in object(action, "monitors").filter(|(_, value)| *value == true) {
                sources.row(id, None);
            }
        }
    }
    if settings["adjustmentTimeIndividualDisplays"] == true {
        for time in list(settings, "adjustmentTimes") {
            for (id, _) in object(time, "monitors")
                .filter(|(_, value)| source_integer(value).is_some_and(|value| value >= 0))
            {
                sources.row(id, None);
            }
        }
    }
    sources.restore_exclusions(settings, known, automation);
    for row in sources.rows.values() {
        if row.mapped_device_id.is_none() && row.has_preferences() {
            sources
                .skipped
                .push(format!("显示器设置未映射：{}", row.source_id));
        } else if row.has_preferences()
            && row
                .mapped_device_id
                .as_deref()
                .and_then(brightness_monitor_path)
                .is_none()
        {
            sources.skipped.push(format!(
                "显示器设置需要完整的目标显示器身份：{}",
                row.source_id
            ));
        }
    }
    sources.rows.into_values().collect()
}
