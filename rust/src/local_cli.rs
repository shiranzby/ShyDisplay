//! Parse local Twinkle Tray commands and resolve them against a caller-owned display snapshot.
use serde::Serialize;
use sog::{
    brightness::{BrightnessAction, BrightnessCommand},
    config::valid_display_id,
    engine::{Device, Kind},
    vcp::{VcpAdjustment, VcpAdjustmentCommand, VcpProperty},
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum MonitorSelector {
    All,
    Number(usize),
    Id(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LocalOperation {
    List,
    Brightness(BrightnessAction),
    Vcp(VcpProperty, VcpAdjustment),
    UseTime,
    Present,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalPresentation {
    pub(crate) panel: bool,
    pub(crate) overlay: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalRequest {
    pub(crate) operation: LocalOperation,
    pub(crate) presentation: LocalPresentation,
    selector: Option<MonitorSelector>,
}

#[derive(Default)]
pub(crate) struct LocalCliArgs {
    operation: Option<LocalOperation>,
    selector: Option<MonitorSelector>,
    presentation: LocalPresentation,
}

#[derive(Debug, Serialize)]
pub(crate) struct ListedDisplay<'a> {
    pub(crate) monitor_num: usize,
    #[serde(flatten)]
    pub(crate) device: &'a Device,
}

#[derive(Debug)]
pub(crate) enum LocalIntent<'a> {
    List(Vec<ListedDisplay<'a>>),
    Brightness(BrightnessCommand),
    Vcp(VcpAdjustmentCommand),
    UseTime,
    Present,
}

#[derive(Clone, Copy)]
enum Flag {
    List,
    MonitorNum,
    MonitorId,
    Set,
    Offset,
    All,
    Vcp,
    Panel,
    Overlay,
    UseTime,
    Udp,
}

fn flag(arg: &str) -> Option<(Flag, Option<&str>)> {
    let (name, value) = arg
        .split_once('=')
        .map_or((arg, None), |(name, value)| (name, Some(value)));
    let flag = match name.to_ascii_lowercase().as_str() {
        "--list" => Flag::List,
        "--monitornum" => Flag::MonitorNum,
        "--monitorid" => Flag::MonitorId,
        "--set" => Flag::Set,
        "--offset" => Flag::Offset,
        "--all" => Flag::All,
        "--vcp" => Flag::Vcp,
        "--panel" => Flag::Panel,
        "--overlay" => Flag::Overlay,
        "--usetime" => Flag::UseTime,
        "--udp" => Flag::Udp,
        _ => return None,
    };
    Some((flag, value))
}

pub(crate) fn is_local_arg(arg: &str) -> bool {
    flag(arg).is_some()
}

pub(crate) fn parse_flags(flags: Vec<String>) -> Result<Option<LocalRequest>, String> {
    let mut parser = LocalCliArgs::default();
    let mut flags = flags.into_iter();
    while let Some(flag) = flags.next() {
        if !parser.take_arg(&flag, &mut flags)? {
            return Err(format!("不是本机命令参数：{flag}"));
        }
    }
    parser.finish()
}

impl LocalCliArgs {
    /// Consume one compatibility flag from the common application argument parser.
    pub(crate) fn take_arg(
        &mut self,
        arg: &str,
        remaining: &mut impl Iterator<Item = String>,
    ) -> Result<bool, String> {
        let Some((flag, inline)) = flag(arg) else {
            return Ok(false);
        };
        let needs_value = matches!(
            flag,
            Flag::MonitorNum | Flag::MonitorId | Flag::Set | Flag::Offset | Flag::Vcp
        );
        let value = match (needs_value, inline) {
            (true, Some(value)) => value.to_owned(),
            (true, None) => remaining
                .next()
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| format!("{arg} 缺少值"))?,
            (false, Some(_)) => return Err(format!("{arg} 是开关参数")),
            (false, None) => String::new(),
        };
        let value = unquote(&value);
        match flag {
            Flag::List => self.set_operation(LocalOperation::List)?,
            Flag::MonitorNum => {
                let number = value
                    .parse::<usize>()
                    .ok()
                    .filter(|&number| number != 0)
                    .ok_or("--MonitorNum 需要从 1 开始的整数")?;
                self.set_selector(MonitorSelector::Number(number))?;
            }
            Flag::MonitorId => {
                if value.is_empty()
                    || value.starts_with('@')
                    || value.len() > 1024
                    || value.chars().any(char::is_control)
                {
                    return Err("--MonitorID 需要有效的设备身份或唯一片段".into());
                }
                self.set_selector(MonitorSelector::Id(value.into()))?;
            }
            Flag::Set => {
                let level = value
                    .parse::<u32>()
                    .ok()
                    .filter(|&level| level <= 100)
                    .ok_or("--Set 需要 0 到 100 的整数百分比")?;
                self.set_operation(LocalOperation::Brightness(BrightnessAction::SetPercent(
                    level,
                )))?;
            }
            Flag::Offset => {
                let delta = value
                    .parse::<i32>()
                    .ok()
                    .filter(|delta| (-100..=100).contains(delta))
                    .ok_or("--Offset 需要 -100 到 100 的整数百分比点")?;
                self.set_operation(LocalOperation::Brightness(BrightnessAction::OffsetPercent(
                    delta,
                )))?;
            }
            Flag::All => self.set_selector(MonitorSelector::All)?,
            Flag::Vcp => self.set_operation(parse_vcp(value)?)?,
            Flag::Panel => self.presentation.panel = true,
            Flag::Overlay => self.presentation.overlay = true,
            Flag::UseTime => self.set_operation(LocalOperation::UseTime)?,
            Flag::Udp => return Err("只支持本机命令，不能使用 --UDP".into()),
        }
        Ok(true)
    }

    fn set_selector(&mut self, selector: MonitorSelector) -> Result<(), String> {
        if self.selector.is_some() {
            return Err("请选择且只选择一个屏幕范围：--MonitorNum、--MonitorID 或 --All".into());
        }
        self.selector = Some(selector);
        Ok(())
    }

    fn set_operation(&mut self, operation: LocalOperation) -> Result<(), String> {
        if self.operation.is_some() {
            return Err(
                "每条命令只能指定一个操作：--List、--Set、--Offset、--VCP 或 --UseTime".into(),
            );
        }
        self.operation = Some(operation);
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Option<LocalRequest>, String> {
        let present = self.presentation.panel || self.presentation.overlay;
        let operation = match self.operation {
            Some(operation) => operation,
            None if self.selector.is_some() => return Err("请指定 --Set、--Offset 或 --VCP".into()),
            None if present => LocalOperation::Present,
            None => return Ok(None),
        };
        match (&operation, &self.selector) {
            (LocalOperation::Brightness(_) | LocalOperation::Vcp(..), None) => {
                return Err("亮度或属性操作需要 --MonitorNum、--MonitorID 或 --All".into());
            }
            (LocalOperation::Vcp(..), Some(MonitorSelector::All)) => {
                return Err("--VCP 需要用 --MonitorNum 或 --MonitorID 指定一台外接显示器".into());
            }
            (LocalOperation::List | LocalOperation::UseTime, Some(_)) => {
                return Err("--List 和 --UseTime 各自决定屏幕范围，无需另选显示器".into());
            }
            (LocalOperation::List, None) if present => {
                return Err("--List 只列出显示器，请单独使用 --Panel 或 --Overlay".into());
            }
            _ => {}
        }
        Ok(Some(LocalRequest {
            operation,
            presentation: self.presentation,
            selector: self.selector,
        }))
    }
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .map(str::trim)
        .unwrap_or(value)
}

fn parse_unsigned(value: &str) -> Option<u16> {
    let value = value.trim();
    if value.starts_with('+') {
        return None;
    }
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        if hex.starts_with('+') {
            return None;
        }
        u16::from_str_radix(hex, 16).ok()
    } else {
        value.parse().ok()
    }
}

fn parse_vcp(value: &str) -> Result<LocalOperation, String> {
    let (code, value) = value
        .split_once(':')
        .ok_or("--VCP 需要代码和原始值，例如 --VCP=0x12:75")?;
    let code = parse_unsigned(code)
        .and_then(|code| u8::try_from(code).ok())
        .ok_or("VCP 代码须为 0 到 255 的十进制数或十六进制数")?;
    let property = match code {
        0x12 | 0x62 => VcpProperty::from_code(code),
        0x10 => return Err("使用 --Set 或 --Offset 调整亮度".into()),
        0x60 | 0xf4 => return Err("输入源请从高级显示属性调整".into()),
        0xd6 => return Err("电源状态请用物理熄屏和亮屏".into()),
        _ => {
            return Err(format!(
                "本机 --VCP 不接受 0x{code:02X}，支持对比度和显示器音量"
            ))
        }
    };
    let value = u32::from(parse_unsigned(value).ok_or("VCP 原始值须为 0 到 65535")?);
    Ok(LocalOperation::Vcp(property, VcpAdjustment::SetRaw(value)))
}

impl LocalRequest {
    /// `devices` is already sorted by the app's display order and bound to the
    /// current topology. Both listing and numeric selection use that same order.
    pub(crate) fn resolve<'a>(&self, devices: &'a [Device]) -> Result<LocalIntent<'a>, String> {
        let controllable = || devices.iter().filter(|device| device.kind != Kind::Hdr);
        match &self.operation {
            LocalOperation::List => Ok(LocalIntent::List(
                controllable()
                    .enumerate()
                    .map(|(index, device)| ListedDisplay {
                        monitor_num: index + 1,
                        device,
                    })
                    .collect(),
            )),
            LocalOperation::Present => Ok(LocalIntent::Present),
            LocalOperation::UseTime => Ok(LocalIntent::UseTime),
            LocalOperation::Brightness(action) => {
                let device_ids = select(self.selector.as_ref(), controllable())?
                    .into_iter()
                    .map(|device| device.id.clone())
                    .collect();
                Ok(LocalIntent::Brightness(BrightnessCommand {
                    device_ids,
                    property: "brightness".into(),
                    action: action.clone(),
                }))
            }
            LocalOperation::Vcp(property, adjustment) => {
                let selected = select(self.selector.as_ref(), controllable())?;
                let [device] = selected.as_slice() else {
                    return Err("--VCP 需要指定一台外接显示器".into());
                };
                if device.kind != Kind::External
                    || !device.id.strip_prefix("ddc:").is_some_and(valid_display_id)
                {
                    return Err("--VCP 仅支持有完整 DDC/CI 身份的外接显示器".into());
                }
                Ok(LocalIntent::Vcp(VcpAdjustmentCommand {
                    device_id: device.id.clone(),
                    property: *property,
                    adjustment: *adjustment,
                }))
            }
        }
    }
}

fn select<'a>(
    selector: Option<&MonitorSelector>,
    mut devices: impl Iterator<Item = &'a Device>,
) -> Result<Vec<&'a Device>, String> {
    match selector {
        Some(MonitorSelector::All) => {
            let devices = devices.collect::<Vec<_>>();
            if devices.is_empty() {
                return Err("当前没有可调光的显示器".into());
            }
            Ok(devices)
        }
        Some(MonitorSelector::Number(number)) => devices
            .nth(number - 1)
            .map(|device| vec![device])
            .ok_or_else(|| format!("没有编号为 {number} 的显示器，请先用 --List 查看当前编号")),
        Some(MonitorSelector::Id(id)) => {
            let id = id.to_ascii_lowercase();
            let mut exact = Vec::new();
            let mut partial = Vec::new();
            for device in devices {
                let candidate = device.id.to_ascii_lowercase();
                if candidate == id {
                    exact.push(device);
                } else if candidate.contains(&id) {
                    partial.push(device);
                }
            }
            let matches = if exact.is_empty() { partial } else { exact };
            match matches.len() {
                0 => Err("显示器身份未匹配，请先用 --List 查看当前设备".into()),
                1 => Ok(matches),
                _ => Err("显示器身份匹配到多台设备，请用 --List 核对完整身份".into()),
            }
        }
        None => Err("缺少显示器范围".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXTERNAL: &str =
        r"ddc:\\?\DISPLAY#DELL01#A&UID2353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const EXTERNAL_2: &str =
        r"ddc:\\?\DISPLAY#DELL01#B&UID2363#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const INTERNAL: &str = r"wmi:DISPLAY\BOE01\C_0";

    fn displays() -> Vec<Device> {
        [
            (INTERNAL, Kind::Internal),
            ("hdr:external-sdr", Kind::Hdr),
            (EXTERNAL, Kind::External),
            (EXTERNAL_2, Kind::External),
        ]
        .into_iter()
        .map(|(id, kind)| Device {
            id: id.into(),
            name: id.into(),
            kind,
            access: Default::default(),
            min: 0,
            value: 50,
            max: 100,
        })
        .collect()
    }

    fn parse(args: &[&str]) -> Result<Option<LocalRequest>, String> {
        let mut parser = LocalCliArgs::default();
        let mut args = args.iter().map(|value| (*value).to_owned());
        while let Some(arg) = args.next() {
            assert!(is_local_arg(&arg));
            assert!(parser.take_arg(&arg, &mut args)?);
        }
        parser.finish()
    }

    #[test]
    fn list_and_number_follow_the_same_native_order_and_ignore_hdr_auxiliary_entries() {
        let devices = displays();
        let list = parse(&["--LIST"]).unwrap().unwrap();
        let LocalIntent::List(list) = list.resolve(&devices).unwrap() else {
            panic!("expected list")
        };
        assert_eq!(
            list.iter()
                .map(|item| (item.monitor_num, item.device.id.as_str()))
                .collect::<Vec<_>>(),
            [(1, INTERNAL), (2, EXTERNAL), (3, EXTERNAL_2)]
        );
        let request = parse(&["--MonitorNum", "2", "--Offset=-30", "--Overlay"])
            .unwrap()
            .unwrap();
        assert!(request.presentation.overlay);
        let LocalIntent::Brightness(command) = request.resolve(&devices).unwrap() else {
            panic!("expected brightness command")
        };
        assert_eq!(command.device_ids, [EXTERNAL]);
        assert_eq!(command.action, BrightnessAction::OffsetPercent(-30));
    }

    #[test]
    fn id_selection_requires_a_unique_match_and_preserves_full_identity() {
        let devices = displays();
        for id in [EXTERNAL, "uid2353"] {
            let request = parse(&["--MonitorID", id, "--Set", "0"]).unwrap().unwrap();
            let LocalIntent::Brightness(command) = request.resolve(&devices).unwrap() else {
                panic!("expected brightness command")
            };
            assert_eq!(command.device_ids, [EXTERNAL]);
            assert_eq!(command.action, BrightnessAction::SetPercent(0));
        }
        for id in ["dell01", "missing"] {
            assert!(parse(&["--MonitorID", id, "--Set=30"])
                .unwrap()
                .unwrap()
                .resolve(&devices)
                .is_err());
        }
        let all = parse(&["--All", "--Set=40"]).unwrap().unwrap();
        let LocalIntent::Brightness(command) = all.resolve(&devices).unwrap() else {
            panic!("expected brightness command")
        };
        assert_eq!(command.device_ids, [INTERNAL, EXTERNAL, EXTERNAL_2]);
        assert!(all.resolve(&[]).is_err());
    }

    #[test]
    fn vcp_only_accepts_verified_worker_properties_on_one_external_display() {
        let devices = displays();
        for (flag, property, value) in [
            ("--VCP=\"0X12:0x0100\"", VcpProperty::Contrast, 256),
            ("--VCP=98:0", VcpProperty::Volume, 0),
        ] {
            let request = parse(&["--MonitorNum=2", flag]).unwrap().unwrap();
            let LocalIntent::Vcp(command) = request.resolve(&devices).unwrap() else {
                panic!("expected VCP command")
            };
            assert_eq!(command.device_id, EXTERNAL);
            assert_eq!(command.property, property);
            assert_eq!(command.adjustment, VcpAdjustment::SetRaw(value));
        }
        assert!(parse(&["--MonitorNum=1", "--VCP=0x12:75"])
            .unwrap()
            .unwrap()
            .resolve(&devices)
            .is_err());
        for flag in [
            "--VCP=0xd6:5",
            "--VCP=0x60:15",
            "--VCP=0xf4:15",
            "--VCP=0x10:80",
            "--VCP=0xe1:1",
            "--VCP=0x12:65536",
            "--VCP=0x12:20:30",
        ] {
            assert!(parse(&["--MonitorNum=2", flag]).is_err(), "{flag}");
        }
        assert!(parse(&["--All", "--VCP=0x12:75"]).is_err());
    }

    #[test]
    fn conflicts_and_invalid_values_fail_before_resolution() {
        assert!(parse(&[]).unwrap().is_none());
        for args in [
            &["--all"][..],
            &["--set=10"][..],
            &["--set=101", "--all"][..],
            &["--offset=-101", "--all"][..],
            &["--monitornum=0", "--set=10"][..],
            &["--monitorid=", "--set=50"][..],
            &["--monitornum=1", "--all", "--set=10"][..],
            &["--set=20", "--offset=-1", "--all"][..],
            &["--list", "--overlay"][..],
            &["--useTime", "--all"][..],
            &["--set", "--all"][..],
            &["--udp"][..],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(!is_local_arg("--list-file"));
        assert!(!is_local_arg("--brightness-command"));
    }

    #[test]
    fn presentation_and_time_rules_need_no_display_selection() {
        let panel = parse(&["--Panel", "--Overlay"]).unwrap().unwrap();
        assert_eq!(
            panel.presentation,
            LocalPresentation {
                panel: true,
                overlay: true
            }
        );
        assert!(matches!(panel.resolve(&[]).unwrap(), LocalIntent::Present));
        let time = parse(&["--UseTime", "--Overlay"]).unwrap().unwrap();
        assert!(time.presentation.overlay);
        assert!(matches!(time.resolve(&[]).unwrap(), LocalIntent::UseTime));
    }
}
