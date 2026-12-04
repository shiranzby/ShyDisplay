use crate::{config::valid_display_id, storage};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io::ErrorKind, path::Path};

const RECOVERY_FILE: &str = "physical-recovery.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicalPower {
    On,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DdcOffMode {
    #[default]
    PowerOff,
    DpmsOff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicalPath {
    WindowsSystem,
    DdcCiVcpD6,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalDevice {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub supports_windows: bool,
    pub supports_d6: bool,
    pub power: PhysicalPower,
    pub pending: Option<PhysicalPower>,
    #[serde(default)]
    pub pending_path: Option<PhysicalPath>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalCommand {
    pub device_ids: Vec<String>,
    pub path: PhysicalPath,
    pub power: PhysicalPower,
    #[serde(default)]
    pub off_mode: DdcOffMode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalRequestResult {
    pub device_id: String,
    pub path: PhysicalPath,
    pub requested: PhysicalPower,
    pub sent: bool,
    pub confirmed: bool,
    pub reconnect_required: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalOperationResult {
    pub requests: Vec<PhysicalRequestResult>,
    pub connected_after: Vec<String>,
    pub pending_after: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicalDispatch {
    Windows,
    Ddc {
        power: PhysicalPower,
        outcome: PhysicalOperationResult,
        recovery_remaining: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        journal_error: Option<String>,
    },
}

#[derive(Deserialize, Serialize)]
struct PhysicalRecovery {
    version: u32,
    path: PhysicalPath,
    power: PhysicalPower,
    device_ids: Vec<String>,
}

fn validate_device_ids(ids: &[String]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    if ids.is_empty() {
        return Err("物理熄屏没有选择目标显示器".into());
    }
    if ids.len() > 256
        || ids
            .iter()
            .any(|id| !valid_display_id(id) || !seen.insert(id.to_ascii_lowercase()))
    {
        return Err("请选择有效且不重复的完整显示器身份（最多 256 屏）".into());
    }
    Ok(())
}

fn load_recovery(path: &Path) -> Result<Option<PhysicalRecovery>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("无法读取物理电源恢复记录：{error}")),
    };
    let record = serde_json::from_str::<PhysicalRecovery>(&text)
        .map_err(|error| format!("物理电源恢复记录损坏，原文件已保留：{error}"))?;
    if record.version != 1 || record.path != PhysicalPath::DdcCiVcpD6 {
        return Err("物理电源恢复记录的版本或路径无效，原文件已保留".into());
    }
    validate_device_ids(&record.device_ids)
        .map_err(|error| format!("物理电源恢复记录的设备身份无效，原文件已保留：{error}"))?;
    Ok(Some(record))
}

fn save_recovery(path: &Path, device_ids: Vec<String>) -> Result<(), String> {
    storage::atomic_json(
        path,
        &PhysicalRecovery {
            version: 1,
            path: PhysicalPath::DdcCiVcpD6,
            power: PhysicalPower::Off,
            device_ids,
        },
    )
}

pub fn pending_ddc_recovery(dir: &Path) -> Result<bool, String> {
    Ok(load_recovery(&dir.join(RECOVERY_FILE))?.is_some())
}

/// Restore the recorded device set before interpreting the current preference.
/// This transaction runs on the hardware worker for one application profile.
pub fn run_ddc_toggle(
    dir: &Path,
    selected: Option<&[String]>,
    off_mode: DdcOffMode,
    apply: impl FnOnce(&PhysicalCommand) -> Result<PhysicalOperationResult, String>,
) -> Result<PhysicalDispatch, String> {
    dispatch(dir, Some((selected, off_mode)), apply)
}

/// Allow an existing DDC recovery to unblock another display recovery.
/// This path cannot start a new physical power operation.
pub fn restore_ddc(
    dir: &Path,
    apply: impl FnOnce(&PhysicalCommand) -> Result<PhysicalOperationResult, String>,
) -> Result<PhysicalDispatch, String> {
    dispatch(dir, None, apply)
}

/// A dated action can run again after a restart. Unlike the tray toggle,
/// a repeated explicit Off must not wake a display.
pub fn set_ddc_power(
    dir: &Path,
    requested: PhysicalPower,
    selected: Option<&[String]>,
    off_mode: DdcOffMode,
    apply: impl FnOnce(&PhysicalCommand) -> Result<PhysicalOperationResult, String>,
) -> Result<Option<PhysicalDispatch>, String> {
    let pending = pending_ddc_recovery(dir)?;
    match requested {
        PhysicalPower::Off if !pending => run_ddc_toggle(dir, selected, off_mode, apply).map(Some),
        PhysicalPower::On if pending => restore_ddc(dir, apply).map(Some),
        _ => Ok(None),
    }
}

fn dispatch(
    dir: &Path,
    new_selection: Option<(Option<&[String]>, DdcOffMode)>,
    apply: impl FnOnce(&PhysicalCommand) -> Result<PhysicalOperationResult, String>,
) -> Result<PhysicalDispatch, String> {
    let path = dir.join(RECOVERY_FILE);
    let (power, device_ids, off_mode) = match load_recovery(&path)? {
        // Older builds also wrote "on" before a restore finished.
        Some(record) => (PhysicalPower::On, record.device_ids, DdcOffMode::default()),
        None => match new_selection {
            None => return Err("没有可恢复的逐屏物理电源记录，请先完成模拟熄屏恢复".into()),
            Some((None, _)) => return Ok(PhysicalDispatch::Windows),
            Some((Some(ids), off_mode)) => {
                validate_device_ids(ids)?;
                save_recovery(&path, ids.to_vec())
                    .map_err(|error| format!("物理电源恢复记录保存失败：{error}"))?;
                (PhysicalPower::Off, ids.to_vec(), off_mode)
            }
        },
    };
    let command = PhysicalCommand {
        device_ids,
        path: PhysicalPath::DdcCiVcpD6,
        power,
        off_mode,
    };
    let outcome =
        apply(&command).map_err(|error| format!("物理电源请求失败，原恢复记录已保留：{error}"))?;
    let mut recovery_remaining = command
        .device_ids
        .iter()
        .filter(|id| needs_recovery(id, &command, &outcome))
        .cloned()
        .collect::<Vec<_>>();
    let update = if recovery_remaining.is_empty() {
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("无法清除物理电源恢复记录：{error}")),
        }
    } else if recovery_remaining.len() == command.device_ids.len() {
        Ok(())
    } else {
        save_recovery(&path, recovery_remaining.clone())
            .map_err(|error| format!("无法更新物理电源恢复记录：{error}"))
    };
    let journal_error = update.err();
    if journal_error.is_some() {
        recovery_remaining = command.device_ids;
    }
    Ok(PhysicalDispatch::Ddc {
        power,
        outcome,
        recovery_remaining,
        journal_error,
    })
}

fn response_matches(id: &str, response_id: &str) -> bool {
    let bare = match response_id.get(..4) {
        Some(prefix) if prefix.eq_ignore_ascii_case("ddc:") => &response_id[4..],
        _ => response_id,
    };
    id.eq_ignore_ascii_case(bare)
}

fn needs_recovery(id: &str, command: &PhysicalCommand, outcome: &PhysicalOperationResult) -> bool {
    let mut matching = outcome
        .requests
        .iter()
        .filter(|request| response_matches(id, &request.device_id));
    let Some(request) = matching.next() else {
        return true;
    };
    if matching.next().is_some()
        || request.path != command.path
        || request.requested != command.power
        || request.reconnect_required
        || outcome
            .pending_after
            .iter()
            .any(|pending| response_matches(id, pending))
    {
        return true;
    }
    match command.power {
        PhysicalPower::On => !request.confirmed || request.error.is_some(),
        PhysicalPower::Off => {
            if request.sent {
                return true;
            }
            // With no dispatch, preserve the record if the reply gives neither
            // a definite device state nor a definite pre-dispatch failure.
            !matches!(
                (request.confirmed, &request.error),
                (true, None) | (false, Some(_))
            )
        }
    }
}

impl PhysicalDevice {
    fn supports(&self, path: PhysicalPath) -> bool {
        match path {
            PhysicalPath::WindowsSystem => self.supports_windows,
            PhysicalPath::DdcCiVcpD6 => self.supports_d6,
        }
    }
}

pub fn apply(
    devices: &mut [PhysicalDevice],
    command: &PhysicalCommand,
) -> Result<PhysicalOperationResult, String> {
    if command.device_ids.is_empty() {
        return Err("物理熄屏没有选择目标显示器".into());
    }
    let mut seen = BTreeSet::new();
    if command
        .device_ids
        .iter()
        .any(|id| !seen.insert(id.to_ascii_lowercase()))
    {
        return Err("物理熄屏目标包含重复显示器身份".into());
    }
    let mut requests = Vec::with_capacity(command.device_ids.len());
    for id in &command.device_ids {
        let Some(device) = devices
            .iter_mut()
            .find(|device| device.id.eq_ignore_ascii_case(id))
        else {
            requests.push(PhysicalRequestResult {
                device_id: id.clone(),
                path: command.path,
                requested: command.power,
                sent: false,
                confirmed: false,
                reconnect_required: false,
                error: Some("目标显示器不存在".into()),
            });
            continue;
        };
        if !device.supports(command.path) {
            requests.push(PhysicalRequestResult {
                device_id: id.clone(),
                path: command.path,
                requested: command.power,
                sent: false,
                confirmed: false,
                reconnect_required: false,
                error: Some("显示器不支持所选物理电源路径".into()),
            });
            continue;
        }
        if !device.connected {
            device.pending = Some(command.power);
            device.pending_path = Some(command.path);
            requests.push(PhysicalRequestResult {
                device_id: id.clone(),
                path: command.path,
                requested: command.power,
                sent: false,
                confirmed: false,
                reconnect_required: true,
                error: Some("显示器当前未连接，已保留待重连请求".into()),
            });
            continue;
        }
        let sent = device.power != command.power;
        let power_dispatched = sent
            && command.path == PhysicalPath::DdcCiVcpD6
            && command.power == PhysicalPower::Off
            && command.off_mode == DdcOffMode::PowerOff;
        device.power = command.power;
        device.pending = None;
        device.pending_path = None;
        requests.push(PhysicalRequestResult {
            device_id: id.clone(),
            path: command.path,
            requested: command.power,
            sent,
            confirmed: !power_dispatched,
            reconnect_required: power_dispatched,
            error: None,
        });
    }
    Ok(snapshot(devices, requests))
}

pub fn reconnect(devices: &mut [PhysicalDevice], ids: &[String]) -> PhysicalOperationResult {
    let requested = ids
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut requests = Vec::new();
    for device in devices.iter_mut() {
        if requested.contains(&device.id.to_ascii_lowercase()) {
            device.connected = true;
            let pending = device.pending.take();
            let path = device
                .pending_path
                .take()
                .unwrap_or(PhysicalPath::DdcCiVcpD6);
            if let Some(power) = pending {
                device.power = power;
            }
            requests.push(PhysicalRequestResult {
                device_id: device.id.clone(),
                path,
                requested: pending.unwrap_or(device.power),
                sent: false,
                confirmed: pending.is_some(),
                reconnect_required: false,
                error: None,
            });
        }
    }
    snapshot(devices, requests)
}

fn snapshot(
    devices: &[PhysicalDevice],
    requests: Vec<PhysicalRequestResult>,
) -> PhysicalOperationResult {
    PhysicalOperationResult {
        requests,
        connected_after: devices
            .iter()
            .filter(|device| device.connected)
            .map(|device| device.id.clone())
            .collect(),
        pending_after: devices
            .iter()
            .filter(|device| device.pending.is_some())
            .map(|device| device.id.clone())
            .collect(),
    }
}

pub fn simulation_devices() -> Vec<PhysicalDevice> {
    [
        ("模拟同型号外屏", true),
        ("模拟同型号外屏", true),
        ("模拟同型号外屏", true),
        ("模拟内置屏", false),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (name, supports_d6))| PhysicalDevice {
        id: format!(
            r"\\?\DISPLAY#SIM2000#5&test&{index}&UID4100#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}"
        ),
        name: name.into(),
        connected: true,
        supports_windows: true,
        supports_d6,
        power: PhysicalPower::On,
        pending: None,
        pending_path: None,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = r"\\?\DISPLAY#SIM2000#5&test&0&UID4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const B: &str = r"\\?\DISPLAY#SIM2000#5&test&1&UID4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const C: &str = r"\\?\DISPLAY#SIM2000#5&test&2&UID4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn transaction_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../.local")
            .join(format!(
                "physical-transaction-test-{}-{}",
                std::process::id(),
                storage::test_sequence()
            ))
    }

    fn expect_ddc(dispatch: PhysicalDispatch, expected_power: PhysicalPower) -> Vec<String> {
        let PhysicalDispatch::Ddc {
            power,
            recovery_remaining,
            journal_error,
            ..
        } = dispatch
        else {
            panic!("expected a DDC operation");
        };
        assert_eq!(power, expected_power);
        assert_eq!(journal_error, None);
        recovery_remaining
    }

    #[test]
    fn toggle_recovers_only_the_recorded_devices_and_resumes_after_partial_restore() {
        let dir = transaction_dir();
        let path = dir.join(RECOVERY_FILE);
        let initial = [A.to_owned(), B.to_owned()];
        let changed = [C.to_owned()];
        let mut devices = simulation_devices();

        let windows = run_ddc_toggle(&dir, None, DdcOffMode::PowerOff, |_| {
            panic!("no DDC selection")
        })
        .unwrap();
        assert!(matches!(windows, PhysicalDispatch::Windows));
        assert!(restore_ddc(&dir, |_| panic!("no journal to restore")).is_err());
        assert!(
            run_ddc_toggle(&dir, Some(&[]), DdcOffMode::PowerOff, |_| panic!(
                "empty selection"
            ))
            .is_err()
        );
        let dimmed = run_ddc_toggle(&dir, Some(&initial), DdcOffMode::PowerOff, |command| {
            assert_eq!(load_recovery(&path).unwrap().unwrap().device_ids, initial);
            apply(&mut devices, command)
        })
        .unwrap();
        assert_eq!(expect_ddc(dimmed, PhysicalPower::Off), initial);
        assert_eq!(devices[2].power, PhysicalPower::On);

        devices[1].connected = false;
        let partial = run_ddc_toggle(&dir, Some(&changed), DdcOffMode::DpmsOff, |command| {
            assert_eq!(command.device_ids, initial);
            let mut result = apply(&mut devices, command)?;
            result.requests[0].device_id = format!("DDC:{}", A.to_ascii_lowercase());
            Ok(result)
        })
        .unwrap();
        assert_eq!(expect_ddc(partial, PhysicalPower::On), [B]);
        assert_eq!(load_recovery(&path).unwrap().unwrap().device_ids, [B]);
        assert_eq!(devices[0].power, PhysicalPower::On);
        assert_eq!(devices[1].power, PhysicalPower::Off);

        devices[1].connected = true;
        let restored = restore_ddc(&dir, |command| {
            assert_eq!(command.device_ids, [B]);
            apply(&mut devices, command)
        })
        .unwrap();
        assert!(expect_ddc(restored, PhysicalPower::On).is_empty());
        assert!(!pending_ddc_recovery(&dir).unwrap());
        assert_eq!(devices[1].power, PhysicalPower::On);
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn journal_accepts_legacy_restore_and_preserves_uncertain_or_invalid_records() {
        let dir = transaction_dir();
        let path = dir.join(RECOVERY_FILE);
        let previous = serde_json::json!({
            "version": 1,
            "path": "ddc_ci_vcp_d6",
            "power": "on",
            "generation": 4,
            "device_ids": [A, B, C]
        });
        storage::atomic_json(&path, &previous).unwrap();
        let remaining = run_ddc_toggle(&dir, None, DdcOffMode::PowerOff, |command| {
            assert_eq!(command.device_ids, [A, B, C]);
            assert_eq!(command.power, PhysicalPower::On);
            let response = |id: &str, path| PhysicalRequestResult {
                device_id: id.into(),
                path,
                requested: PhysicalPower::On,
                sent: true,
                confirmed: true,
                reconnect_required: false,
                error: None,
            };
            Ok(PhysicalOperationResult {
                requests: vec![
                    response(A, PhysicalPath::WindowsSystem),
                    response(B, PhysicalPath::DdcCiVcpD6),
                    response(B, PhysicalPath::DdcCiVcpD6),
                ],
                connected_after: Vec::new(),
                pending_after: Vec::new(),
            })
        })
        .unwrap();
        assert_eq!(expect_ddc(remaining, PhysicalPower::On), [A, B, C]);
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, previous);

        let mut broken = previous;
        broken["device_ids"] = serde_json::json!([A, A.to_ascii_lowercase()]);
        storage::atomic_json(&path, &broken).unwrap();
        let original_bytes = fs::read(&path).unwrap();
        assert!(pending_ddc_recovery(&dir).is_err());
        assert!(
            run_ddc_toggle(&dir, Some(&[C.into()]), DdcOffMode::PowerOff, |_| panic!(
                "invalid journal"
            ))
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn selected_devices_are_powered_independently() {
        let mut devices = simulation_devices();
        let result = apply(
            &mut devices,
            &PhysicalCommand {
                device_ids: vec![A.into()],
                path: PhysicalPath::DdcCiVcpD6,
                power: PhysicalPower::Off,
                off_mode: DdcOffMode::DpmsOff,
            },
        )
        .unwrap();
        assert!(result.requests[0].confirmed);
        assert_eq!(devices[0].power, PhysicalPower::Off);
        assert_eq!(devices[1].power, PhysicalPower::On);
    }

    #[test]
    fn unsupported_and_disconnected_targets_remain_pending() {
        let mut devices = simulation_devices();
        let internal = devices[3].id.clone();
        devices[0].connected = false;
        devices[1].connected = false;
        devices[2].connected = false;
        let result = apply(
            &mut devices,
            &PhysicalCommand {
                device_ids: vec![A.into(), internal.clone()],
                path: PhysicalPath::DdcCiVcpD6,
                power: PhysicalPower::Off,
                off_mode: DdcOffMode::PowerOff,
            },
        )
        .unwrap();
        assert!(result.requests[0].reconnect_required);
        assert!(result.requests[1].error.is_some());
        assert_eq!(result.pending_after, [A]);
        let reconnected = reconnect(&mut devices, &[A.into()]);
        assert_eq!(reconnected.connected_after, [A.to_string(), internal]);
    }

    #[test]
    fn empty_or_duplicate_targets_are_rejected() {
        let mut devices = simulation_devices();
        assert!(apply(
            &mut devices,
            &PhysicalCommand {
                device_ids: vec![],
                path: PhysicalPath::WindowsSystem,
                power: PhysicalPower::Off,
                off_mode: DdcOffMode::PowerOff,
            }
        )
        .is_err());
        assert!(apply(
            &mut devices,
            &PhysicalCommand {
                device_ids: vec![A.into(), A.to_ascii_lowercase()],
                path: PhysicalPath::WindowsSystem,
                power: PhysicalPower::Off,
                off_mode: DdcOffMode::PowerOff,
            }
        )
        .is_err());
    }

    #[test]
    fn reconnect_preserves_the_path_that_created_pending_request() {
        let mut devices = simulation_devices();
        devices[0].connected = false;
        let pending = apply(
            &mut devices,
            &PhysicalCommand {
                device_ids: vec![A.into()],
                path: PhysicalPath::WindowsSystem,
                power: PhysicalPower::Off,
                off_mode: DdcOffMode::PowerOff,
            },
        )
        .unwrap();
        assert!(pending.requests[0].reconnect_required);
        let reconnected = reconnect(&mut devices, &[A.to_ascii_lowercase()]);
        assert_eq!(reconnected.requests[0].path, PhysicalPath::WindowsSystem);
        assert!(reconnected.requests[0].confirmed);
    }
}
