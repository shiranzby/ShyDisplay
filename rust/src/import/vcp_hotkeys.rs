use super::{known_aliases, normalized_id, source_integer, source_model};
use crate::{
    config::{brightness_monitor_path, valid_display_id, Hotkey, VcpHotkey},
    vcp::{VcpAdjustment, VcpProperty},
};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn binding(
    settings: &Value,
    known: Option<&Value>,
    action: &Value,
    bindings: &BTreeMap<String, String>,
    key: Hotkey,
    property: VcpProperty,
) -> Result<VcpHotkey, String> {
    let adjustment = match action["type"].as_str() {
        Some("set") => VcpAdjustment::SetRaw(
            source_integer(&action["value"])
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| *value <= u32::from(u16::MAX))
                .ok_or("高级属性固定原始值须为 0–65535")?,
        ),
        Some("offset") => {
            let delta = source_integer(&action["value"])
                .and_then(|value| i32::try_from(value).ok())
                .filter(|value| *value != 0 && value.unsigned_abs() <= u32::from(u16::MAX))
                .ok_or("高级属性原始偏移须为 -65535–65535 且不能为 0")?;
            VcpAdjustment::OffsetRaw(delta)
        }
        _ => return Err("高级属性热键暂只支持固定值或偏移动作".into()),
    };
    if action
        .get("allMonitors")
        .is_some_and(|value| value.as_bool() != Some(false))
        || (settings["linkedLevelsActive"] == true && settings["hotkeysBreakLinkedLevels"] == false)
    {
        return Err("高级属性热键必须明确选择一台显示器，请核对全部显示器和联动设置".into());
    }
    let monitors = action["monitors"]
        .as_object()
        .ok_or("高级属性热键必须明确选择一台显示器")?;
    let mut selected = monitors
        .iter()
        .filter(|(_, enabled)| enabled.as_bool() != Some(false));
    let (source, enabled) = selected
        .next()
        .ok_or("高级属性热键必须明确选择一台显示器")?;
    if enabled.as_bool() != Some(true) || selected.next().is_some() {
        return Err("高级属性热键必须明确选择一台显示器".into());
    }
    let selected_id = normalized_id(source);
    let target = bindings
        .get(&selected_id)
        .ok_or("高级属性热键的显示器尚未映射")?;
    let device_id = target
        .split_once(':')
        .filter(|(prefix, path)| prefix.eq_ignore_ascii_case("ddc") && valid_display_id(path))
        .map(|(_, path)| path)
        .ok_or("高级属性热键需要绑定完整身份的外接 DDC/CI 设备")?;

    let original = known
        .and_then(Value::as_object)
        .and_then(|displays| {
            displays.iter().find(|(key, display)| {
                known_aliases(key, display).any(|alias| alias == selected_id)
            })
        })
        .map(|(_, display)| display);
    if original
        .and_then(|display| display["type"].as_str())
        .is_some_and(|kind| kind != "ddcci")
    {
        return Err("原版选中的显示器未使用 DDC/CI 属性写入".into());
    }
    let original_id = original
        .and_then(|display| display["id"].as_str())
        .unwrap_or(source);
    let original_identity = normalized_id(original_id);
    let instance = original_identity.split('#').nth(2);
    let original_key = original
        .and_then(|display| display["key"].as_str())
        .map(normalized_id);
    if settings["hideDisplays"].as_object().is_some_and(|entries| {
        entries.iter().any(|(id, hidden)| {
            let id = normalized_id(id);
            *hidden == true
                && (id == selected_id
                    || id == original_identity
                    || instance == Some(id.as_str())
                    || original_key.as_deref() == Some(id.as_str()))
        })
    }) {
        return Err("原版热键跳过该隐藏显示器，请先核对范围".into());
    }
    let model = source_model(original, original_id);
    let code = format!("0x{:02X}", property.code().ok_or("高级属性缺少 VCP 编号")?);
    for range in settings["monitorFeaturesSettings"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, _)| model.is_none_or(|model| model.eq_ignore_ascii_case(id)))
        .filter_map(|(_, settings)| settings.get(code.as_str()))
    {
        if model.is_none() {
            return Err("无法确定原版显示器的 VCP 量程，请补充已知显示器文件".into());
        }
        if source_integer(&range["min"]) != Some(0)
            || source_integer(&range["max"]) != Some(100)
            || matches!(adjustment, VcpAdjustment::SetRaw(value) if value > 100)
        {
            return Err("原版的 VCP 范围会改变写入值，请核对原始值后手动设置".into());
        }
    }
    Ok(VcpHotkey {
        key,
        device_id: device_id.to_ascii_lowercase(),
        property,
        adjustment,
    })
}

