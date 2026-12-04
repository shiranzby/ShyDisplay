use serde::{Deserialize, Serialize};

pub const fn is_custom_vcp_code(code: u8) -> bool {
    // Some LG displays use 0xF4 as an alternate input selector.
    matches!(code, 0xE0..=0xFF) && code != 0xF4
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VcpProperty {
    Contrast,
    Volume,
    PowerState,
    InputSource,
    SdrWhiteLevel,
    Custom(u8),
}

impl VcpProperty {
    pub const fn from_code(code: u8) -> Self {
        match code {
            0x12 => Self::Contrast,
            0x60 => Self::InputSource,
            0x62 => Self::Volume,
            0xD6 => Self::PowerState,
            value => Self::Custom(value),
        }
    }

    pub fn from_twinkle_target(target: &str) -> Option<Self> {
        match target.trim().to_ascii_lowercase().as_str() {
            "contrast" => Some(Self::Contrast),
            "volume" => Some(Self::Volume),
            "powerstate" | "power_state" | "power" => Some(Self::PowerState),
            "sdr" | "sdrlevel" | "sdr_level" => Some(Self::SdrWhiteLevel),
            value => value
                .strip_prefix("0x")
                .and_then(|value| u8::from_str_radix(value, 16).ok())
                .or_else(|| value.parse::<u8>().ok())
                .map(Self::from_code),
        }
    }

    pub const fn code(self) -> Option<u8> {
        match self {
            Self::Contrast => Some(0x12),
            Self::Volume => Some(0x62),
            Self::PowerState => Some(0xD6),
            Self::InputSource => Some(0x60),
            Self::SdrWhiteLevel => None,
            Self::Custom(code) => Some(code),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Contrast => "对比度",
            Self::Volume => "音量",
            Self::PowerState => "电源状态",
            Self::InputSource => "输入源",
            Self::SdrWhiteLevel => "HDR/SDR 白级",
            Self::Custom(_) => "自定义 VCP",
        }
    }

    pub const fn requires_capability(self) -> bool {
        !matches!(self, Self::SdrWhiteLevel)
    }

    pub fn validate_value(self, value: i32) -> Result<u32, String> {
        if value < 0 {
            return Err(format!("{}值不能小于 0", self.label()));
        }
        let value = value as u32;
        match self {
            Self::PowerState => {
                if matches!(value, 1 | 2 | 4 | 5) {
                    Ok(value)
                } else {
                    Err("电源状态 VCP 值只允许 1、2、4、5".into())
                }
            }
            Self::InputSource => {
                if value <= 255 {
                    Ok(value)
                } else {
                    Err("输入源 VCP 值超出范围".into())
                }
            }
            Self::Custom(_) => {
                if value <= u32::from(u16::MAX) {
                    Ok(value)
                } else {
                    Err(format!("{}值须为 0–65535", self.label()))
                }
            }
            _ => {
                if value <= 100 {
                    Ok(value)
                } else {
                    Err(format!("{}值须为 0–100", self.label()))
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AdvertisedVcp {
    pub code: u8,
    pub values: Option<Vec<u8>>,
}

impl AdvertisedVcp {
    pub fn is_custom_candidate(&self) -> bool {
        is_custom_vcp_code(self.code) && self.values.is_none()
    }

    pub fn validate_write(&self, reading: &VcpReading, value: u32) -> Result<(), String> {
        let property = VcpProperty::from_code(self.code);
        property.write_code()?;
        validate_reading(property, self, reading, value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VcpReadback {
    pub code: u8,
    pub value: Result<VcpReading, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VcpReading {
    pub current: u32,
    pub maximum: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VcpReport {
    pub advertised: Vec<AdvertisedVcp>,
    pub readbacks: Vec<VcpReadback>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcpCommand {
    pub device_id: String,
    pub property: VcpProperty,
    pub value: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_current: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_maximum: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VcpAdjustment {
    SetRaw(u32),
    OffsetRaw(i32),
}

impl VcpAdjustment {
    pub fn validate(self) -> Result<(), String> {
        match self {
            Self::SetRaw(value) if value > u32::from(u16::MAX) => {
                Err("VCP 固定原始值须为 0–65535".into())
            }
            Self::OffsetRaw(delta) if delta.unsigned_abs() > u32::from(u16::MAX) => {
                Err("VCP 原始值步长须为 -65535–65535".into())
            }
            _ => Ok(()),
        }
    }

    fn target(self, before: &VcpReading) -> Result<u32, String> {
        match self {
            Self::SetRaw(value) => Ok(value),
            Self::OffsetRaw(delta) => {
                let maximum = before.maximum.ok_or("VCP 缺少有效的连续范围")?;
                let target = i64::from(before.current) + i64::from(delta);
                Ok(target.clamp(0, i64::from(maximum)) as u32)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcpAdjustmentCommand {
    pub device_id: String,
    pub property: VcpProperty,
    pub adjustment: VcpAdjustment,
}

struct VcpWrite<'a> {
    device_id: &'a str,
    property: VcpProperty,
    adjustment: VcpAdjustment,
    expected_current: Option<u32>,
    expected_maximum: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcpRecovery {
    pub device_id: String,
    pub property: VcpProperty,
    pub original: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<u32>,
}

impl VcpRecovery {
    pub fn validate(&self) -> Result<(), String> {
        validate_device_id(&self.device_id)?;
        self.property.write_code()?;
        self.property.validate_raw_value(self.original)?;
        if matches!(self.property, VcpProperty::Custom(_))
            && !self.maximum.is_some_and(|maximum| {
                (1..=u32::from(u16::MAX)).contains(&maximum) && self.original <= maximum
            })
        {
            return Err("自定义 VCP 恢复记录缺少有效的原始量程".into());
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct VcpConfirmation {
    pub previous: u32,
    pub confirmed: u32,
    pub maximum: Option<u32>,
    pub sent: bool,
}

pub trait VcpBackend {
    fn read(&mut self, device_id: &str, code: u8) -> Result<VcpReading, String>;
    fn write(&mut self, device_id: &str, code: u8, value: u32) -> Result<(), String>;
    /// Write during recovery when the monitor's current reading may have been
    /// left outside its advertised range/set; defaults to `write`.
    fn write_recovery(&mut self, device_id: &str, code: u8, value: u32) -> Result<(), String> {
        self.write(device_id, code, value)
    }
    /// Read back after writing a VCP value. Hardware backends may poll briefly
    /// to satisfy MCCS settle time; mocks default to a single direct `read`.
    fn read_after_write(
        &mut self,
        device_id: &str,
        code: u8,
        _expected: u32,
        _is_current: &dyn Fn() -> bool,
    ) -> Result<VcpReading, String> {
        self.read(device_id, code)
    }
}

pub fn apply_vcp<B: VcpBackend + ?Sized>(
    backend: &mut B,
    bound_id: &str,
    report: &VcpReport,
    command: &VcpCommand,
    pending: &mut Option<VcpRecovery>,
    persist: impl FnMut(Option<&VcpRecovery>) -> Result<(), String>,
    is_current: impl Fn() -> bool,
) -> Result<VcpConfirmation, String> {
    if pending.is_some() {
        return Err("请先恢复上一次未确认的 VCP 操作".into());
    }
    if command.property == VcpProperty::InputSource && command.expected_current.is_none() {
        return Err("切换输入源前请确认当前输入源".into());
    }
    if matches!(command.property, VcpProperty::Custom(_))
        && (command.expected_current.is_none() || command.expected_maximum.is_none())
    {
        return Err("写入自定义 VCP 前请确认当前值和量程".into());
    }
    transact_vcp(
        backend,
        (bound_id, report),
        VcpWrite {
            device_id: &command.device_id,
            property: command.property,
            adjustment: VcpAdjustment::SetRaw(command.value),
            expected_current: command.expected_current,
            expected_maximum: command.expected_maximum,
        },
        pending,
        persist,
        is_current,
    )
}

pub fn apply_vcp_adjustment<B: VcpBackend + ?Sized>(
    backend: &mut B,
    bound_id: &str,
    report: &VcpReport,
    command: &VcpAdjustmentCommand,
    pending: &mut Option<VcpRecovery>,
    persist: impl FnMut(Option<&VcpRecovery>) -> Result<(), String>,
    is_current: impl Fn() -> bool,
) -> Result<VcpConfirmation, String> {
    if pending.is_some() {
        return Err("请先恢复上一次未确认的 VCP 操作".into());
    }
    if !matches!(
        command.property,
        VcpProperty::Contrast | VcpProperty::Volume
    ) {
        return Err("VCP 调整只支持对比度和显示器音量".into());
    }
    command.adjustment.validate()?;
    transact_vcp(
        backend,
        (bound_id, report),
        VcpWrite {
            device_id: &command.device_id,
            property: command.property,
            adjustment: command.adjustment,
            expected_current: None,
            expected_maximum: None,
        },
        pending,
        persist,
        is_current,
    )
}

pub fn recover_vcp<B: VcpBackend + ?Sized>(
    backend: &mut B,
    bound_id: &str,
    report: &VcpReport,
    pending: &mut Option<VcpRecovery>,
    persist: impl FnMut(Option<&VcpRecovery>) -> Result<(), String>,
    is_current: impl Fn() -> bool,
) -> Result<VcpConfirmation, String> {
    let record = pending.as_ref().ok_or("没有待恢复的 VCP 记录")?;
    record.validate()?;
    let device_id = record.device_id.clone();
    let command = VcpWrite {
        device_id: &device_id,
        property: record.property,
        adjustment: VcpAdjustment::SetRaw(record.original),
        expected_current: None,
        expected_maximum: record.maximum,
    };
    transact_vcp(
        backend,
        (bound_id, report),
        command,
        pending,
        persist,
        is_current,
    )
}

fn validate_device_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 1024 || id.trim() != id || id.chars().any(char::is_control) {
        return Err("VCP 设备身份无效".into());
    }
    Ok(())
}

impl VcpProperty {
    fn write_code(self) -> Result<u8, String> {
        let code = self.code().ok_or("SDR 白级使用独立的显示接口")?;
        if self != Self::from_code(code)
            || (matches!(self, Self::Custom(_)) && !is_custom_vcp_code(code))
        {
            return Err("此 VCP 代码不能通过自定义属性写入".into());
        }
        Ok(code)
    }

    fn validate_raw_value(self, value: u32) -> Result<(), String> {
        if value > u32::from(u16::MAX)
            || matches!(self, Self::PowerState) && !matches!(value, 1 | 2 | 4 | 5)
            || matches!(self, Self::InputSource) && value > u32::from(u8::MAX)
        {
            return Err(format!("{}的原始值无效：{value}", self.label()));
        }
        Ok(())
    }
}

fn validate_reading(
    property: VcpProperty,
    feature: &AdvertisedVcp,
    reading: &VcpReading,
    value: u32,
) -> Result<(), String> {
    property.validate_raw_value(value)?;
    let allowed = match (property, &feature.values) {
        (VcpProperty::InputSource | VcpProperty::PowerState, Some(values)) => values
            .iter()
            .any(|&advertised| u32::from(advertised) == value),
        (VcpProperty::Contrast | VcpProperty::Volume, None) | (VcpProperty::Custom(_), None) => {
            reading
                .maximum
                .is_some_and(|max| max > 0 && max <= u32::from(u16::MAX) && value <= max)
        }
        _ => false,
    };
    if !allowed {
        return Err(format!(
            "{}的设备范围不支持原始值 {value}",
            property.label()
        ));
    }
    Ok(())
}

fn transact_vcp<B: VcpBackend + ?Sized>(
    backend: &mut B,
    (bound_id, report): (&str, &VcpReport),
    command: VcpWrite<'_>,
    pending: &mut Option<VcpRecovery>,
    mut persist: impl FnMut(Option<&VcpRecovery>) -> Result<(), String>,
    is_current: impl Fn() -> bool,
) -> Result<VcpConfirmation, String> {
    validate_device_id(command.device_id)?;
    if !bound_id.eq_ignore_ascii_case(command.device_id) || !is_current() {
        return Err("VCP 显示器身份已变更或请求已过期".into());
    }
    let code = command.property.write_code()?;
    let feature = report
        .advertised
        .iter()
        .find(|feature| feature.code == code)
        .ok_or_else(|| format!("目标显示器未声明 VCP 0x{code:02X}"))?;
    let before = backend.read(bound_id, code)?;
    if command
        .expected_current
        .is_some_and(|expected| expected != before.current)
    {
        return Err("当前值已变化，请刷新读数后重新确认".into());
    }
    if command
        .expected_maximum
        .is_some_and(|maximum| before.maximum != Some(maximum))
    {
        return Err("VCP 量程已变化，请核对显示器后重试".into());
    }
    let recovering = pending.is_some();
    if !recovering {
        validate_reading(command.property, feature, &before, before.current)?;
    }
    let target = command.adjustment.target(&before)?;
    validate_reading(command.property, feature, &before, target)?;
    let sent = before.current != target;
    let mut maximum = before.maximum;
    if !is_current() {
        return Err("VCP 请求在读取后已过期".into());
    }
    if sent {
        if pending.is_none() {
            let record = VcpRecovery {
                device_id: bound_id.to_owned(),
                property: command.property,
                original: before.current,
                maximum: match command.property {
                    VcpProperty::Custom(_) => before.maximum,
                    _ => None,
                },
            };
            persist(Some(&record))?;
            *pending = Some(record);
        }
        if !is_current() {
            return Err("VCP 请求在写入前已过期".into());
        }
        if recovering {
            backend.write_recovery(bound_id, code, target)?;
        } else {
            backend.write(bound_id, code, target)?;
        }
        let confirmed = backend.read_after_write(bound_id, code, target, &is_current)?;
        validate_reading(command.property, feature, &confirmed, confirmed.current)?;
        if confirmed.current != target {
            return Err(format!(
                "VCP 0x{code:02X} 请求值 {target}，回读为 {}",
                confirmed.current
            ));
        }
        if matches!(command.property, VcpProperty::Custom(_)) && confirmed.maximum != before.maximum
        {
            return Err("自定义 VCP 写入后量程已变化，原值记录已保留".into());
        }
        maximum = confirmed.maximum;
        if !is_current() {
            return Err("VCP 请求在确认后已过期，恢复记录已保留".into());
        }
    }
    if pending.is_some() {
        persist(None)?;
        *pending = None;
    }
    Ok(VcpConfirmation {
        previous: before.current,
        confirmed: target,
        maximum,
        sent,
    })
}

fn take_group(text: &str) -> Result<(&str, &str), String> {
    let mut depth = 1;
    for (index, paren) in text.match_indices(['(', ')']) {
        if paren == "(" {
            depth += 1;
        } else {
            depth -= 1;
            if depth == 0 {
                return Ok((&text[..index], &text[index + 1..]));
            }
        }
    }
    Err("VCP 能力字符串括号不完整".into())
}

fn take_byte(text: &str) -> Result<(u8, &str), String> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        let len = hex
            .bytes()
            .take_while(|byte| byte.is_ascii_hexdigit())
            .count();
        if !(1..=2).contains(&len) {
            return Err("能力字符串包含无效的 VCP 十六进制值".into());
        }
        let (token, rest) = hex.split_at(len);
        let byte = u8::from_str_radix(token, 16).map_err(|error| error.to_string())?;
        return Ok((byte, rest.trim_start()));
    }
    let run = text
        .bytes()
        .take_while(|byte| byte.is_ascii_hexdigit())
        .count();
    let len = if run == 1 {
        1
    } else if run >= 2 && run.is_multiple_of(2) {
        2
    } else {
        return Err("能力字符串包含无效的 VCP 十六进制值".into());
    };
    let (token, rest) = text.split_at(len);
    let byte = u8::from_str_radix(token, 16).map_err(|error| error.to_string())?;
    Ok((byte, rest.trim_start()))
}

pub fn parse_capabilities(text: &str) -> Result<Vec<AdvertisedVcp>, String> {
    let mut rest = text.trim();
    if let Some(outer) = rest.strip_prefix('(') {
        let (body, trailing) = take_group(outer)?;
        if !trailing.trim().is_empty() {
            return Err("VCP 能力字符串存在多余内容".into());
        }
        rest = body;
    }
    let mut features = None;
    while !rest.trim().is_empty() {
        let (section, body) = rest.split_once('(').ok_or("VCP 能力分区不完整")?;
        let section_name = section.trim();
        if section_name.is_empty()
            || section_name.contains(')')
            || section_name.chars().any(char::is_whitespace)
        {
            return Err("VCP 能力分区名称无效".into());
        }
        let (body, trailing) = take_group(body)?;
        rest = trailing;
        if !section_name.eq_ignore_ascii_case("vcp") {
            continue;
        }
        if features.is_some() {
            return Err("能力字符串包含多个 VCP 分区".into());
        }
        let mut entries: Vec<AdvertisedVcp> = Vec::new();
        let mut remaining = body.trim_start();
        while !remaining.is_empty() {
            let (code, trailing) = take_byte(remaining)?;
            remaining = trailing;
            let values = if let Some(group) = remaining.strip_prefix('(') {
                let (list, trailing) = take_group(group)?;
                remaining = trailing.trim_start();
                let mut values = Vec::new();
                let mut list = list.trim_start();
                while !list.is_empty() {
                    let (value, rest) = take_byte(list)?;
                    if !values.contains(&value) {
                        values.push(value);
                    }
                    list = rest;
                }
                Some(values)
            } else {
                None
            };
            if let Some(previous) = entries.iter().find(|entry| entry.code == code) {
                if previous.values != values {
                    return Err(format!("VCP 0x{code:02X} 存在冲突的能力声明"));
                }
            } else {
                entries.push(AdvertisedVcp { code, values });
            }
        }
        features = Some(entries);
    }
    Ok(features.unwrap_or_default())
}

/// Keep per-code failures visible and query only explicitly advertised, known controls.
pub fn read_advertised_values(
    features: &[AdvertisedVcp],
    mut read: impl FnMut(u8) -> Result<VcpReading, String>,
) -> Vec<VcpReadback> {
    features
        .iter()
        .filter(|feature| matches!(feature.code, 0x12 | 0x60 | 0x62 | 0xD6))
        .map(|feature| VcpReadback {
            code: feature.code,
            value: read(feature.code),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcpCapability {
    pub property: VcpProperty,
    pub current: u32,
    pub maximum: u32,
}

impl VcpCapability {
    pub fn accepts(&self, value: u32) -> bool {
        value <= self.maximum
    }

    pub fn validate(&self, value: i32) -> Result<u32, String> {
        let value = self.property.validate_value(value)?;
        if self.accepts(value) {
            Ok(value)
        } else {
            Err(format!("{}值超过设备能力范围", self.property.label()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twinkle_targets_map_to_documented_vcp_codes() {
        assert_eq!(
            VcpProperty::from_twinkle_target("contrast").unwrap().code(),
            Some(0x12)
        );
        assert_eq!(
            VcpProperty::from_twinkle_target("volume").unwrap().code(),
            Some(0x62)
        );
        assert_eq!(
            VcpProperty::from_twinkle_target("powerState")
                .unwrap()
                .code(),
            Some(0xD6)
        );
        assert_eq!(
            VcpProperty::from_twinkle_target("0x60"),
            Some(VcpProperty::InputSource)
        );
    }

    #[test]
    fn power_state_and_unknown_values_are_fail_closed() {
        let power = VcpCapability {
            property: VcpProperty::PowerState,
            current: 1,
            maximum: 5,
        };
        assert!(power.validate(5).is_ok());
        assert!(power.validate(3).is_err());
        let custom = VcpCapability {
            property: VcpProperty::Custom(0x90),
            current: 0,
            maximum: 20,
        };
        assert!(custom.validate(21).is_err());
    }

    #[test]
    fn nested_capabilities_do_not_truncate_or_promote_enumerated_values() {
        let features = parse_capabilities(
            "(prot(monitor) type(LCD) VCP (10 12 60(11 0X12) 62 D6 (01 05) 90) mccs_ver(2.2))",
        )
        .unwrap();
        assert_eq!(
            features
                .iter()
                .map(|feature| feature.code)
                .collect::<Vec<_>>(),
            [0x10, 0x12, 0x60, 0x62, 0xD6, 0x90]
        );
        assert_eq!(features[2].values.as_deref(), Some(&[17, 18][..]));
        assert_eq!(features[4].values.as_deref(), Some(&[1, 5][..]));
        assert_eq!(
            parse_capabilities("(vcp(101260(1112)62D6(0105)90))").unwrap(),
            features
        );
        assert!(parse_capabilities("(model(Dell vcp(62))cmds(01 03))")
            .unwrap()
            .is_empty());
        assert!(parse_capabilities("(vcp(60(11 12) 62)").is_err());
        assert!(parse_capabilities("(vcp(60(11) 60(12)))").is_err());
    }

    #[test]
    fn readbacks_query_only_advertised_known_codes_and_keep_individual_errors() {
        let features = parse_capabilities("(vcp(62 60(11 12) 90))").unwrap();
        let mut requested = Vec::new();
        let result = read_advertised_values(&features, |code| {
            requested.push(code);
            if code == 0x62 {
                return Err("模拟设备未响应".into());
            }
            Ok(VcpReading {
                current: 17,
                maximum: None,
            })
        });
        assert_eq!(requested, [0x62, 0x60]);
        assert!(result[0].value.is_err());
        assert_eq!(result[1].value.as_ref().unwrap().current, 17);
    }

    use std::{cell::RefCell, collections::VecDeque, rc::Rc};

    const DEVICE: &str =
        r"ddc:\\?\DISPLAY#DEMO#5&aa&0&UID12#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    #[derive(Default)]
    struct Fixture {
        reads: VecDeque<Result<VcpReading, String>>,
        events: Rc<RefCell<Vec<&'static str>>>,
        writes: Vec<(u8, u32)>,
        fail_write: bool,
    }

    impl VcpBackend for Fixture {
        fn read(&mut self, id: &str, _: u8) -> Result<VcpReading, String> {
            assert_eq!(id, DEVICE);
            self.events.borrow_mut().push("read");
            self.reads.pop_front().expect("unexpected read")
        }

        fn write(&mut self, id: &str, code: u8, value: u32) -> Result<(), String> {
            assert_eq!(id, DEVICE);
            self.events.borrow_mut().push("write");
            self.writes.push((code, value));
            if self.fail_write {
                return Err("模拟写入后设备断开".into());
            }
            Ok(())
        }
    }

    fn command(property: VcpProperty, value: u32) -> VcpCommand {
        VcpCommand {
            device_id: DEVICE.to_owned(),
            property,
            value,
            expected_current: (property == VcpProperty::InputSource).then_some(17),
            expected_maximum: None,
        }
    }

    fn report(declaration: &str) -> VcpReport {
        VcpReport {
            advertised: parse_capabilities(declaration).unwrap(),
            readbacks: Vec::new(),
        }
    }

    fn reading(current: u32, maximum: Option<u32>) -> Result<VcpReading, String> {
        Ok(VcpReading { current, maximum })
    }

    fn adjustment(property: VcpProperty, adjustment: VcpAdjustment) -> VcpAdjustmentCommand {
        VcpAdjustmentCommand {
            device_id: DEVICE.to_owned(),
            property,
            adjustment,
        }
    }

    #[test]
    fn continuous_adjustments_use_live_raw_ranges_and_do_not_write_unchanged_values() {
        let mut capabilities = report("(vcp(62))");
        capabilities.readbacks.push(VcpReadback {
            code: 0x62,
            value: reading(40, Some(100)),
        });
        for (current, action, expected) in [
            (127, VcpAdjustment::OffsetRaw(5), 132),
            (250, VcpAdjustment::OffsetRaw(10), 255),
            (2, VcpAdjustment::OffsetRaw(-10), 0),
            (255, VcpAdjustment::OffsetRaw(10), 255),
            (132, VcpAdjustment::OffsetRaw(0), 132),
            (132, VcpAdjustment::SetRaw(132), 132),
            (132, VcpAdjustment::SetRaw(255), 255),
        ] {
            let mut backend = Fixture {
                reads: [reading(current, Some(255))].into(),
                ..Fixture::default()
            };
            let mut pending = None;
            let mut persisted = Vec::new();
            if current != expected {
                backend.reads.push_back(reading(expected, Some(255)));
            }
            let confirmation = apply_vcp_adjustment(
                &mut backend,
                DEVICE,
                &capabilities,
                &adjustment(VcpProperty::Volume, action),
                &mut pending,
                |record| {
                    persisted.push(record.map(|record| record.original));
                    Ok(())
                },
                || true,
            )
            .unwrap();
            assert_eq!(
                (
                    confirmation.previous,
                    confirmation.confirmed,
                    confirmation.sent
                ),
                (current, expected, current != expected)
            );
            assert_eq!(confirmation.maximum, Some(255));
            if current == expected {
                assert!(backend.writes.is_empty());
                assert!(persisted.is_empty());
            } else {
                assert_eq!(backend.writes, [(0x62, expected)]);
                assert_eq!(persisted, [Some(current), None]);
            }
            assert!(backend.reads.is_empty());
            assert!(pending.is_none());
        }
    }

    #[test]
    fn continuous_adjustments_reject_unsupported_properties_and_inexact_ranges() {
        let mut backend = Fixture::default();
        let mut pending = None;
        let unsupported = [
            adjustment(VcpProperty::InputSource, VcpAdjustment::SetRaw(17)),
            adjustment(VcpProperty::PowerState, VcpAdjustment::SetRaw(1)),
            adjustment(VcpProperty::Contrast, VcpAdjustment::SetRaw(65536)),
            adjustment(VcpProperty::Contrast, VcpAdjustment::OffsetRaw(i32::MIN)),
        ];
        for command in unsupported {
            assert!(apply_vcp_adjustment(
                &mut backend,
                DEVICE,
                &report("(vcp(12 60(11 12) D6(01 05)))"),
                &command,
                &mut pending,
                |_| panic!("invalid request must not persist"),
                || true,
            )
            .is_err());
        }
        assert!(backend.events.borrow().is_empty());

        for (capabilities, current, action) in [
            ("(vcp(12))", reading(127, None), VcpAdjustment::OffsetRaw(5)),
            (
                "(vcp(12))",
                reading(127, Some(255)),
                VcpAdjustment::SetRaw(256),
            ),
            (
                "(vcp(12(01 02)))",
                reading(1, Some(255)),
                VcpAdjustment::OffsetRaw(1),
            ),
        ] {
            backend.reads = [current].into();
            assert!(apply_vcp_adjustment(
                &mut backend,
                DEVICE,
                &report(capabilities),
                &adjustment(VcpProperty::Contrast, action),
                &mut pending,
                |_| panic!("invalid device range must not persist"),
                || true,
            )
            .is_err());
        }
        assert!(backend.writes.is_empty());
        assert!(pending.is_none());
    }

    #[test]
    fn continuous_adjustment_recovers_the_fresh_original_after_readback_failure() {
        let mut backend = Fixture {
            reads: [reading(127, Some(255)), reading(130, Some(255))].into(),
            ..Fixture::default()
        };
        let source = report("(vcp(12))");
        let command = adjustment(VcpProperty::Contrast, VcpAdjustment::OffsetRaw(5));
        let mut stored = None;
        let mut pending = None;
        assert!(apply_vcp_adjustment(
            &mut backend,
            DEVICE,
            &source,
            &command,
            &mut pending,
            |record| {
                stored = record.cloned();
                Ok(())
            },
            || true,
        )
        .is_err());
        assert_eq!(pending, stored);
        assert_eq!(stored.as_ref().unwrap().original, 127);
        assert!(apply_vcp_adjustment(
            &mut backend,
            DEVICE,
            &source,
            &command,
            &mut pending,
            |_| panic!("repeated hotkey must not replace the recovery record"),
            || true,
        )
        .is_err());
        assert_eq!(backend.writes, [(0x12, 132)]);

        backend.reads = [reading(130, Some(255)), reading(127, Some(255))].into();
        let restored = recover_vcp(
            &mut backend,
            DEVICE,
            &source,
            &mut pending,
            |record| {
                stored = record.cloned();
                Ok(())
            },
            || true,
        )
        .unwrap();
        assert_eq!(restored.confirmed, 127);
        assert_eq!(backend.writes, [(0x12, 132), (0x12, 127)]);
        assert!(pending.is_none());
        assert!(stored.is_none());
    }

    #[test]
    fn advanced_vcp_uses_fresh_raw_range_and_persists_before_writing() {
        let mut backend = Fixture {
            reads: [reading(127, Some(255)), reading(175, Some(255))].into(),
            ..Fixture::default()
        };
        let mut pending = None;
        let events = Rc::clone(&backend.events);
        let confirmation = apply_vcp(
            &mut backend,
            DEVICE,
            &report("(vcp(12))"),
            &command(VcpProperty::Contrast, 175),
            &mut pending,
            |record| {
                if let Some(record) = record {
                    assert_eq!(record.original, 127);
                    assert_eq!(record.property, VcpProperty::Contrast);
                    events.borrow_mut().push("persist");
                } else {
                    events.borrow_mut().push("clear");
                }
                Ok(())
            },
            || true,
        )
        .unwrap();
        assert!(pending.is_none());
        assert_eq!(confirmation.previous, 127);
        assert_eq!(confirmation.confirmed, 175);
        assert!(confirmation.sent);
        assert_eq!(
            &*events.borrow(),
            &["read", "persist", "write", "read", "clear"]
        );
    }

    #[test]
    fn custom_vcp_keeps_original_on_inexact_readback_value_or_range() {
        let command = VcpCommand {
            expected_current: Some(4),
            expected_maximum: Some(20),
            ..command(VcpProperty::Custom(0xE0), 12)
        };
        let report = report("(vcp(E0))");
        for (confirmed, range) in [(11, 20), (12, 25)] {
            let mut backend = Fixture {
                reads: [reading(4, Some(20)), reading(confirmed, Some(range))].into(),
                ..Fixture::default()
            };
            let mut pending = None;
            let events = Rc::clone(&backend.events);
            let error = apply_vcp(
                &mut backend,
                DEVICE,
                &report,
                &command,
                &mut pending,
                |record| {
                    let record = record.expect("inexact read-back must not clear record");
                    assert_eq!((record.original, record.maximum), (4, Some(20)));
                    events.borrow_mut().push("persist");
                    Ok(())
                },
                || true,
            )
            .unwrap_err();
            assert!(error.contains(if confirmed == 12 { "量程" } else { "回读" }));
            assert_eq!(&*events.borrow(), &["read", "persist", "write", "read"]);
            assert_eq!(backend.writes, [(0xE0, 12)]);
            assert_eq!(pending.unwrap().property, VcpProperty::Custom(0xE0));
        }
    }

    #[test]
    fn advanced_vcp_rejects_missing_and_protected_controls_and_unknown_ranges() {
        let mut backend = Fixture::default();
        let mut pending = None;
        for property in [
            VcpProperty::Volume,
            VcpProperty::Custom(0x10),
            VcpProperty::Custom(0x12),
            VcpProperty::SdrWhiteLevel,
        ] {
            assert!(apply_vcp(
                &mut backend,
                DEVICE,
                &report("(vcp(10 12))"),
                &command(property, 20),
                &mut pending,
                |_| panic!("invalid control must not persist"),
                || true,
            )
            .is_err());
        }
        assert!(backend.events.borrow().is_empty());

        for (property, value, capability, read) in [
            (VcpProperty::Contrast, 20, "(vcp(12))", reading(10, None)),
            (
                VcpProperty::InputSource,
                18,
                "(vcp(60))",
                reading(17, Some(255)),
            ),
            (
                VcpProperty::InputSource,
                19,
                "(vcp(60(11 12)))",
                reading(17, Some(255)),
            ),
            (
                VcpProperty::PowerState,
                3,
                "(vcp(D6(01 03 05)))",
                reading(1, None),
            ),
        ] {
            backend.reads = [read].into();
            assert!(apply_vcp(
                &mut backend,
                DEVICE,
                &report(capability),
                &command(property, value),
                &mut pending,
                |_| panic!("unknown range or value must not persist"),
                || true,
            )
            .is_err());
        }
        assert_eq!(&*backend.events.borrow(), &["read"; 4]);
        assert!(pending.is_none());
    }

    #[test]
    fn advanced_vcp_recovers_the_initial_original_after_partial_failure() {
        let mut backend = Fixture {
            reads: [reading(17, None), Err("模拟断连".into())].into(),
            ..Fixture::default()
        };
        let source = report("(vcp(60(11 12)))");
        let mut pending = None;
        let mut stored = None;
        let mut persist = |record: Option<&VcpRecovery>| {
            stored = record.cloned();
            Ok(())
        };
        assert!(apply_vcp(
            &mut backend,
            DEVICE,
            &source,
            &command(VcpProperty::InputSource, 18),
            &mut pending,
            &mut persist,
            || true,
        )
        .is_err());
        assert_eq!(pending.as_ref().unwrap().original, 17);
        assert!(apply_vcp(
            &mut backend,
            DEVICE,
            &source,
            &command(VcpProperty::InputSource, 18),
            &mut pending,
            &mut persist,
            || true,
        )
        .is_err());
        assert!(recover_vcp(
            &mut backend,
            "sim-external2",
            &source,
            &mut pending,
            &mut persist,
            || true,
        )
        .is_err());
        assert_eq!(&*backend.events.borrow(), &["read", "write", "read"]);

        backend.reads = [reading(18, None), reading(18, None)].into();
        assert!(recover_vcp(
            &mut backend,
            DEVICE,
            &source,
            &mut pending,
            &mut persist,
            || true,
        )
        .is_err());
        assert_eq!(pending.as_ref().unwrap().original, 17);

        backend.reads = [reading(18, None), reading(17, None)].into();
        let confirmation = recover_vcp(
            &mut backend,
            DEVICE,
            &source,
            &mut pending,
            &mut persist,
            || true,
        )
        .unwrap();
        assert_eq!(confirmation.confirmed, 17);
        assert!(pending.is_none());
        assert!(stored.is_none());
    }

    #[test]
    fn advanced_vcp_does_not_send_if_persistence_fails_or_the_binding_expires() {
        use std::cell::Cell;

        let mut backend = Fixture {
            reads: [reading(50, Some(100)), reading(50, Some(100))].into(),
            ..Fixture::default()
        };
        let mut pending = None;
        let current = Cell::new(true);
        let source = report("(vcp(62))");
        let command = command(VcpProperty::Volume, 60);
        assert!(apply_vcp(
            &mut backend,
            DEVICE,
            &source,
            &command,
            &mut pending,
            |_| Err("模拟磁盘写入失败".into()),
            || true,
        )
        .is_err());
        assert!(pending.is_none());
        assert!(apply_vcp(
            &mut backend,
            DEVICE,
            &source,
            &command,
            &mut pending,
            |_| {
                current.set(false);
                Ok(())
            },
            || current.get(),
        )
        .is_err());
        assert_eq!(&*backend.events.borrow(), &["read", "read"]);
        assert_eq!(pending.as_ref().unwrap().original, 50);
    }

    #[test]
    fn capabilities_parser_handles_single_digit_hex_dedupes_and_rejects_oversized_tokens() {
        let caps = parse_capabilities("(vcp(12 60(0F 11 11) D6(1 4 5)))").unwrap();
        let power = caps.iter().find(|f| f.code == 0xD6).unwrap();
        assert_eq!(power.values.as_deref(), Some(&[1, 4, 5][..]));
        let input = caps.iter().find(|f| f.code == 0x60).unwrap();
        assert_eq!(input.values.as_deref(), Some(&[0x0F, 0x11][..]));
        assert!(parse_capabilities("(vcp(0x100))").is_err());
        assert_eq!(VcpProperty::InputSource.validate_value(200), Ok(200));
        assert!(VcpProperty::Custom(0xE0).validate_value(65536).is_err());
    }
}
