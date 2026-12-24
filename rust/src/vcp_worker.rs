use crate::vcp_editor;
use sog::{
    config::valid_display_id,
    native::Native,
    storage,
    vcp::{
        apply_vcp, apply_vcp_adjustment, is_custom_vcp_code, parse_capabilities, recover_vcp,
        VcpAdjustment, VcpAdjustmentCommand, VcpBackend, VcpCommand, VcpConfirmation, VcpProperty,
        VcpReadback, VcpReading, VcpRecovery, VcpReport,
    },
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const SIM_DISPLAY: &str =
    r"\\?\DISPLAY#SIM1000#5&test&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
const SIM_OTHER_DISPLAY: &str =
    r"\\?\DISPLAY#SIM1000#5&test&1&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

#[derive(Clone, Copy, Debug)]
pub(crate) enum Action {
    Editor(vcp_editor::Request),
    Adjust {
        property: VcpProperty,
        adjustment: VcpAdjustment,
    },
}

pub(crate) struct Request {
    pub device_id: String,
    pub request: Action,
    pub binding: Arc<AtomicBool>,
}

pub(crate) struct Worker {
    dir: PathBuf,
    test: bool,
    restrict_id: Option<String>,
    simulated: BTreeMap<String, SimVcp>,
}

impl Worker {
    pub(crate) fn new(dir: PathBuf, test: bool, restrict_id: Option<String>) -> Self {
        Self {
            dir,
            test,
            restrict_id,
            simulated: BTreeMap::new(),
        }
    }

    pub(crate) fn handle(&mut self, request: &Request) -> vcp_editor::Update {
        let device_id = device_id(request);
        self.operation(&device_id, request)
            .unwrap_or_else(|error| self.failed(request, error))
    }

    pub(crate) fn failed(&self, request: &Request, error: String) -> vcp_editor::Update {
        let pending = load_pending(&self.dir).ok().flatten();
        let device_id = device_id(request);
        let local_pending = pending
            .as_ref()
            .filter(|record| record.device_id.eq_ignore_ascii_case(&device_id));
        let message = match local_pending.map(|record| record.property) {
            Some(VcpProperty::InputSource) => format!(
                "{error}。输入源原值已保留。显示器离线时，可先用显示器按键切回，再选择这台显示器恢复。"
            ),
            Some(_) if matches!(request.request, Action::Adjust { .. }) => format!(
                "{error}。原值已保留，可在「显示器 → 高级显示属性」恢复。"
            ),
            _ => recovery_message(error.clone(), pending.as_ref(), &device_id),
        };
        vcp_editor::Update {
            report: Err(error),
            writable: Vec::new(),
            pending: pending_code(pending.as_ref(), &device_id),
            message,
        }
    }

    fn operation(
        &mut self,
        device_id: &str,
        request: &Request,
    ) -> Result<vcp_editor::Update, String> {
        let allowed_sim = self.test && device_id.eq_ignore_ascii_case("ddc:sim-external");
        if !allowed_sim && !device_id.strip_prefix("ddc:").is_some_and(valid_display_id) {
            return Err("VCP 请求必须指定完整外接显示器身份".into());
        }
        if !request.binding.load(Ordering::Acquire) {
            return Err("显示器连接已变化，请重新选择设备".into());
        }
        let pending = load_pending(&self.dir)?;
        match request.request {
            Action::Editor(vcp_editor::Request::Apply { .. }) | Action::Adjust { .. }
                if pending.is_some() =>
            {
                return Err("请先恢复上一次未确认的 VCP 操作".into());
            }
            Action::Editor(vcp_editor::Request::Recover)
                if pending_code(pending.as_ref(), device_id).is_empty() =>
            {
                return Err("当前显示器没有待恢复的 VCP 记录".into());
            }
            Action::Editor(vcp_editor::Request::ReadCustom(code)) if !is_custom_vcp_code(code) => {
                return Err(format!("VCP 0x{code:02X} 不在可用的自定义代码范围内"));
            }
            _ => {}
        }
        let custom = requested_custom_code(request.request, pending.as_ref());
        if self.test {
            let backend = self
                .simulated
                .entry(device_id.to_ascii_lowercase())
                .or_insert_with(|| SimVcp::new(device_id));
            let report = backend.report_with_custom(custom)?;
            return perform(&self.dir, device_id, request, pending, backend, report);
        }
        let native = match &self.restrict_id {
            Some(id) => Native::restricted_to(vec![id.clone()])?,
            None => Native::new(false),
        };
        let mut backend = native.bind_vcp(device_id)?;
        let report = match custom {
            Some(code) => backend.report_with_custom(Some(code))?,
            None => backend.report()?,
        };
        perform(&self.dir, device_id, request, pending, &mut backend, report)
    }
}

fn requested_custom_code(action: Action, pending: Option<&VcpRecovery>) -> Option<u8> {
    let code = match action {
        Action::Editor(vcp_editor::Request::ReadCustom(code))
        | Action::Editor(vcp_editor::Request::Apply { code, .. }) => Some(code),
        Action::Editor(vcp_editor::Request::Recover) => {
            pending.and_then(|record| record.property.code())
        }
        _ => None,
    };
    code.filter(|code| is_custom_vcp_code(*code))
}

fn is_editor_code(code: u8) -> bool {
    matches!(code, 0x12 | 0x60 | 0x62) || is_custom_vcp_code(code)
}

fn device_id(request: &Request) -> String {
    if request.device_id.starts_with("ddc:") {
        request.device_id.clone()
    } else {
        format!("ddc:{}", request.device_id)
    }
}

fn pending_code(pending: Option<&VcpRecovery>, device_id: &str) -> Vec<u8> {
    pending
        .filter(|record| record.device_id.eq_ignore_ascii_case(device_id))
        .and_then(|record| record.property.code())
        .into_iter()
        .collect()
}

fn recovery_message(message: String, pending: Option<&VcpRecovery>, device_id: &str) -> String {
    if pending.is_some_and(|record| !record.device_id.eq_ignore_ascii_case(device_id)) {
        format!("{message}。另一台显示器有待恢复的原值，请先选择原显示器恢复。")
    } else {
        message
    }
}

fn perform(
    dir: &Path,
    device_id: &str,
    request: &Request,
    mut pending: Option<VcpRecovery>,
    backend: &mut impl VcpBackend,
    mut report: VcpReport,
) -> Result<vcp_editor::Update, String> {
    let current = || request.binding.load(Ordering::Acquire);
    if !current() {
        return Err("显示器连接已变化，请重新选择设备".into());
    }
    let message = match request.request {
        Action::Editor(vcp_editor::Request::Refresh) => "能力与当前值已刷新".into(),
        Action::Editor(vcp_editor::Request::ReadCustom(code)) => {
            if report.readbacks.iter().any(|entry| {
                entry.code == code
                    && entry
                        .value
                        .as_ref()
                        .is_ok_and(|reading| reading.maximum.is_some())
            }) {
                format!("已读取 VCP 0x{code:02X} 当前值和量程")
            } else {
                format!("VCP 0x{code:02X} 无有效连续量程，无法写入")
            }
        }
        Action::Editor(vcp_editor::Request::Apply {
            code,
            value,
            expected_current,
            expected_maximum,
        }) => {
            let property = VcpProperty::from_code(code);
            ensure_writable(&report, pending.as_ref(), code)?;
            let command = VcpCommand {
                device_id: device_id.to_owned(),
                property,
                value,
                expected_current,
                expected_maximum,
            };
            let result = apply_vcp(
                backend,
                device_id,
                &report,
                &command,
                &mut pending,
                |record| persist_pending(dir, record),
                current,
            )?;
            acknowledge_change(&mut report, code, result)
        }
        Action::Adjust {
            property,
            adjustment,
        } => {
            let code = property
                .code()
                .filter(|code| matches!(code, 0x12 | 0x62))
                .ok_or("高级属性热键只支持对比度和显示器音量")?;
            ensure_writable(&report, pending.as_ref(), code)?;
            let command = VcpAdjustmentCommand {
                device_id: device_id.to_owned(),
                property,
                adjustment,
            };
            let result = apply_vcp_adjustment(
                backend,
                device_id,
                &report,
                &command,
                &mut pending,
                |record| persist_pending(dir, record),
                current,
            )?;
            acknowledge_change(&mut report, code, result)
        }
        Action::Editor(vcp_editor::Request::Recover) => {
            let property = pending
                .as_ref()
                .map(|record| record.property)
                .ok_or("没有待恢复的 VCP 记录")?;
            let code = property
                .code()
                .filter(|code| is_editor_code(*code))
                .ok_or("恢复记录中的 VCP 属性暂不支持写入")?;
            let result = recover_vcp(
                backend,
                device_id,
                &report,
                &mut pending,
                |record| persist_pending(dir, record),
                current,
            )?;
            update_readback(&mut report, code, result.confirmed, result.maximum);
            format!("{}原值已确认恢复为 {}", property.label(), result.confirmed)
        }
    };
    Ok(vcp_editor::Update {
        writable: writable_codes(&report, pending.as_ref()),
        pending: pending_code(pending.as_ref(), device_id),
        report: Ok(report),
        message: recovery_message(message, pending.as_ref(), device_id),
    })
}

fn acknowledge_change(report: &mut VcpReport, code: u8, result: VcpConfirmation) -> String {
    update_readback(report, code, result.confirmed, result.maximum);
    format!(
        "{}已确认 {} → {}",
        VcpProperty::from_code(code).label(),
        result.previous,
        result.confirmed
    )
}

fn update_readback(report: &mut VcpReport, code: u8, current: u32, maximum: Option<u32>) {
    let value = Ok(VcpReading { current, maximum });
    if let Some(readback) = report
        .readbacks
        .iter_mut()
        .find(|readback| readback.code == code)
    {
        readback.value = value;
    } else {
        report.readbacks.push(VcpReadback { code, value });
    }
}

fn ensure_writable(
    report: &VcpReport,
    pending: Option<&VcpRecovery>,
    code: u8,
) -> Result<(), String> {
    if !writable_codes(report, pending).contains(&code) {
        return Err(format!(
            "{}当前不可写，已保留原恢复状态",
            VcpProperty::from_code(code).label()
        ));
    }
    Ok(())
}

fn writable_codes(report: &VcpReport, pending: Option<&VcpRecovery>) -> Vec<u8> {
    if pending.is_some() {
        return Vec::new();
    }
    report
        .readbacks
        .iter()
        .filter_map(|readback| {
            let code = readback.code;
            let reading = readback.value.as_ref().ok()?;
            let feature = report
                .advertised
                .iter()
                .find(|feature| feature.code == code)?;
            (is_editor_code(code) && feature.validate_write(reading, reading.current).is_ok())
                .then_some(code)
        })
        .collect()
}

fn load_pending(dir: &std::path::Path) -> Result<Option<VcpRecovery>, String> {
    let path = dir.join("vcp-recovery.json");
    match fs::read_to_string(&path) {
        Ok(text) => {
            let record = serde_json::from_str::<VcpRecovery>(&text)
                .map_err(|error| format!("VCP 恢复记录损坏，原文件已保留：{error}"))?;
            record
                .validate()
                .map_err(|error| format!("VCP 恢复记录无效，原文件已保留：{error}"))?;
            if !record
                .device_id
                .strip_prefix("ddc:")
                .is_some_and(valid_display_id)
                || !record.property.code().is_some_and(is_editor_code)
            {
                return Err("VCP 恢复记录的设备身份或属性暂不受支持，原文件已保留".into());
            }
            Ok(Some(record))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("无法读取 VCP 恢复记录：{error}")),
    }
}

fn persist_pending(dir: &std::path::Path, record: Option<&VcpRecovery>) -> Result<(), String> {
    let path = dir.join("vcp-recovery.json");
    match record {
        Some(record) => storage::atomic_json(&path, record),
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("无法清除 VCP 恢复记录：{error}")),
        },
    }
}

