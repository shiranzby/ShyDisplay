use crate::{
    brightness::{BrightnessAction, CalibrationCurve},
    engine::BrightnessAccess,
    physical::DdcOffMode,
    preset::{self, PresetHotkey},
    vcp::{VcpAdjustment, VcpProperty},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MONITOR_INTERFACE: &str = "{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

/// Stable PnP identity shared by QueryDisplayConfig and the WMI brightness
/// provider. Only the documented monitor-interface shape is accepted; source
/// numbers, friendly names and partial instance strings cannot select a screen.
fn monitor_identity(id: &str) -> Option<String> {
    if id.len() > 1024 || id.trim() != id || id.chars().any(char::is_control) {
        return None;
    }
    let lower = id.to_ascii_lowercase();
    let path = lower.strip_prefix(r"\\?\")?;
    let parts: Vec<_> = path.split('#').collect();
    if parts.len() != 4
        || parts[0] != "display"
        || parts[1].is_empty()
        || parts[2].is_empty()
        || parts[3] != MONITOR_INTERFACE
        || parts[1..3]
            .iter()
            .any(|part| part.contains(['\\', '/', ':']) || part.trim() != *part)
    {
        return None;
    }
    Some(format!("display\\{}\\{}", parts[1], parts[2]))
}

/// The brightness WMI provider appends its instance suffix to the PnP identity.
/// Accept exactly `_0`, not a substring or an arbitrary trailing number.
fn wmi_display_identity(id: &str) -> Option<String> {
    let lower = id.to_ascii_lowercase();
    let parts: Vec<_> = lower.split('\\').collect();
    if parts.len() != 3 || parts[0] != "display" || parts[1].is_empty() {
        return None;
    }
    let instance = parts[2].strip_suffix("_0")?;
    if instance.is_empty() || parts[1..].iter().any(|p| p.contains(['#', '/', ':'])) {
        return None;
    }
    Some(format!("display\\{}\\{}", parts[1], instance))
}

pub fn valid_display_id(id: &str) -> bool {
    monitor_identity(id).is_some()
}

pub fn valid_sdr_display_id(id: &str) -> bool {
    id.strip_prefix("hdr:").is_some_and(valid_display_id)
}

fn validate_display_selection(selected: &[String]) -> Result<(), String> {
    let mut identities = BTreeSet::new();
    if selected.len() > 256
        || selected
            .iter()
            .any(|id| !valid_display_id(id) || !identities.insert(id.to_ascii_lowercase()))
    {
        return Err("请选择有效且不重复的完整显示器身份（最多 256 屏）".into());
    }
    Ok(())
}

/// None preserves the historical all-display behavior. An empty list selects
/// nothing, including when a previously selected screen has disconnected.
pub fn display_is_selected(device_id: &str, selected: Option<&[String]>) -> bool {
    let Some(selected) = selected else {
        return true;
    };
    provider_display_identity(device_id).is_some_and(|identity| {
        selected
            .iter()
            .any(|id| monitor_identity(id).as_ref() == Some(&identity))
    })
}

fn provider_display_identity(device_id: &str) -> Option<String> {
    let lower = device_id.to_ascii_lowercase();
    if let Some(id) = lower
        .strip_prefix("ddc:")
        .or_else(|| lower.strip_prefix("hdr:"))
    {
        monitor_identity(id)
    } else if let Some(id) = lower.strip_prefix("wmi:") {
        wmi_display_identity(id)
    } else {
        monitor_identity(&lower)
    }
}

pub fn display_wmi_instance(id: &str) -> Option<String> {
    monitor_identity(id).map(|identity| format!("{identity}_0"))
}

pub fn brightness_monitor_path(device_id: &str) -> Option<String> {
    let (provider, identifier) = device_id.split_once(':')?;
    let path = if provider.eq_ignore_ascii_case("ddc") {
        identifier.to_owned()
    } else if provider.eq_ignore_ascii_case("wmi") {
        let instance = wmi_display_identity(identifier)?.replace('\\', "#");
        format!(r"\\?\{instance}#{MONITOR_INTERFACE}")
    } else {
        return None;
    };
    valid_display_id(&path).then_some(path)
}

/// Provider aliases match only when they carry the same complete monitor path.
/// Direct equality also supports the existing simulated device IDs.
pub fn same_brightness_display(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let path = |id: &str| match id.split_once(':') {
        Some((provider, path)) if provider.eq_ignore_ascii_case("hdr") => {
            valid_display_id(path).then(|| path.to_owned())
        }
        Some(_) => brightness_monitor_path(id),
        None => valid_display_id(id).then(|| id.to_owned()),
    };
    path(a)
        .zip(path(b))
        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(&b))
}

pub(crate) fn display_setting_for<'a, T>(
    settings: &'a BTreeMap<String, T>,
    device_id: &str,
) -> Option<&'a T> {
    if settings.is_empty() {
        return None;
    }
    let identity = provider_display_identity(device_id)?;
    settings
        .iter()
        .find_map(|(id, value)| (monitor_identity(id).as_ref() == Some(&identity)).then_some(value))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrBrightnessMode {
    #[default]
    Auto,
    SdrWhiteLevel,
    Hardware,
}

