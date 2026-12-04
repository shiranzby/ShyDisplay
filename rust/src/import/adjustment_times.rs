use super::{known_aliases, normalized_id, source_integer};
use crate::{
    automation::{AutomationAction, AutomationRule, AutomationTiming, SolarTiming},
    config::brightness_monitor_path,
    solar_time::SolarEvent,
};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImportAdjustmentTime {
    pub source_index: usize,
    pub source: Value,
    pub mapped: Option<AutomationRule>,
    pub reason: Option<String>,
}

struct Scope {
    aliases: BTreeMap<String, String>,
    targets: BTreeMap<String, String>,
    ignored_sources: BTreeSet<String>,
}

fn flagged_keys<'a>(settings: &'a Value, field: &str) -> impl Iterator<Item = String> + 'a {
    settings[field]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, enabled)| enabled.as_bool() == Some(true))
        .map(|(key, _)| normalized_id(key))
}

fn adjustment_scope(
    settings: &Value,
    known: Option<&Value>,
    map: &BTreeMap<String, String>,
) -> Result<Scope, String> {
    let mut known_keys = BTreeSet::new();
    let mut inactive = BTreeSet::new();
    let mut studio = BTreeSet::new();
    let hidden: BTreeSet<_> = flagged_keys(settings, "hideDisplays").collect();
    let mut ignored_sources = hidden.clone();
    for (key, display) in known.into_iter().filter_map(Value::as_object).flatten() {
        let forms: Vec<_> = known_aliases(key, display).collect();
        known_keys.extend(forms.iter().cloned());
        let is_inactive = display["type"].as_str() == Some("none")
            || forms.iter().any(|form| hidden.contains(form));
        if is_inactive {
            ignored_sources.extend(forms.iter().cloned());
        }
        let source = normalized_id(display["id"].as_str().unwrap_or(key));
        let Some(target) = map.get(&source) else {
            continue;
        };
        let identity = target.to_ascii_lowercase();
        if is_inactive {
            inactive.insert(identity);
        } else if display["type"].as_str() == Some("studio-display") {
            studio.insert(identity);
        }
    }
    for key in hidden {
        if let Some(target) = map.get(&key) {
            inactive.insert(target.to_ascii_lowercase());
        } else if !known_keys.contains(&key) {
            return Err(format!(
                "隐藏显示器尚未确认：{key}。请提供原版已知显示器文件或显式映射"
            ));
        }
    }

    let mut targets = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for target in map.values() {
        let identity = target.to_ascii_lowercase();
        if inactive.contains(&identity) {
            continue;
        }
        if studio.contains(&identity) {
            return Err(format!(
                "Apple Studio Display 的 USB 调光尚不可导入：{target}"
            ));
        }
        let path = brightness_monitor_path(target)
            .ok_or_else(|| format!("定时调光目标需提供 DDC/CI 或 WMI 的完整身份：{target}"))?
            .to_ascii_lowercase();
        if paths
            .insert(path, identity.clone())
            .is_some_and(|previous| previous != identity)
        {
            return Err(format!("同一显示器的调光通道需明确为一个：{target}"));
        }
        targets.entry(identity).or_insert_with(|| target.clone());
    }
    if targets.is_empty() {
        return Err("定时调光缺少已确认的显示器范围".into());
    }
    Ok(Scope {
        aliases: map.clone(),
        targets,
        ignored_sources,
    })
}

fn minute(entry: &Value) -> Result<u16, String> {
    let valid = |hour, minute| (0..=23).contains(&hour) && (0..=59).contains(&minute);
    let parts = if let Some(time) = entry["time"].as_str().filter(|time| !time.is_empty()) {
        time.split_once(':').and_then(|(hour, minute)| {
            Some((
                hour.trim().parse::<i64>().ok()?,
                minute.trim().parse::<i64>().ok()?,
            ))
        })
    } else if entry["time"].is_null() || entry["time"].as_str() == Some("") {
        // Before v1.15 the source stored a 12-hour clock in separate fields.
        let hour = source_integer(&entry["hour"]).filter(|hour| (1..=12).contains(hour));
        let am_pm = entry["am"].as_str();
        let period = match am_pm {
            Some(value) if value.eq_ignore_ascii_case("am") => Some(0),
            Some(value) if value.eq_ignore_ascii_case("pm") => Some(12),
            _ => None,
        };
        hour.zip(period)
            .zip(source_integer(&entry["minute"]))
            .map(|((hour, period), minute)| (hour % 12 + period, minute))
    } else {
        None
    };
    parts
        .filter(|&(hour, minute)| valid(hour, minute))
        .map(|(hour, minute)| (hour * 60 + minute) as u16)
        .ok_or_else(|| "时刻无效，请检查时分和 AM/PM".into())
}