struct SimVcp {
    id: String,
    report: VcpReport,
    disconnect_after_write: Option<u8>,
    online: bool,
}

impl SimVcp {
    fn new(id: &str) -> Self {
        let advertised =
            parse_capabilities("(vcp(12 60(11 12) 62 D6(01 05) E0 E1 E2(01 02) F4))").unwrap();
        let values = BTreeMap::from([
            (
                0x12,
                VcpReading {
                    current: 50,
                    maximum: Some(100),
                },
            ),
            (
                0x60,
                VcpReading {
                    current: 17,
                    maximum: None,
                },
            ),
            (
                0x62,
                VcpReading {
                    current: 20,
                    maximum: Some(100),
                },
            ),
            (
                0xD6,
                VcpReading {
                    current: 1,
                    maximum: None,
                },
            ),
            (
                0xE0,
                VcpReading {
                    current: 4,
                    maximum: Some(20),
                },
            ),
            (
                0xE1,
                VcpReading {
                    current: 0,
                    maximum: None,
                },
            ),
        ]);
        let readbacks = advertised
            .iter()
            .filter(|feature| values.contains_key(&feature.code))
            .map(|feature| VcpReadback {
                code: feature.code,
                value: Ok(values[&feature.code].clone()),
            })
            .collect();
        Self {
            id: id.into(),
            report: VcpReport {
                advertised,
                readbacks,
            },
            disconnect_after_write: None,
            online: true,
        }
    }