pub(super) fn sdr_binding(
    settings: &Value,
    known: Option<&Value>,
    action: &Value,
    bindings: &BTreeMap<String, String>,
    key: Hotkey,
) -> Result<VcpHotkey, String> {
    let value = source_integer(&action["value"]).ok_or("SDR 白级热键值无效")?;
    let adjustment = match action["type"].as_str() {
        Some("set") if (0..=100).contains(&value) => VcpAdjustment::SetRaw((80 + value * 4) as u32),
        Some("offset") if (-100..=100).contains(&value) && value != 0 => {
            VcpAdjustment::OffsetRaw((value * 4) as i32)
        }
        Some("set") => return Err("SDR 白级固定值须为 0–100".into()),
        Some("offset") => return Err("SDR 白级偏移须为 -100 到 100 且不能为 0".into()),
        _ => return Err("SDR 白级热键暂只支持固定值或偏移动作".into()),
    };
    if action
        .get("allMonitors")
        .is_some_and(|value| value.as_bool() != Some(false))
        || (settings["linkedLevelsActive"] == true && settings["hotkeysBreakLinkedLevels"] == false)
    {
        return Err("SDR 白级热键必须明确选择一台显示器，请核对全部显示器和联动设置".into());
    }
    let monitors = action["monitors"]
        .as_object()
        .ok_or("SDR 白级热键必须明确选择一台显示器")?;
    let mut selected = monitors
        .iter()
        .filter(|(_, enabled)| enabled.as_bool() != Some(false));
    let (source, enabled) = selected
        .next()
        .ok_or("SDR 白级热键必须明确选择一台显示器")?;
    if enabled.as_bool() != Some(true) || selected.next().is_some() {
        return Err("SDR 白级热键必须明确选择一台显示器".into());
    }
    let selected_id = normalized_id(source);
    let target = bindings
        .get(&selected_id)
        .ok_or("SDR 白级热键的显示器尚未映射")?;
    let path = brightness_monitor_path(target).ok_or("SDR 白级热键需要绑定完整的目标显示器身份")?;
    let original = known
        .and_then(Value::as_object)
        .and_then(|displays| {
            displays.iter().find(|(key, display)| {
                known_aliases(key, display).any(|alias| alias == selected_id)
            })
        })
        .map(|(_, display)| display);
    if original
        .and_then(|display| display["type"].as_str())
        .is_some_and(|kind| matches!(kind, "none" | "studio-display"))
    {
        return Err("原版选中的显示器不支持 SDR 白级热键".into());
    }
    let original_id = original
        .and_then(|display| display["id"].as_str())
        .unwrap_or(source);
    let original_identity = normalized_id(original_id);
    let instance = original_identity.split('#').nth(2);
    let original_key = original
        .and_then(|display| display["key"].as_str())
        .map(normalized_id);
    if settings["hideDisplays"].as_object().is_some_and(|entries| {
        entries.iter().any(|(id, hidden)| {
            let id = normalized_id(id);
            *hidden == true
                && (id == selected_id
                    || id == original_identity
                    || instance == Some(id.as_str())
                    || original_key.as_deref() == Some(id.as_str()))
        })
    }) {
        return Err("原版热键跳过该隐藏显示器，请先核对范围".into());
    }
    Ok(VcpHotkey {
        key,
        device_id: format!("hdr:{}", path.to_ascii_lowercase()),
        property: VcpProperty::SdrWhiteLevel,
        adjustment,
    })
}