impl HdrBrightnessMode {
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayPreference {
    pub name: String,
    pub order: Option<u16>,
    pub hide_from_tray: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skip_auto_reapply: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sdr_as_main_slider: bool,
    #[serde(default, skip_serializing_if = "HdrBrightnessMode::is_auto")]
    pub hdr_brightness_mode: HdrBrightnessMode,
    #[serde(skip_serializing_if = "BrightnessAccess::is_standard")]
    pub brightness_access: BrightnessAccess,
}

impl DisplayPreference {
    pub fn effective_hdr_brightness_mode(&self) -> HdrBrightnessMode {
        if !self.hdr_brightness_mode.is_auto() {
            self.hdr_brightness_mode
        } else if self.sdr_as_main_slider {
            HdrBrightnessMode::SdrWhiteLevel
        } else {
            HdrBrightnessMode::Auto
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim() != self.name
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err("自定义名称最多 64 个字符，可留空使用设备名称".into());
        }
        if let Some(code) = self.brightness_access.vcp_code() {
            BrightnessAccess::from_vcp_code(code)?;
        }
        if self.order.is_some_and(|order| !(1..=256).contains(&order)) {
            return Err("显示顺序须为 1–256 的整数，可留空使用检测顺序".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    Light,
    Dark,
    #[default]
    System,
}
impl Theme {
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => system_dark,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemTheme {
    Light,
    Dark,
}

impl SystemTheme {
    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "浅色模式",
            Self::Dark => "深色模式",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceStyle {
    /// Legacy alias kept only so existing config files deserialize cleanly;
    /// normalized to `Fluent` on decode.
    Classic,
    #[default]
    Fluent,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelMaterial {
    Solid,
    Acrylic,
    #[default]
    Mica,
    MicaAlt,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayMaterial {
    #[default]
    System,
    Solid,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayIconStyle {
    #[default]
    Brand,
    Brightness,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimOrder {
    #[default]
    BlackFirst,
    DimFirst,
    Fade,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreMode {
    #[default]
    Ready,
    Delay,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorMode {
    #[default]
    Auto,
    Hide,
    Keep,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    #[serde(alias = "zh", alias = "zh-CN")]
    ZhCn,
    #[serde(alias = "en", alias = "en-US")]
    EnUs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Preview,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    #[default]
    Hide,
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub modifiers: u32,
    pub key: u32,
}
impl Default for Hotkey {
    fn default() -> Self {
        Self {
            modifiers: 3,
            key: 0x53,
        }
    }
}
impl Hotkey {
    pub const fn default_physical() -> Self {
        Self {
            modifiers: 3,
            key: 0x44,
        }
    }
    pub fn is_mouse(self) -> bool {
        matches!(self.key, 0x01 | 0x02 | 0x04 | 0x05 | 0x06)
    }
    pub fn validate(self) -> Result<(), String> {
        let key_ok = self.is_mouse()
            || matches!(self.key, 0x30..=0x39 | 0x41..=0x5A | 0x70..=0x87 | 0x20..=0x28 | 0x2D..=0x2E);
        if !key_ok
            || self.modifiers & !15 != 0
            || (self.modifiers & (1 | 2 | 8) == 0
                && !matches!(self.key, 0x70..=0x87)
                && !self.is_mouse())
        {
            return Err("请选择键盘组合键、F1–F24，或鼠标左/右/中键与侧键".into());
        }
        Ok(())
    }
    pub fn label(self) -> String {
        let mut parts: Vec<String> = [(2, "Ctrl"), (1, "Alt"), (4, "Shift"), (8, "Win")]
            .into_iter()
            .filter(|(bit, _)| self.modifiers & bit != 0)
            .map(|(_, s)| s.into())
            .collect();
        parts.push(match self.key {
            0x01 => "鼠标左键".into(),
            0x02 => "鼠标右键".into(),
            0x04 => "鼠标中键（滚轮按下）".into(),
            0x05 => "鼠标侧键 1".into(),
            0x06 => "鼠标侧键 2".into(),
            0x30..=0x39 | 0x41..=0x5A => char::from_u32(self.key).unwrap_or('?').to_string(),
            0x70..=0x87 => format!("F{}", self.key - 0x6f),
            0x20 => "Space".into(),
            0x21 => "PageUp".into(),
            0x22 => "PageDown".into(),
            0x23 => "End".into(),
            0x24 => "Home".into(),
            0x25 => "Left".into(),
            0x26 => "Up".into(),
            0x27 => "Right".into(),
            0x28 => "Down".into(),
            0x2d => "Insert".into(),
            0x2e => "Delete".into(),
            _ => format!("0x{:02X}", self.key),
        });
        parts.join(" + ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcpHotkey {
    pub key: Hotkey,
    pub device_id: String,
    pub property: VcpProperty,
    pub adjustment: VcpAdjustment,
}

impl VcpHotkey {
    fn validate(&self) -> Result<(), String> {
        self.key.validate()?;
        if self.key.is_mouse() {
            return Err("高级属性热键使用键盘组合键或 F1–F24".into());
        }
        if self.property == VcpProperty::SdrWhiteLevel {
            if !valid_sdr_display_id(&self.device_id) {
                return Err("SDR 白级热键需要完整的 HDR 显示器身份".into());
            }
        } else {
            if !valid_display_id(&self.device_id) {
                return Err("高级属性热键需要完整的外接显示器身份".into());
            }
            if !matches!(self.property, VcpProperty::Contrast | VcpProperty::Volume) {
                return Err("高级属性热键只支持对比度、显示器音量和 SDR 白级".into());
            }
        }
        self.adjustment.validate()?;
        if self.property == VcpProperty::SdrWhiteLevel {
            match self.adjustment {
                VcpAdjustment::SetRaw(nits) if (80..=480).contains(&nits) && nits % 4 == 0 => {}
                VcpAdjustment::OffsetRaw(delta)
                    if delta != 0 && delta.unsigned_abs() <= 400 && delta % 4 == 0 => {}
                _ => {
                    return Err("SDR 白级热键值须为 80–480 nit，偏移须为 -400 到 400 nit（步长 4 nit，不能为 0）".into());
                }
            }
        } else if matches!(self.adjustment, VcpAdjustment::OffsetRaw(0)) {
            return Err("高级属性相对偏移不能为 0".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrightnessShortcut {
    Set,
    Increase,
    Decrease,
    Cycle,
}
impl BrightnessShortcut {
    pub const ALL: [Self; 4] = [Self::Set, Self::Increase, Self::Decrease, Self::Cycle];

    pub fn command(self, cfg: &BrightnessHotkeys) -> crate::brightness::BrightnessCommand {
        use crate::brightness::{BrightnessAction, BrightnessCommand};
        let action = match self {
            Self::Set => BrightnessAction::SetPercent(cfg.set_percent),
            Self::Increase => BrightnessAction::OffsetPercent(cfg.step_percent as i32),
            Self::Decrease => BrightnessAction::OffsetPercent(-(cfg.step_percent as i32)),
            Self::Cycle => BrightnessAction::CyclePercent(cfg.cycle_percentages.clone()),
        };
        BrightnessCommand {
            device_ids: vec!["@external".into(), "@internal".into()],
            property: "brightness".into(),
            action,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrightnessHotkeys {
    pub keys: [Option<Hotkey>; 4],
    pub set_percent: u32,
    pub step_percent: u32,
    pub cycle_percentages: Vec<u32>,
    pub cycle_by_trigger: bool,
    pub selected_displays: Option<Vec<String>>,
    pub sequences: Vec<BrightnessHotkeySequence>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrightnessHotkeySequence {
    pub key: Hotkey,
    pub actions: Vec<BrightnessAction>,
    pub selected_displays: Option<Vec<String>>,
}

impl BrightnessHotkeySequence {
    fn validate(&self) -> Result<(), String> {
        self.key.validate()?;
        if self.key.is_mouse() {
            return Err("组合调光热键当前只支持键盘组合键或 F1–F24".into());
        }
        if self.actions.is_empty() || self.actions.len() > 8 {
            return Err("同一调光热键最多保存 8 个动作".into());
        }
        for action in &self.actions {
            match action {
                BrightnessAction::SetPercent(value) if *value <= 100 => {}
                BrightnessAction::OffsetPercent(value) if (-100..=100).contains(value) => {}
                BrightnessAction::CyclePercent(levels) => {
                    BrightnessHotkeys::validate_cycle(levels, true)?
                }
                _ => return Err("组合调光热键包含不支持的亮度动作".into()),
            }
        }
        if let Some(ids) = &self.selected_displays {
            validate_display_selection(ids)?;
        }
        Ok(())
    }
}
impl Default for BrightnessHotkeys {
    fn default() -> Self {
        Self {
            keys: [None; 4],
            set_percent: 50,
            step_percent: 5,
            cycle_percentages: vec![25, 50, 75, 100],
            cycle_by_trigger: false,
            selected_displays: None,
            sequences: Vec::new(),
        }
    }
}
impl BrightnessHotkeys {
    pub fn parse_cycle(input: &str) -> Result<Vec<u32>, String> {
        input
            .split([',', '，'])
            .map(|level| {
                level
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "请用逗号分隔档位，例如 25, 50, 75, 100".into())
            })
            .collect()
    }

    pub(crate) fn validate_cycle(levels: &[u32], by_trigger: bool) -> Result<(), String> {
        if levels.is_empty() || levels.iter().any(|level| *level > 100) {
            return Err("循环亮度至少需要一个 0–100% 的档位".into());
        }
        if by_trigger && levels.len() > 64 {
            return Err("循环亮度档位数量过多（最多 64 个）".into());
        }
        if !by_trigger
            && (!(2..=10).contains(&levels.len())
                || levels.iter().collect::<BTreeSet<_>>().len() != levels.len())
        {
            return Err("请设置 2–10 个不同的亮度档位，每档为 0–100%".into());
        }
        Ok(())
    }

    fn validate(&self, occupied: &mut Vec<Hotkey>) -> Result<(), String> {
        if self.set_percent > 100 || !(1..=100).contains(&self.step_percent) {
            return Err("固定亮度须为 0–100%，每次增减须为 1–100 个百分比点".into());
        }
        Self::validate_cycle(&self.cycle_percentages, self.cycle_by_trigger)?;
        for key in self.keys.into_iter().flatten() {
            key.validate()?;
            if key.is_mouse() {
                return Err("调光热键使用键盘组合键或 F1–F24".into());
            }
            if occupied.contains(&key) {
                return Err(format!("调光热键 {} 与现有绑定冲突", key.label()));
            }
            occupied.push(key);
        }
        if self.sequences.len() > 16 {
            return Err("组合调光热键最多保存 16 组".into());
        }
        for sequence in &self.sequences {
            sequence.validate()?;
            if occupied.contains(&sequence.key) {
                return Err(format!("调光热键 {} 与现有绑定冲突", sequence.key.label()));
            }
            occupied.push(sequence.key);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Time {
    pub hour: u8,
    pub minute: u8,
}
impl Time {
    pub fn minutes(self) -> u16 {
        u16::from(self.hour) * 60 + u16::from(self.minute)
    }
    pub fn label(self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }
    pub fn parse(s: &str) -> Result<Self, String> {
        let normalized = s.trim().replace('：', ":");
        let (h, m) = if let Some((h, m)) = normalized.split_once(':') {
            (h.trim(), m.trim())
        } else if normalized.len() == 4 && normalized.bytes().all(|c| c.is_ascii_digit()) {
            (&normalized[..2], &normalized[2..])
        } else {
            return Err("请输入有效时间，例如 23:30 或 2330".into());
        };
        if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|c| c.is_ascii_digit()) {
            return Err("请输入完整的两位小时与分钟，例如 23:30".into());
        }
        let hour = h.parse::<u8>().map_err(|_| "小时无效")?;
        let minute = m.parse::<u8>().map_err(|_| "分钟无效")?;
        if hour > 23 || minute > 59 {
            return Err("时间范围为 00:00–23:59".into());
        }
        Ok(Self { hour, minute })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdleSettings {
    pub enabled: bool,
    pub after_seconds: u32,
    pub pause_fullscreen: bool,
    pub pause_media: bool,
}

impl Default for IdleSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            after_seconds: 300,
            pause_fullscreen: true,
            pause_media: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UdpServerConfig {
    pub enabled: bool,
    pub port: u16,
    pub allow_lan: bool,
    pub key: String,
}

impl Default for UdpServerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 14715,
            allow_lan: false,
            key: String::new(),
        }
    }
}

impl UdpServerConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.port < 1024 {
            return Err("UDP 端口须为 1024–65535 的整数".into());
        }
        if self.key.len() > 128 || self.key.chars().any(char::is_control) {
            return Err("UDP 访问密钥最多 128 个可见字符".into());
        }
        if self.enabled && self.allow_lan && self.key.trim().is_empty() {
            return Err("开启局域网访问前请先设置 UDP 访问密钥".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GammaDimConfig {
    pub enabled: bool,
    /// Software darkening strength in 0..=85% (keeps a >=15% safety luminance floor).
    pub dim_percent: u32,
}

impl GammaDimConfig {
    pub const MAX_DIM_PERCENT: u32 = 85;

    pub fn validate(&self) -> Result<(), String> {
        if self.dim_percent > Self::MAX_DIM_PERCENT {
            return Err(format!(
                "Gamma 软件压暗强度范围为 0–{}%（保留最低 15% 可见度）",
                Self::MAX_DIM_PERCENT
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmbientSource {
    #[default]
    WindowsAls,
    YoctoHttp,
    Simulated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AmbientLightConfig {
    pub enabled: bool,
    pub source: AmbientSource,
    pub poll_interval_secs: u32,
    pub hysteresis_percent: u32,
    pub yocto_url: String,
}

impl Default for AmbientLightConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            source: AmbientSource::WindowsAls,
            poll_interval_secs: 5,
            hysteresis_percent: 4,
            yocto_url: String::new(),
        }
    }
}

impl AmbientLightConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=60).contains(&self.poll_interval_secs) {
            return Err("环境光采样间隔范围为 1–60 秒".into());
        }
        if !(1..=20).contains(&self.hysteresis_percent) {
            return Err("环境光防抖死区范围为 1–20%".into());
        }
        let url = self.yocto_url.trim();
        if url.len() > 256 || url.chars().any(char::is_control) {
            return Err("Yocto 接口地址过长或包含非法字符".into());
        }
        if !url.is_empty() && !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("Yocto 接口地址须以 http:// 或 https:// 开头".into());
        }
        if self.enabled && self.source == AmbientSource::YoctoHttp && url.is_empty() {
            return Err("使用 Yocto 光照传感器时请先填写 VirtualHub 地址".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub language: Language,
    pub auto_check_updates: bool,
    pub auto_install_updates: bool,
    pub update_channel: UpdateChannel,
    pub panel_idle_release: bool,
    pub theme: Theme,
    pub interface_style: InterfaceStyle,
    pub panel_material: PanelMaterial,
    pub interface_motion: bool,
    pub tray_material: TrayMaterial,
    pub tray_icon: TrayIconStyle,
    pub tray_inline_controls: bool,
    pub udp_server: UdpServerConfig,
    pub gamma_dim: GammaDimConfig,
    pub ambient_light: AmbientLightConfig,
    pub dim_order: DimOrder,
    pub restore_mode: RestoreMode,
    pub delay_ms: u32,
    pub dim_internal: bool,
    pub dim_external: bool,
    pub brightness_linked: bool,
    pub tray_wheel_enabled: bool,
    pub tray_wheel_reverse: bool,
    pub tray_wheel_step: u32,
    pub brightness_osd: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub display_preferences: BTreeMap<String, DisplayPreference>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub brightness_calibration: BTreeMap<String, CalibrationCurve>,
    pub selected_displays: Option<Vec<String>>,
    pub physical_selected_displays: Option<Vec<String>>,
    pub physical_ddc_off_mode: DdcOffMode,
    pub cursor_mode: CursorMode,
    pub hdr_off: bool,
    #[serde(default = "default_true")]
    pub hdr_auto_sdr: bool,
    pub close_action: CloseAction,
    pub autostart: bool,
    pub hotkey: Hotkey,
    pub hotkey_double_click: bool,
    pub physical_hotkey: Option<Hotkey>,
    pub brightness_hotkeys: BrightnessHotkeys,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vcp_hotkeys: Vec<VcpHotkey>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub preset_hotkeys: Vec<PresetHotkey>,
    pub physical_double_click: bool,
    pub desktop_trigger_enabled: bool,
    pub desktop_hotkey: Hotkey,
    pub desktop_double_click: bool,
    pub schedule_enabled: bool,
    pub automation_rules_enabled: bool,
    pub automation_interpolation_enabled: bool,
    pub automation_transition_ms: u32,
    pub idle: IdleSettings,
    pub restore_brightness_at_startup: bool,
    pub restore_brightness_on_resume: bool,
    pub restore_brightness_on_reconnect: bool,
    pub dark_at: Time,
    pub light_at: Time,
    pub simulated_off_guide_seen: bool,
    pub physical_off_guide_seen: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: 1,
            language: Language::System,
            auto_check_updates: false,
            auto_install_updates: false,
            update_channel: UpdateChannel::Stable,
            panel_idle_release: true,
            theme: Theme::System,
            interface_style: InterfaceStyle::Fluent,
            panel_material: PanelMaterial::Mica,
            interface_motion: true,
            tray_material: TrayMaterial::System,
            tray_icon: TrayIconStyle::Brand,
            tray_inline_controls: false,
            udp_server: UdpServerConfig::default(),
            gamma_dim: GammaDimConfig::default(),
            ambient_light: AmbientLightConfig::default(),
            dim_order: DimOrder::BlackFirst,
            restore_mode: RestoreMode::Ready,
            delay_ms: 140,
            dim_internal: true,
            dim_external: true,
            brightness_linked: false,
            tray_wheel_enabled: false,
            tray_wheel_reverse: false,
            tray_wheel_step: 5,
            brightness_osd: true,
            display_preferences: BTreeMap::new(),
            brightness_calibration: BTreeMap::new(),
            selected_displays: None,
            physical_selected_displays: None,
            physical_ddc_off_mode: DdcOffMode::PowerOff,
            cursor_mode: CursorMode::Auto,
            hdr_off: false,
            hdr_auto_sdr: true,
            close_action: CloseAction::Hide,
            autostart: false,
            hotkey: Hotkey::default(),
            hotkey_double_click: true,
            physical_hotkey: Some(Hotkey::default_physical()),
            brightness_hotkeys: BrightnessHotkeys::default(),
            vcp_hotkeys: Vec::new(),
            preset_hotkeys: Vec::new(),
            physical_double_click: true,
            desktop_trigger_enabled: false,
            desktop_hotkey: Hotkey {
                modifiers: 0,
                key: 0x05,
            },
            desktop_double_click: true,
            schedule_enabled: false,
            automation_rules_enabled: false,
            automation_interpolation_enabled: false,
            automation_transition_ms: 0,
            idle: IdleSettings::default(),
            restore_brightness_at_startup: false,
            restore_brightness_on_resume: false,
            restore_brightness_on_reconnect: false,
            dark_at: Time {
                hour: 23,
                minute: 0,
            },
            light_at: Time { hour: 7, minute: 0 },
            simulated_off_guide_seen: false,
            physical_off_guide_seen: false,
            extra: BTreeMap::new(),
        }
    }
}
impl Config {
    pub fn calibration_for(&self, device_id: &str) -> Option<&CalibrationCurve> {
        display_setting_for(&self.brightness_calibration, device_id)
    }

    pub fn display_preference_for(&self, device_id: &str) -> Option<&DisplayPreference> {
        display_setting_for(&self.display_preferences, device_id)
    }

    pub fn skips_auto_reapply(&self, device_id: &str) -> bool {
        self.display_preference_for(device_id)
            .is_some_and(|preference| preference.skip_auto_reapply)
    }

    pub fn hdr_brightness_mode_for(&self, device_id: &str) -> HdrBrightnessMode {
        self.display_preference_for(device_id).map_or(
            HdrBrightnessMode::Auto,
            DisplayPreference::effective_hdr_brightness_mode,
        )
    }

    pub fn sdr_as_main_slider_for(&self, device_id: &str) -> bool {
        match self.hdr_brightness_mode_for(device_id) {
            HdrBrightnessMode::SdrWhiteLevel => true,
            HdrBrightnessMode::Hardware => false,
            HdrBrightnessMode::Auto => self.hdr_auto_sdr,
        }
    }

    pub fn brightness_access_for(&self, device_id: &str) -> BrightnessAccess {
        self.display_preference_for(device_id)
            .map_or(BrightnessAccess::Dxva2, |preference| {
                preference.brightness_access
            })
    }

    pub fn show_in_tray(&self, device_id: &str) -> bool {
        self.display_preference_for(device_id)
            .is_none_or(|preference| !preference.hide_from_tray)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("配置版本不受支持，原文件已保留".into());
        }
        if self.delay_ms > 500 {
            return Err("亮屏延迟范围为 0–500 ms".into());
        }
        if !(1..=100).contains(&self.tray_wheel_step) {
            return Err("托盘滚轮步长范围为 1–100 个百分比点".into());
        }
        if self.automation_transition_ms > 30_000 {
            return Err("自动调光过渡范围为 0–30000 ms".into());
        }
        if !(1..=86_400).contains(&self.idle.after_seconds) {
            return Err("空闲压暗时间范围为 1–86400 秒".into());
        }
        self.udp_server.validate()?;
        self.gamma_dim.validate()?;
        self.ambient_light.validate()?;
        for selected in [
            &self.selected_displays,
            &self.physical_selected_displays,
            &self.brightness_hotkeys.selected_displays,
        ]
        .into_iter()
        .flatten()
        {
            validate_display_selection(selected)?;
        }
        if !self.brightness_calibration.is_empty() {
            let ids = self
                .brightness_calibration
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            validate_display_selection(&ids)?;
            for curve in self.brightness_calibration.values() {
                curve.validate()?;
            }
        }
        if !self.display_preferences.is_empty() {
            let ids = self.display_preferences.keys().cloned().collect::<Vec<_>>();
            validate_display_selection(&ids)?;
            for preference in self.display_preferences.values() {
                preference.validate()?;
            }
        }
        for t in [self.dark_at, self.light_at] {
            if t.hour > 23 || t.minute > 59 {
                return Err("定时时间无效".into());
            }
        }
        if self.dark_at == self.light_at {
            return Err("熄屏与亮屏时间不能相同".into());
        }
        self.hotkey.validate()?;
        self.desktop_hotkey.validate()?;
        if self.desktop_trigger_enabled && self.hotkey == self.desktop_hotkey {
            return Err("全局与桌面触发热键不能相同，请修改其中一组".into());
        }
        if let Some(key) = self.physical_hotkey {
            key.validate()?;
            if key.is_mouse() {
                return Err("Windows 物理熄屏当前使用键盘组合键或 F1–F24".into());
            }
            if key == self.hotkey || (self.desktop_trigger_enabled && key == self.desktop_hotkey) {
                return Err("物理熄屏按键与模拟熄屏冲突，请选择另一组按键".into());
            }
        }
        let mut occupied = [
            Some(self.hotkey),
            self.physical_hotkey,
            self.desktop_trigger_enabled.then_some(self.desktop_hotkey),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        self.brightness_hotkeys.validate(&mut occupied)?;
        if self.vcp_hotkeys.len() > 16 {
            return Err("高级属性热键最多保存 16 组".into());
        }
        for binding in &self.vcp_hotkeys {
            binding.validate()?;
            if occupied.contains(&binding.key) {
                return Err(format!(
                    "高级属性热键 {} 与现有绑定冲突",
                    binding.key.label()
                ));
            }
            occupied.push(binding.key);
        }
        preset::validate_hotkey_bindings(&self.preset_hotkeys, &occupied)
    }
    pub fn decode(text: &str) -> Result<Self, String> {
        let mut value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("配置读取失败：{e}"))?;
        // An unpublished candidate used the double-click flag as its enable
        // preference and stored a mouse-only choice. Preserve that intent once.
        if let Some(object) = value.as_object_mut() {
            if let Some(button) = object.remove("desktop_mouse_button") {
                let key = match button.as_str() {
                    Some("left") => 0x01,
                    Some("middle") => 0x04,
                    Some("x1") => 0x05,
                    Some("x2") => 0x06,
                    _ => return Err("旧桌面鼠标按键无效，原配置已保留".into()),
                };
                let enabled = object
                    .get("desktop_double_click")
                    .cloned()
                    .unwrap_or(Value::Bool(false));
                object.entry("desktop_trigger_enabled").or_insert(enabled);
                object
                    .entry("desktop_hotkey")
                    .or_insert(serde_json::json!({"modifiers":0,"key":key}));
                object.insert("desktop_double_click".into(), Value::Bool(true));
            }
        }
        let has_explicit_physical_hotkey = value
            .as_object()
            .is_some_and(|object| object.contains_key("physical_hotkey"));
        let mut cfg: Self =
            serde_json::from_value(value).map_err(|e| format!("配置读取失败：{e}"))?;
        // Preserve legacy configs that bound Ctrl+Alt+D to simulated dim before
        // physical_hotkey gained Ctrl+Alt+D as its built-in default.
        if !has_explicit_physical_hotkey
            && cfg.physical_hotkey.is_some_and(|key| {
                key == cfg.hotkey
                    || (cfg.desktop_trigger_enabled && key == cfg.desktop_hotkey)
                    || cfg.brightness_hotkeys.keys.contains(&Some(key))
                    || cfg
                        .brightness_hotkeys
                        .sequences
                        .iter()
                        .any(|seq| seq.key == key)
                    || cfg.vcp_hotkeys.iter().any(|binding| binding.key == key)
                    || cfg.preset_hotkeys.iter().any(|binding| binding.key == key)
            })
        {
            cfg.physical_hotkey = None;
        }
        // Classic interface style has been retired; normalize all configs to
        // Windows 11 Fluent so legacy files migrate transparently.
        cfg.interface_style = InterfaceStyle::Fluent;
        // Silent launch belongs to the startup command, never manual launch.
        cfg.extra.remove("silent_start");
        cfg.validate()?;
        Ok(cfg)
    }
    /// Read either historical Rust sog.json or Python settings.json, without writing it.
    pub fn migrate(text: &str) -> Result<Self, String> {
        let v: Value =
            serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        let obj = v.as_object().ok_or("旧配置不是 JSON 对象")?;
        let mut c = Self::default();
        let boolean = |key: &str, fallback: bool| -> Result<bool, String> {
            match obj.get(key) {
                None => Ok(fallback),
                Some(Value::Bool(b)) => Ok(*b),
                Some(Value::Number(n)) if n.as_u64() == Some(0) => Ok(false),
                Some(Value::Number(n)) if n.as_u64() == Some(1) => Ok(true),
                _ => Err(format!("旧配置字段 {key} 无效")),
            }
        };
        let number = |key: &str, fallback: u32| -> Result<u32, String> {
            match obj.get(key) {
                None => Ok(fallback),
                Some(v) => v
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| format!("旧配置字段 {key} 无效")),
            }
        };
        c.dim_external = boolean("dim_external", c.dim_external)?;
        c.dim_internal = boolean("dim_internal", c.dim_internal)?;
        c.hdr_off = boolean(
            if obj.contains_key("hdr_off") {
                "hdr_off"
            } else {
                "hdr_off_when_dark"
            },
            c.hdr_off,
        )?;
        c.autostart = boolean("autostart", false)?;
        c.schedule_enabled = boolean("sched_enabled", false)?;
        c.delay_ms = number(
            if obj.contains_key("delay_ms") {
                "delay_ms"
            } else {
                "restore_delay_ms"
            },
            140,
        )?;
        c.hotkey = Hotkey {
            modifiers: number(
                if obj.contains_key("hotkey_mod") {
                    "hotkey_mod"
                } else {
                    "hotkey_mods"
                },
                3,
            )?,
            key: number("hotkey_vk", 0x53)?,
        };
        c.dim_order = match obj.get("dim_order") {
            None => DimOrder::BlackFirst,
            Some(Value::Number(n)) => match n.as_u64() {
                Some(0) => DimOrder::BlackFirst,
                Some(1) => DimOrder::DimFirst,
                Some(2) => DimOrder::Fade,
                _ => return Err("旧熄屏顺序无效".into()),
            },
            Some(Value::String(s)) => match s.as_str() {
                "black_first" => DimOrder::BlackFirst,
                "dim_first" => DimOrder::DimFirst,
                "fade" => DimOrder::Fade,
                _ => return Err("旧熄屏顺序无效".into()),
            },
            _ => return Err("旧熄屏顺序无效".into()),
        };
        c.restore_mode = match obj.get("restore_mode") {
            None => RestoreMode::Ready,
            Some(Value::Number(n)) if n.as_u64() == Some(0) => RestoreMode::Ready,
            Some(Value::Number(n)) if n.as_u64() == Some(1) => RestoreMode::Delay,
            Some(Value::String(s)) if s == "ready" => RestoreMode::Ready,
            Some(Value::String(s)) if s == "delay" => RestoreMode::Delay,
            _ => return Err("旧亮屏方式无效".into()),
        };
        c.cursor_mode = match obj.get("cursor_mode") {
            None => CursorMode::Auto,
            Some(Value::Number(n)) => match n.as_u64() {
                Some(0) => CursorMode::Auto,
                Some(1) => CursorMode::Hide,
                Some(2) => CursorMode::Keep,
                _ => return Err("旧光标策略无效".into()),
            },
            Some(Value::String(s)) => match s.as_str() {
                "auto" => CursorMode::Auto,
                "hide" => CursorMode::Hide,
                "keep" => CursorMode::Keep,
                _ => return Err("旧光标策略无效".into()),
            },
            _ => return Err("旧光标策略无效".into()),
        };
        c.close_action = match obj.get("close_action") {
            None | Some(Value::Null) => CloseAction::Hide,
            Some(Value::Number(n)) if n.as_u64() == Some(0) => CloseAction::Hide,
            Some(Value::Number(n)) if n.as_u64() == Some(1) => CloseAction::Exit,
            Some(Value::String(s)) if s == "hide" => CloseAction::Hide,
            Some(Value::String(s)) if s == "exit" => CloseAction::Exit,
            _ => return Err("旧关闭方式无效".into()),
        };
        c.dark_at = Time {
            hour: u8::try_from(number("sched_on_h", 23)?).map_err(|_| "旧小时溢出")?,
            minute: u8::try_from(number("sched_on_m", 0)?).map_err(|_| "旧分钟溢出")?,
        };
        c.light_at = Time {
            hour: u8::try_from(number("sched_off_h", 7)?).map_err(|_| "旧小时溢出")?,
            minute: u8::try_from(number("sched_off_m", 0)?).map_err(|_| "旧分钟溢出")?,
        };
        c.validate()?;
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_display_identity_matches_only_the_same_full_instance() {
        const PATH: &str = r"\\?\DISPLAY#ABC#instance#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        const WMI: &str = r"wmi:DISPLAY\ABC\INSTANCE_0";
        let ddc = format!("DDC:{PATH}");
        let sdr = format!("HDR:{}", PATH.to_ascii_lowercase());
        for (a, b) in [
            (PATH, ddc.as_str()),
            (ddc.as_str(), WMI),
            (WMI, sdr.as_str()),
            (sdr.as_str(), PATH),
            ("sim-internal", "SIM-INTERNAL"),
        ] {
            assert!(same_brightness_display(a, b));
            assert!(same_brightness_display(b, a));
        }
        assert!(!same_brightness_display(&sdr, r"wmi:DISPLAY\ABC\OTHER_0"));
        assert!(!same_brightness_display(
            &ddc,
            r"wmi:DISPLAY\ABC\INSTANCE_1"
        ));
        assert!(!same_brightness_display("ddc:DISPLAY2", "hdr:DISPLAY2"));
        assert!(!same_brightness_display("sim-external", "sim-internal"));
    }

    #[test]
    fn calibration_uses_the_full_identity_for_ddc_and_wmi() {
        let path = r"\\?\DISPLAY#ABC#instance#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let config = Config::decode(
            &serde_json::json!({
                "brightness_calibration": {
                    (path): [{"input": 50, "output": 70}]
                }
            })
            .to_string(),
        )
        .unwrap();
        assert!(config.calibration_for(&format!("ddc:{path}")).is_some());
        assert!(config
            .calibration_for(r"wmi:DISPLAY\ABC\INSTANCE_0")
            .is_some());
        assert!(config.calibration_for(r"wmi:DISPLAY\ABC\OTHER_0").is_none());
        assert!(config
            .calibration_for(r"wmi:DISPLAY\ABC\INSTANCE_1")
            .is_none());
        assert!(
            Config::decode(r#"{"brightness_calibration":{"ABC":[{"input":50,"output":70}]}}"#)
                .is_err()
        );
        let roundtrip = Config::decode(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(
            roundtrip.brightness_calibration,
            config.brightness_calibration
        );
        assert!(Config::decode("{}")
            .unwrap()
            .brightness_calibration
            .is_empty());
    }
    #[test]
    fn independent_trigger_preferences_and_all_mouse_names_persist() {
        let old = Config::decode("{}").unwrap();
        assert!(!old.desktop_trigger_enabled);
        assert_eq!(
            old.hotkey,
            Hotkey {
                modifiers: 3,
                key: 0x53
            }
        );
        assert_eq!(old.hotkey.label(), "Ctrl + Alt + S");
        assert!(old.hotkey_double_click);
        assert_eq!(
            old.physical_hotkey,
            Some(Hotkey {
                modifiers: 3,
                key: 0x44
            })
        );
        assert_eq!(
            old.physical_hotkey.map(Hotkey::label).as_deref(),
            Some("Ctrl + Alt + D")
        );
        assert!(old.physical_double_click);
        assert!(old.desktop_double_click);
        // Legacy configs binding Ctrl+Alt+D to simulated dim still load cleanly.
        let legacy_conflict = Config::decode(r#"{"hotkey":{"modifiers":3,"key":68}}"#).unwrap();
        assert_eq!(legacy_conflict.physical_hotkey, None);
        assert_eq!(
            old.desktop_hotkey,
            Hotkey {
                modifiers: 0,
                key: 5
            }
        );
        for (key, label) in [
            (1, "鼠标左键"),
            (2, "鼠标右键"),
            (4, "鼠标中键（滚轮按下）"),
            (5, "鼠标侧键 1"),
            (6, "鼠标侧键 2"),
        ] {
            let cfg = Config {
                desktop_trigger_enabled: true,
                desktop_hotkey: Hotkey { modifiers: 0, key },
                desktop_double_click: true,
                hotkey_double_click: false,
                ..old.clone()
            };
            let restored = Config::decode(&serde_json::to_string(&cfg).unwrap()).unwrap();
            assert!(restored.desktop_trigger_enabled);
            assert!(restored.desktop_double_click);
            assert!(!restored.hotkey_double_click);
            assert!(restored.desktop_hotkey.is_mouse());
            assert_eq!(restored.desktop_hotkey.label(), label);
            assert_eq!(restored.hotkey, old.hotkey);
        }
    }
    #[test]
    fn candidate_mouse_only_preferences_migrate_once_without_losing_enable_state() {
        for enabled in [false, true] {
            let cfg = Config::decode(&format!(
                "{{\"desktop_double_click\":{enabled},\"desktop_mouse_button\":\"x2\",\"unknown\":9}}"
            )).unwrap();
            assert_eq!(cfg.desktop_trigger_enabled, enabled);
            assert!(cfg.desktop_double_click);
            assert_eq!(
                cfg.desktop_hotkey,
                Hotkey {
                    modifiers: 0,
                    key: 6
                }
            );
            let stored = serde_json::to_value(&cfg).unwrap();
            assert!(stored.get("desktop_mouse_button").is_none());
            assert_eq!(stored["unknown"], 9);
        }
        assert!(Config::decode(r#"{"desktop_mouse_button":"invalid"}"#).is_err());
    }
    #[test]
    fn overlapping_enabled_triggers_are_rejected_and_mouse_modifiers_are_valid() {
        let mouse = Hotkey {
            modifiers: 2,
            key: 5,
        };
        assert!(mouse.validate().is_ok());
        assert_eq!(mouse.label(), "Ctrl + 鼠标侧键 1");
        let cfg = Config {
            hotkey: mouse,
            desktop_hotkey: mouse,
            desktop_trigger_enabled: true,
            ..Config::default()
        };
        assert!(cfg.validate().is_err());
        assert!(Config {
            desktop_trigger_enabled: false,
            ..cfg
        }
        .validate()
        .is_ok());
        assert!(Hotkey {
            modifiers: 0,
            key: 0x41
        }
        .validate()
        .is_err());
        assert!(Hotkey {
            modifiers: 16,
            key: 5
        }
        .validate()
        .is_err());
    }

    #[test]
    fn physical_display_selection_is_validated_independently() {
        let id = r"\\?\DISPLAY#ABC123#instance0#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let cfg = Config {
            selected_displays: None,
            physical_selected_displays: Some(vec![id.into()]),
            ..Config::default()
        };
        assert!(cfg.validate().is_ok());
        let duplicate = Config {
            physical_selected_displays: Some(vec![id.into(), id.to_ascii_lowercase()]),
            ..cfg
        };
        assert!(duplicate.validate().is_err());
    }
    #[test]
    fn retired_silent_preference_does_not_change_autostart_or_survive_save() {
        for autostart in [false, true] {
            for silent in [false, true] {
                let cfg = Config::decode(&format!(
                    "{{\"autostart\":{autostart},\"silent_start\":{silent},\"keep_me\":7}}"
                ))
                .unwrap();
                assert_eq!(cfg.autostart, autostart);
                let stored = serde_json::to_value(&cfg).unwrap();
                assert!(stored.get("silent_start").is_none());
                assert_eq!(stored["keep_me"], 7);
            }
        }
    }
    #[test]
    fn theme_is_compatible_with_existing_config_and_explicit_choices_persist() {
        let old = Config::decode("{\"schema_version\":1,\"extra_preference\":42}").unwrap();
        assert_eq!(old.theme, Theme::System);
        for theme in [Theme::Light, Theme::Dark, Theme::System] {
            let mut cfg = old.clone();
            cfg.theme = theme;
            let decoded = Config::decode(&serde_json::to_string(&cfg).unwrap()).unwrap();
            assert_eq!(decoded.theme, theme);
            assert_eq!(decoded.extra["extra_preference"], 42);
        }
        assert!(!Theme::Light.is_dark(true));
        assert!(Theme::Dark.is_dark(false));
        assert!(!Theme::System.is_dark(false));
        assert!(Theme::System.is_dark(true));
        assert!(Config::decode("{\"theme\":\"invalid\"}").is_err());
    }
    #[test]
    fn tray_icon_defaults_to_brand_and_persists_the_brightness_choice() {
        let mut config = Config::decode(r#"{"schema_version":1,"extra_preference":42}"#).unwrap();
        assert_eq!(config.tray_icon, TrayIconStyle::Brand);
        config.tray_icon = TrayIconStyle::Brightness;
        let encoded = serde_json::to_value(config).unwrap();
        assert_eq!(encoded["tray_icon"], "brightness");
        let decoded = Config::decode(&encoded.to_string()).unwrap();
        assert_eq!(decoded.tray_icon, TrayIconStyle::Brightness);
        assert_eq!(decoded.extra["extra_preference"], 42);
    }
    #[test]
    fn migration_keeps_real_preferences() {
        let c=Config::migrate(r#"{"dim_order":2,"restore_mode":1,"dim_internal":0,"dim_external":1,"hotkey_mod":6,"hotkey_vk":75,"delay_ms":126,"autostart":1,"cursor_mode":2,"sched_on_h":3,"sched_on_m":36}"#).unwrap();
        assert_eq!(c.dim_order, DimOrder::Fade);
        assert!(!c.dim_internal);
        assert!(c.dim_external);
        assert_eq!(c.hotkey.label(), "Ctrl + Shift + K");
        assert_eq!(c.dark_at.label(), "03:36");
        assert_eq!(c.delay_ms, 126);
        assert_eq!(
            Config::decode(&serde_json::to_string(&c).unwrap()).unwrap(),
            c
        );
    }
    #[test]
    fn reject_overflow_and_conflicting_schedule() {
        assert!(Config::migrate(r#"{"sched_on_h":256}"#).is_err());
        assert!(Config::migrate(r#"{"dim_order":256}"#).is_err());
        let mut c = Config::default();
        c.dark_at = c.light_at;
        assert!(c.validate().is_err());
        assert!(Config::decode(r#"{"schema_version":2}"#).is_err());
    }
    #[test]
    fn editing_times_accepts_chinese_and_rejects_partial_input() {
        for s in ["23:30", "2330", " 23：30 "] {
            assert_eq!(
                Time::parse(s).unwrap(),
                Time {
                    hour: 23,
                    minute: 30
                }
            );
        }
        for s in ["23:", "24:00", "10:60", "😀12", "2", "12:00:01"] {
            assert!(Time::parse(s).is_err(), "{s}");
        }
    }
    #[test]
    fn unknown_fields_survive_roundtrip() {
        let c = Config::decode(r#"{"future_preference":{"name":"原文"}}"#).unwrap();
        assert_eq!(
            Config::decode(&serde_json::to_string(&c).unwrap())
                .unwrap()
                .extra["future_preference"]["name"],
            "原文"
        );
    }

    #[test]
    fn brightness_shortcuts_default_empty_and_reject_conflicts_and_invalid_levels() {
        let mut cfg = Config::decode("{}").unwrap();
        assert_eq!(cfg.brightness_hotkeys.keys, [None; 4]);
        cfg.brightness_hotkeys.keys[0] = Some(cfg.hotkey);
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.brightness_hotkeys.keys[0] = Some(Hotkey {
            modifiers: 2,
            key: 0x87,
        });
        cfg.physical_hotkey = cfg.brightness_hotkeys.keys[0];
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.physical_hotkey = None;
        cfg.brightness_hotkeys.keys[3] = cfg.brightness_hotkeys.keys[0];
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.brightness_hotkeys.keys[3] = None;
        cfg.brightness_hotkeys.cycle_percentages =
            BrightnessHotkeys::parse_cycle("70，0, 35").unwrap();
        cfg.validate().unwrap();
        assert_eq!(
            Config::decode(&serde_json::to_string(&cfg).unwrap()).unwrap(),
            cfg
        );
        cfg.brightness_hotkeys.cycle_percentages.push(70);
        assert!(cfg.validate().unwrap_err().contains("档位"));
    }

    #[test]
    fn sequence_hotkeys_validate_and_reject_duplicate_bindings() {
        let mut cfg = Config::default();
        cfg.brightness_hotkeys
            .sequences
            .push(BrightnessHotkeySequence {
                key: Hotkey {
                    modifiers: 3,
                    key: 0x76,
                },
                actions: vec![
                    BrightnessAction::SetPercent(30),
                    BrightnessAction::OffsetPercent(10),
                ],
                selected_displays: None,
            });
        cfg.validate().unwrap();
        cfg.brightness_hotkeys
            .sequences
            .push(BrightnessHotkeySequence {
                key: Hotkey {
                    modifiers: 3,
                    key: 0x76,
                },
                actions: vec![BrightnessAction::SetPercent(50)],
                selected_displays: None,
            });
        assert!(cfg.validate().is_err());
    }

    fn vcp_hotkey(key: u32) -> VcpHotkey {
        VcpHotkey {
            key: Hotkey { modifiers: 0, key },
            device_id:
                r"\\?\DISPLAY#SIM2000#5&test&0&UID4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                    .into(),
            property: VcpProperty::Volume,
            adjustment: VcpAdjustment::OffsetRaw(-5),
        }
    }

    #[test]
    fn vcp_hotkeys_default_empty_and_serialize_signed_raw_adjustments() {
        let mut cfg = Config::decode("{}").unwrap();
        assert!(cfg.vcp_hotkeys.is_empty());
        assert!(serde_json::to_value(&cfg)
            .unwrap()
            .get("vcp_hotkeys")
            .is_none());
        cfg.vcp_hotkeys = vec![
            vcp_hotkey(0x83),
            VcpHotkey {
                property: VcpProperty::Contrast,
                adjustment: VcpAdjustment::SetRaw(255),
                ..vcp_hotkey(0x84)
            },
        ];
        let encoded = serde_json::to_value(&cfg).unwrap();
        assert_eq!(encoded["vcp_hotkeys"][0]["adjustment"]["offset_raw"], -5);
        assert_eq!(encoded["vcp_hotkeys"][1]["adjustment"]["set_raw"], 255);
        assert_eq!(Config::decode(&encoded.to_string()).unwrap(), cfg);
    }

    #[test]
    fn vcp_hotkeys_detect_conflicts_across_all_enabled_bindings() {
        let mut cfg = Config::default();
        let binding = vcp_hotkey(0x85);
        cfg.vcp_hotkeys.push(VcpHotkey {
            key: cfg.hotkey,
            ..binding.clone()
        });
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.vcp_hotkeys[0] = binding.clone();

        cfg.desktop_hotkey = binding.key;
        assert!(cfg.validate().is_ok());
        cfg.desktop_trigger_enabled = true;
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.desktop_trigger_enabled = false;

        cfg.physical_hotkey = Some(binding.key);
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.physical_hotkey = None;
        cfg.brightness_hotkeys.keys[0] = Some(binding.key);
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.brightness_hotkeys.keys[0] = None;
        cfg.brightness_hotkeys
            .sequences
            .push(BrightnessHotkeySequence {
                key: binding.key,
                actions: vec![BrightnessAction::SetPercent(25)],
                selected_displays: None,
            });
        assert!(cfg.validate().unwrap_err().contains("冲突"));
        cfg.brightness_hotkeys.sequences.clear();

        cfg.vcp_hotkeys.push(VcpHotkey {
            property: VcpProperty::Contrast,
            ..binding
        });
        assert!(cfg.validate().unwrap_err().contains("冲突"));
    }

    #[test]
    fn vcp_hotkeys_require_a_full_device_id_and_a_bounded_keyboard_action() {
        let mut cfg = Config::default();
        let binding = vcp_hotkey(0x85);
        for disallowed in [
            VcpHotkey {
                device_id: format!("ddc:{}", binding.device_id),
                ..binding.clone()
            },
            VcpHotkey {
                device_id: "DISPLAY3".into(),
                ..binding.clone()
            },
            VcpHotkey {
                property: VcpProperty::InputSource,
                ..binding.clone()
            },
            VcpHotkey {
                adjustment: VcpAdjustment::SetRaw(65536),
                ..binding.clone()
            },
            VcpHotkey {
                adjustment: VcpAdjustment::OffsetRaw(-65536),
                ..binding
            },
            vcp_hotkey(0x05),
        ] {
            cfg.vcp_hotkeys = vec![disallowed];
            assert!(cfg.validate().is_err());
        }

        cfg.vcp_hotkeys = (0x70..0x80).map(vcp_hotkey).collect();
        assert!(cfg.validate().is_ok());
        cfg.vcp_hotkeys.push(vcp_hotkey(0x80));
        assert!(cfg.validate().unwrap_err().contains("16"));
    }

    #[test]
    fn language_and_update_preferences_are_backward_compatible() {
        let legacy: Config = serde_json::from_str(r#"{"schema_version":1}"#).unwrap();
        assert_eq!(legacy.language, Language::System);
        assert_eq!(legacy.update_channel, UpdateChannel::Stable);
        assert!(!legacy.auto_check_updates);
        assert!(!legacy.auto_install_updates);
        assert!(legacy.panel_idle_release);

        let mut cfg = Config {
            language: Language::EnUs,
            update_channel: UpdateChannel::Preview,
            auto_check_updates: true,
            auto_install_updates: true,
            panel_idle_release: false,
            ..Config::default()
        };
        let encoded = serde_json::to_string(&cfg).unwrap();
        let decoded: Config = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.language, Language::EnUs);
        assert_eq!(decoded.update_channel, UpdateChannel::Preview);
        assert!(decoded.auto_check_updates);
        assert!(decoded.auto_install_updates);
        assert!(!decoded.panel_idle_release);

        // SDR white level offset must be non-zero 4-nit step; contrast offset cannot be 0.
        cfg.vcp_hotkeys = vec![VcpHotkey {
            key: Hotkey {
                modifiers: 2,
                key: 0x70,
            },
            device_id: format!("hdr:{}", vcp_hotkey(0x70).device_id),
            property: VcpProperty::SdrWhiteLevel,
            adjustment: VcpAdjustment::OffsetRaw(5),
        }];
        assert!(cfg.validate().is_err());

        cfg.vcp_hotkeys = vec![VcpHotkey {
            adjustment: VcpAdjustment::OffsetRaw(0),
            ..vcp_hotkey(0x71)
        }];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn hdr_auto_sdr_defaults_true_and_resolves_typed_modes_and_legacy_flag() {
        let path = r"\\?\DISPLAY#OLED01#5&hdr&0&UID100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let ddc_id = format!("ddc:{path}");
        let legacy = Config::decode(r#"{"schema_version":1}"#).unwrap();
        assert!(legacy.hdr_auto_sdr);
        assert!(legacy.sdr_as_main_slider_for(&ddc_id));

        let mut cfg = Config {
            hdr_auto_sdr: false,
            ..Config::default()
        };
        assert!(!cfg.sdr_as_main_slider_for(&ddc_id));

        // Legacy per-display sdr_as_main_slider=true still resolves to SdrWhiteLevel.
        cfg.display_preferences.insert(
            path.into(),
            DisplayPreference {
                sdr_as_main_slider: true,
                ..DisplayPreference::default()
            },
        );
        assert_eq!(
            cfg.display_preference_for(&ddc_id)
                .unwrap()
                .effective_hdr_brightness_mode(),
            HdrBrightnessMode::SdrWhiteLevel
        );
        assert!(cfg.sdr_as_main_slider_for(&ddc_id));
        let encoded_legacy =
            serde_json::to_value(cfg.display_preference_for(&ddc_id).unwrap()).unwrap();
        assert!(encoded_legacy.get("hdr_brightness_mode").is_none());

        // Explicit Hardware overrides both global hdr_auto_sdr=true and legacy flag.
        cfg.hdr_auto_sdr = true;
        cfg.display_preferences.insert(
            path.into(),
            DisplayPreference {
                sdr_as_main_slider: true,
                hdr_brightness_mode: HdrBrightnessMode::Hardware,
                ..DisplayPreference::default()
            },
        );
        assert_eq!(
            cfg.display_preference_for(&ddc_id)
                .unwrap()
                .effective_hdr_brightness_mode(),
            HdrBrightnessMode::Hardware
        );
        assert!(!cfg.sdr_as_main_slider_for(&ddc_id));

        // Roundtrip SdrWhiteLevel and Hardware modes cleanly.
        let roundtrip = Config::decode(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(
            roundtrip
                .display_preference_for(&ddc_id)
                .unwrap()
                .hdr_brightness_mode,
            HdrBrightnessMode::Hardware
        );
        assert!(!roundtrip.sdr_as_main_slider_for(&ddc_id));

        cfg.hdr_auto_sdr = false;
        cfg.display_preferences.insert(
            path.into(),
            DisplayPreference {
                hdr_brightness_mode: HdrBrightnessMode::SdrWhiteLevel,
                ..DisplayPreference::default()
            },
        );
        let roundtrip = Config::decode(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(!roundtrip.hdr_auto_sdr);
        assert!(roundtrip.sdr_as_main_slider_for(&ddc_id));
    }

    #[test]
    fn fluent_only_normalization_panel_material_and_guide_flags_persist() {
        let defaults = Config::default();
        assert_eq!(defaults.interface_style, InterfaceStyle::Fluent);
        assert_eq!(defaults.panel_material, PanelMaterial::Mica);
        assert_eq!(defaults.restore_mode, RestoreMode::Ready);
        assert!(defaults.dim_internal);
        assert!(!defaults.simulated_off_guide_seen);
        assert!(!defaults.physical_off_guide_seen);

        // Legacy classic configs decode cleanly and normalize to Fluent.
        let legacy = Config::decode(r#"{"schema_version":1,"interface_style":"classic"}"#).unwrap();
        assert_eq!(legacy.interface_style, InterfaceStyle::Fluent);
        assert_eq!(legacy.panel_material, PanelMaterial::Mica);

        for material in [
            PanelMaterial::Solid,
            PanelMaterial::Acrylic,
            PanelMaterial::Mica,
            PanelMaterial::MicaAlt,
        ] {
            let cfg = Config {
                panel_material: material,
                simulated_off_guide_seen: true,
                physical_off_guide_seen: true,
                ..Config::default()
            };
            let roundtrip = Config::decode(&serde_json::to_string(&cfg).unwrap()).unwrap();
            assert_eq!(roundtrip.panel_material, material);
            assert!(roundtrip.simulated_off_guide_seen);
            assert!(roundtrip.physical_off_guide_seen);
        }
    }
}