    fn report_with_custom(&self, custom: Option<u8>) -> Result<VcpReport, String> {
        if !self.online {
            return Err("模拟显示器已断开".into());
        }
        let mut report = self.report.clone();
        report.readbacks.retain(|entry| {
            matches!(entry.code, 0x12 | 0x60 | 0x62 | 0xD6)
                || (Some(entry.code) == custom
                    && report
                        .advertised
                        .iter()
                        .any(|feature| feature.code == entry.code && feature.is_custom_candidate()))
        });
        Ok(report)
    }
}

impl VcpBackend for SimVcp {
    fn read(&mut self, device_id: &str, code: u8) -> Result<VcpReading, String> {
        if !self.id.eq_ignore_ascii_case(device_id) {
            return Err("模拟 VCP 设备身份不匹配".into());
        }
        if !self.online {
            return Err("模拟显示器已断开".into());
        }
        self.report
            .readbacks
            .iter()
            .find(|entry| entry.code == code)
            .ok_or("模拟 VCP 属性不存在")?
            .value
            .clone()
    }

    fn write(&mut self, device_id: &str, code: u8, value: u32) -> Result<(), String> {
        if !self.id.eq_ignore_ascii_case(device_id) {
            return Err("模拟 VCP 设备身份不匹配".into());
        }
        let reading = self.read(device_id, code)?;
        self.report
            .advertised
            .iter()
            .find(|feature| feature.code == code)
            .ok_or("模拟 VCP 属性未声明")?
            .validate_write(&reading, value)?;
        update_readback(&mut self.report, code, value, reading.maximum);
        if self.disconnect_after_write == Some(code) {
            self.online = false;
        }
        Ok(())
    }
}