fn timing(settings: &Value, entry: &Value) -> Result<(AutomationTiming, u16), String> {
    match entry.get("useSunCalc") {
        None | Some(Value::Null | Value::Bool(false)) => {
            return minute(entry).map(|minute| (AutomationTiming::FixedTime, minute));
        }
        Some(Value::Bool(true)) => {}
        _ => return Err("日照开关不是布尔值".into()),
    }
    let coordinate = |key: &str| {
        let value = &settings[key];
        value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())
    };
    let event = entry
        .get("sunCalc")
        .filter(|value| !value.is_null())
        .map(|value| serde_json::from_value::<SolarEvent>(value.clone()))
        .transpose()
        .map_err(|_| "无法识别日照事件")?
        .unwrap_or(SolarEvent::SolarNoon);
    let solar = SolarTiming {
        event,
        latitude: coordinate("adjustmentTimeLatitude").ok_or("日照规则缺少有效纬度")?,
        longitude: coordinate("adjustmentTimeLongitude").ok_or("日照规则缺少有效经度")?,
        offset_minutes: 0,
    };
    solar.validate()?;
    Ok((AutomationTiming::Solar(solar), 0))
}

fn brightness(
    settings: &Value,
    entry: &Value,
    scope: &Scope,
) -> Result<BTreeMap<String, u32>, String> {
    let default = source_integer(&entry["brightness"])
        .filter(|value| (0..=100).contains(value))
        .ok_or("全局亮度须为 0 到 100")?;
    let mut overrides = BTreeMap::new();
    if settings["adjustmentTimeIndividualDisplays"].as_bool() == Some(true) {
        if let Some(monitors) = entry["monitors"].as_object() {
            for (source, value) in monitors {
                let key = normalized_id(source);
                if scope.ignored_sources.contains(&key) {
                    continue;
                }
                let percent = source_integer(value)
                    .filter(|&value| value <= 100)
                    .ok_or_else(|| format!("显示器亮度值无效：{source}"))?;
                if percent < 0 {
                    continue;
                }
                let target = scope
                    .aliases
                    .get(&key)
                    .ok_or_else(|| format!("单屏亮度显示器尚未映射：{source}"))?
                    .to_ascii_lowercase();
                if scope.targets.contains_key(&target)
                    && overrides
                        .insert(target, percent)
                        .is_some_and(|previous| previous != percent)
                {
                    return Err(format!("同一显示器的亮度覆盖值冲突：{source}"));
                }
            }
        } else if !entry["monitors"].is_null() {
            return Err("单屏定时亮度须为设备身份到亮度的映射".into());
        }
    }
    Ok(scope
        .targets
        .iter()
        .map(|(identity, target)| {
            let value = overrides.get(identity).copied().unwrap_or(default);
            (target.clone(), value as u32)
        })
        .collect())
}

pub(super) fn preview(
    settings: &Value,
    known: Option<&Value>,
    map: &BTreeMap<String, String>,
) -> Result<Vec<ImportAdjustmentTime>, String> {
    let Some(entries) = settings.get("adjustmentTimes") else {
        return Ok(Vec::new());
    };
    let entries = entries
        .as_array()
        .ok_or("Twinkle Tray 定时调光列表不是数组")?;
    if entries.len() > 256 {
        return Err("定时调光最多可导入 256 条规则".into());
    }
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let scope = adjustment_scope(settings, known, map);
    Ok(entries
        .iter()
        .enumerate()
        .map(|(source_index, entry)| {
            let rule = (|| {
                if !entry.is_object() {
                    return Err("定时项不是对象".into());
                }
                let (timing, minute) = timing(settings, entry)?;
                let scope = scope.as_ref().map_err(Clone::clone)?;
                let rule = AutomationRule {
                    id: format!("twinkle-time-{}", source_index + 1),
                    enabled: true,
                    priority: 0,
                    timing,
                    start_minute: minute,
                    end_minute: minute,
                    weekday_mask: 0,
                    action: AutomationAction::SetBrightness(brightness(settings, entry, scope)?),
                };
                rule.validate()?;
                Ok(rule)
            })();
            let (mapped, reason) = match rule {
                Ok(rule) => (Some(rule), None),
                Err(reason) => (None, Some(reason)),
            };
            ImportAdjustmentTime {
                source_index,
                source: entry.clone(),
                mapped,
                reason,
            }
        })
        .collect())
}