pub(crate) fn simulate_runtime(dir: &Path) -> Result<serde_json::Value, String> {
    use vcp_editor::Request::{Apply, ReadCustom, Recover, Refresh};

    let dir = dir.join("vcp-runtime");
    if load_pending(&dir)?.is_some() {
        return Err("隔离目录已有待恢复的 VCP 记录，请使用新的模拟目录".into());
    }
    let mut worker = Worker::new(dir.clone(), true, None);
    let mut steps = Vec::new();
    let mut step = |worker: &mut Worker, label, display: &str, request, valid| {
        let update = worker.handle(&Request {
            device_id: display.into(),
            request,
            binding: Arc::new(AtomicBool::new(valid)),
        });
        steps.push(serde_json::json!({
            "step": label,
            "display_id": display,
            "readbacks": update.report.as_ref().ok().map(|report| &report.readbacks),
            "writable": update.writable,
            "pending": update.pending,
            "message": update.message,
        }));
        update
    };
    let apply = |code, value, expected_current| {
        Action::Editor(Apply {
            code,
            value,
            expected_current,
            expected_maximum: None,
        })
    };
    for (code, value) in [(0x12, 70), (0x62, 35)] {
        step(
            &mut worker,
            "apply",
            SIM_DISPLAY,
            apply(code, value, None),
            true,
        )
        .report?;
    }
    let report = step(
        &mut worker,
        "refresh",
        SIM_DISPLAY,
        Action::Editor(Refresh),
        true,
    )
    .report?;
    for (code, expected) in [(0x12, 70), (0x62, 35)] {
        if !report.readbacks.iter().any(|entry| {
            entry.code == code
                && entry
                    .value
                    .as_ref()
                    .is_ok_and(|reading| reading.current == expected)
        }) {
            return Err(format!("模拟 VCP 0x{code:02X} 的新值未跨请求保留"));
        }
    }
    let key = format!("ddc:{SIM_DISPLAY}").to_ascii_lowercase();
    let monitor = worker.simulated.get_mut(&key).ok_or("找不到模拟显示器")?;
    update_readback(&mut monitor.report, 0x12, 127, Some(255));
    for (label, code, adjustment, expected, maximum) in [
        (
            "hotkey_contrast_offset",
            0x12,
            VcpAdjustment::OffsetRaw(5),
            132,
            255,
        ),
        (
            "hotkey_volume_set",
            0x62,
            VcpAdjustment::SetRaw(41),
            41,
            100,
        ),
    ] {
        let report = step(
            &mut worker,
            label,
            SIM_DISPLAY,
            Action::Adjust {
                property: VcpProperty::from_code(code),
                adjustment,
            },
            true,
        )
        .report?;
        if !report.readbacks.iter().any(|entry| {
            entry.code == code
                && entry.value.as_ref().is_ok_and(|reading| {
                    reading.current == expected && reading.maximum == Some(maximum)
                })
        }) || load_pending(&dir)?.is_some()
        {
            return Err(format!("模拟热键 {label} 的 VCP 回读或恢复记录不一致"));
        }
    }
    for (label, request, valid) in [
        ("stale_binding", apply(0x12, 10, None), false),
        ("unadvertised_source", apply(0x60, 0x13, Some(0x11)), true),
        ("unconfirmed_source", apply(0x60, 0x12, Some(0x10)), true),
    ] {
        if step(&mut worker, label, SIM_DISPLAY, request, valid)
            .report
            .is_ok()
            || load_pending(&dir)?.is_some()
        {
            return Err(format!("模拟请求 {label} 未被安全拒绝"));
        }
    }
    worker
        .simulated
        .get_mut(&key)
        .unwrap()
        .disconnect_after_write = Some(0x60);
    let disconnected = step(
        &mut worker,
        "disconnect_after_source_write",
        SIM_DISPLAY,
        apply(0x60, 0x12, Some(0x11)),
        true,
    );
    let pending = load_pending(&dir)?.ok_or("输入源断连后未保存原值")?;
    let expected_id = format!("ddc:{SIM_DISPLAY}");
    if disconnected.report.is_ok()
        || disconnected.pending != [0x60]
        || pending.device_id != expected_id
        || pending.property != VcpProperty::InputSource
        || pending.original != 0x11
    {
        return Err("输入源断连后的状态不一致".into());
    }

    // Recreate the worker while keeping the simulated monitor and disk journal.
    let mut monitor = worker.simulated.remove(&key).unwrap();
    let mut worker = Worker::new(dir.clone(), true, None);
    if step(
        &mut worker,
        "wrong_display",
        SIM_OTHER_DISPLAY,
        Action::Editor(Recover),
        true,
    )
    .report
    .is_ok()
    {
        return Err("另一台同型号显示器错误地进入恢复流程".into());
    }
    let other = step(
        &mut worker,
        "blocked_until_recovered",
        SIM_OTHER_DISPLAY,
        Action::Editor(Refresh),
        true,
    );
    if !other.writable.is_empty() || !other.pending.is_empty() {
        return Err("恢复待定时其他显示器仍允许 VCP 写入".into());
    }
    if step(
        &mut worker,
        "blocked_apply",
        SIM_OTHER_DISPLAY,
        apply(0x12, 75, None),
        true,
    )
    .report
    .is_ok()
        || load_pending(&dir)?.as_ref() != Some(&pending)
    {
        return Err("另一台显示器的 VCP 命令替换了原恢复记录".into());
    }
    monitor.online = true;
    monitor.disconnect_after_write = None;
    let source = monitor
        .report
        .advertised
        .iter_mut()
        .find(|feature| feature.code == 0x60)
        .unwrap();
    source.values = Some(vec![0x12]);
    worker.simulated.insert(key.clone(), monitor);
    let report = step(
        &mut worker,
        "reconnected",
        SIM_DISPLAY,
        Action::Editor(Refresh),
        true,
    )
    .report?;
    if !report.readbacks.iter().any(|entry| {
        entry.code == 0x60
            && entry
                .value
                .as_ref()
                .is_ok_and(|reading| reading.current == 0x12)
    }) {
        return Err("模拟断连前输入源写入未到达原显示器".into());
    }
    if step(
        &mut worker,
        "changed_capability",
        SIM_DISPLAY,
        Action::Editor(Recover),
        true,
    )
    .report
    .is_ok()
        || load_pending(&dir)?.as_ref() != Some(&pending)
    {
        return Err("输入源恢复未遵守重连后的设备能力".into());
    }
    let source = worker
        .simulated
        .get_mut(&key)
        .unwrap()
        .report
        .advertised
        .iter_mut()
        .find(|feature| feature.code == 0x60)
        .unwrap();
    source.values = Some(vec![0x11, 0x12]);
    let report = step(
        &mut worker,
        "restore",
        SIM_DISPLAY,
        Action::Editor(Recover),
        true,
    )
    .report?;
    if !report.readbacks.iter().any(|entry| {
        entry.code == 0x60
            && entry
                .value
                .as_ref()
                .is_ok_and(|reading| reading.current == 0x11)
    }) || load_pending(&dir)?.is_some()
    {
        return Err("未能确认输入源恢复并清除记录".into());
    }
    if report
        .readbacks
        .iter()
        .any(|entry| is_custom_vcp_code(entry.code))
    {
        return Err("恢复标准属性时错误地读取了厂商代码".into());
    }

    let custom = |value, expected_current, expected_maximum| {
        Action::Editor(Apply {
            code: 0xE0,
            value,
            expected_current,
            expected_maximum,
        })
    };
    let read = step(
        &mut worker,
        "read_selected_custom",
        SIM_DISPLAY,
        Action::Editor(ReadCustom(0xE0)),
        true,
    );
    if !read.writable.contains(&0xE0)
        || read
            .report?
            .readbacks
            .iter()
            .any(|entry| entry.code == 0xE1)
    {
        return Err("自定义 VCP 没有按选择开启单个属性".into());
    }
    for (label, action) in [
        ("custom_unconfirmed", custom(12, Some(4), None)),
        ("custom_stale_value", custom(12, Some(5), Some(20))),
        ("custom_stale_range", custom(12, Some(4), Some(21))),
        ("custom_out_of_range", custom(21, Some(4), Some(20))),
        ("custom_reset", apply(0x04, 1, Some(0))),
        ("custom_brightness", apply(0x10, 10, Some(20))),
        ("custom_power", apply(0xD6, 5, Some(1))),
        ("custom_alternate_input", apply(0xF4, 2, Some(1))),
        ("custom_momentary", apply(0xE1, 1, Some(0))),
        ("custom_enumerated", apply(0xE2, 2, Some(1))),
        ("custom_undeclared", apply(0xE3, 2, Some(1))),
    ] {
        if step(&mut worker, label, SIM_DISPLAY, action, true)
            .report
            .is_ok()
            || load_pending(&dir)?.is_some()
        {
            return Err(format!("自定义 VCP 测试 {label} 未被安全拒绝"));
        }
    }
    let confirmed = step(
        &mut worker,
        "custom_apply",
        SIM_DISPLAY,
        custom(12, Some(4), Some(20)),
        true,
    )
    .report?;
    let has_custom_value = |report: &VcpReport, value| {
        report.readbacks.iter().any(|entry| {
            entry.code == 0xE0
                && entry
                    .value
                    .as_ref()
                    .is_ok_and(|reading| reading.current == value && reading.maximum == Some(20))
        })
    };
    if !has_custom_value(&confirmed, 12) || load_pending(&dir)?.is_some() {
        return Err("自定义 VCP 写入未得到精确回读".into());
    }
    worker
        .simulated
        .get_mut(&key)
        .unwrap()
        .disconnect_after_write = Some(0xE0);
    let interrupted = step(
        &mut worker,
        "custom_disconnect",
        SIM_DISPLAY,
        custom(8, Some(12), Some(20)),
        true,
    );
    let pending = load_pending(&dir)?.ok_or("自定义 VCP 断连后未保存原值")?;
    if interrupted.report.is_ok()
        || interrupted.pending != [0xE0]
        || pending.device_id != expected_id
        || pending.property != VcpProperty::Custom(0xE0)
        || (pending.original, pending.maximum) != (12, Some(20))
    {
        return Err("自定义 VCP 断连后的恢复记录不完整".into());
    }
    let mut monitor = worker.simulated.remove(&key).unwrap();
    let mut worker = Worker::new(dir.clone(), true, None);
    monitor.online = true;
    monitor.disconnect_after_write = None;
    update_readback(&mut monitor.report, 0xE0, 8, Some(30));
    worker.simulated.insert(key.clone(), monitor);
    for (label, display) in [
        ("custom_wrong_display", SIM_OTHER_DISPLAY),
        ("custom_range_changed", SIM_DISPLAY),
    ] {
        if step(&mut worker, label, display, Action::Editor(Recover), true)
            .report
            .is_ok()
            || load_pending(&dir)?.as_ref() != Some(&pending)
        {
            return Err(format!("自定义 VCP 恢复 {label} 没有保护原记录"));
        }
    }
    let monitor = worker.simulated.get_mut(&key).unwrap();
    if monitor.read(&expected_id, 0xE0)?.current != 8 {
        return Err("拒绝旧量程恢复时意外改变了设备值".into());
    }
    update_readback(&mut monitor.report, 0xE0, 8, Some(20));
    let restored = step(
        &mut worker,
        "custom_restore",
        SIM_DISPLAY,
        Action::Editor(Recover),
        true,
    )
    .report?;
    if !has_custom_value(&restored, 12) || load_pending(&dir)?.is_some() {
        return Err("未能确认自定义 VCP 恢复并清除记录".into());
    }
    Ok(serde_json::json!({"steps": steps, "journal_cleared": true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sog::vcp::AdvertisedVcp;
    use std::time::{SystemTime, UNIX_EPOCH};

    const ORIGINAL: u32 = 61;

    struct FailingBackend(String);

    impl VcpBackend for FailingBackend {
        fn read(&mut self, device_id: &str, code: u8) -> Result<VcpReading, String> {
            assert_eq!(device_id, self.0);
            assert_eq!(code, 0x12);
            Ok(VcpReading {
                current: ORIGINAL,
                maximum: Some(100),
            })
        }

        fn write(&mut self, device_id: &str, code: u8, _value: u32) -> Result<(), String> {
            assert_eq!(device_id, self.0);
            assert_eq!(code, 0x12);
            Err("模拟显示器断连".into())
        }
    }

    fn report() -> VcpReport {
        VcpReport {
            advertised: vec![AdvertisedVcp {
                code: 0x12,
                values: None,
            }],
            readbacks: vec![VcpReadback {
                code: 0x12,
                value: Ok(VcpReading {
                    current: ORIGINAL,
                    maximum: Some(100),
                }),
            }],
        }
    }

    #[test]
    fn failed_write_can_recover_same_device_and_property_from_disk() {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".local")
            .join(format!(
                "vcp-worker-test-{}-{timestamp}",
                std::process::id()
            ));
        let device_id = format!("ddc:{SIM_DISPLAY}");
        let mut backend = FailingBackend(device_id.clone());
        let mut pending = None;
        let command = VcpCommand {
            device_id: device_id.clone(),
            property: VcpProperty::Contrast,
            value: 20,
            expected_current: None,
            expected_maximum: None,
        };

        let result = apply_vcp(
            &mut backend,
            &device_id,
            &report(),
            &command,
            &mut pending,
            |record| persist_pending(&dir, record),
            || true,
        );

        assert_eq!(result.unwrap_err(), "模拟显示器断连");
        let recovery = pending.expect("失败写入必须保留内存恢复记录");
        assert_eq!(recovery.device_id, device_id);
        assert_eq!(recovery.property, VcpProperty::Contrast);
        assert_eq!(recovery.original, ORIGINAL);
        assert_eq!(load_pending(&dir).unwrap().as_ref(), Some(&recovery));

        let mut worker = Worker::new(dir.clone(), true, None);
        let blocked = worker.handle(&Request {
            device_id: SIM_OTHER_DISPLAY.into(),
            request: Action::Adjust {
                property: VcpProperty::Volume,
                adjustment: VcpAdjustment::SetRaw(25),
            },
            binding: Arc::new(AtomicBool::new(true)),
        });
        assert!(blocked.report.is_err());
        assert!(worker.simulated.is_empty());
        assert_eq!(load_pending(&dir).unwrap().as_ref(), Some(&recovery));

        let update = worker.handle(&Request {
            device_id: SIM_DISPLAY.into(),
            request: Action::Editor(vcp_editor::Request::Recover),
            binding: Arc::new(AtomicBool::new(true)),
        });
        let restored = update
            .report
            .unwrap()
            .readbacks
            .into_iter()
            .find(|entry| entry.code == 0x12)
            .unwrap()
            .value
            .unwrap();
        assert_eq!(restored.current, ORIGINAL);
        assert!(update.pending.is_empty());
        assert_eq!(load_pending(&dir).unwrap(), None);
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn sim_external_device_is_accepted_only_in_test_mode() {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".local")
            .join(format!(
                "vcp-worker-sim-gate-{}-{timestamp}",
                std::process::id()
            ));
        fs::create_dir_all(&dir).unwrap();

        let mut test_worker = Worker::new(dir.clone(), true, None);
        let ok = test_worker.handle(&Request {
            device_id: "ddc:sim-external".into(),
            request: Action::Editor(vcp_editor::Request::Refresh),
            binding: Arc::new(AtomicBool::new(true)),
        });
        assert!(ok.report.is_ok(), "test mode should allow ddc:sim-external");
        assert!(ok.writable.contains(&0x12));
        assert!(ok.writable.contains(&0x60));
        assert!(ok.writable.contains(&0x62));

        let mut real_worker = Worker::new(dir.clone(), false, None);
        let rejected = real_worker.handle(&Request {
            device_id: "ddc:sim-external".into(),
            request: Action::Editor(vcp_editor::Request::Refresh),
            binding: Arc::new(AtomicBool::new(true)),
        });
        assert!(
            rejected.report.is_err(),
            "non-test mode must reject ddc:sim-external"
        );
        fs::remove_dir(dir).unwrap();
    }
}
