//! Twinkle Tray v1.17.2-compatible UDP4 JSON remote control server.
//!
//! Binds strictly to `127.0.0.1` unless `allow_lan` is explicitly enabled with a
//! non-empty shared key. All monitor selectors resolve unambiguously before
//! dispatching writes through the caller's safe brightness/VCP handler.
use crate::{
    brightness::{BrightnessAction, BrightnessCommand, BrightnessValue},
    config::UdpServerConfig,
    engine::{Device, Kind},
    vcp::{VcpAdjustment, VcpProperty},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub const DEFAULT_PORT: u16 = 14715;
pub const MAX_PACKET_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UdpMonitorView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub brightness: u32,
    pub raw_brightness: u32,
    pub min: u32,
    pub max: u32,
    pub access: String,
}

impl UdpMonitorView {
    pub fn from_device(device: &Device) -> Self {
        let bv = BrightnessValue::from(device);
        Self {
            id: device.id.clone(),
            name: device.name.clone(),
            kind: match device.kind {
                Kind::Internal => "wmi".into(),
                Kind::External => "ddcci".into(),
                Kind::Hdr => "hdr".into(),
            },
            brightness: bv.percent(),
            raw_brightness: device.value,
            min: device.min,
            max: device.max,
            access: device.access.label(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UdpDispatch {
    Brightness(BrightnessCommand),
    Vcp {
        device_id: String,
        property: VcpProperty,
        adjustment: VcpAdjustment,
    },
    CheckTime,
    Refresh,
}

pub trait UdpHandler: Send + 'static {
    fn list_monitors(&mut self) -> Vec<UdpMonitorView>;
    fn execute(&mut self, command: UdpDispatch) -> Result<Value, String>;
}

#[derive(Debug, Deserialize)]
struct UdpPacket {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    monitor: Option<Value>,
    #[serde(default)]
    property: Option<String>,
    #[serde(default)]
    vcp: Option<Value>,
    #[serde(default)]
    code: Option<Value>,
    #[serde(default)]
    value: Option<i64>,
    #[serde(default)]
    mode: Option<String>,
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn monitor_selector_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn resolve_monitors<'a>(
    monitors: &'a [UdpMonitorView],
    selector: Option<&Value>,
    allow_all: bool,
) -> Result<Vec<&'a UdpMonitorView>, String> {
    let Some(selector_val) = selector else {
        if allow_all {
            return Ok(monitors.iter().collect());
        }
        return Err("缺少 monitor 参数".into());
    };
    let Some(raw) = monitor_selector_string(selector_val) else {
        return Err("monitor 参数无效".into());
    };
    if raw.eq_ignore_ascii_case("all") {
        if allow_all {
            return Ok(monitors.iter().collect());
        }
        return Err("此命令不支持 monitor=all，请指定单个显示器".into());
    }
    if let Ok(num) = raw.parse::<usize>() {
        if num >= 1 && num <= monitors.len() {
            return Ok(vec![&monitors[num - 1]]);
        }
        return Err(format!(
            "显示器编号 {num} 超出范围（共 {} 台）",
            monitors.len()
        ));
    }
    let exact: Vec<_> = monitors
        .iter()
        .filter(|m| m.id.eq_ignore_ascii_case(&raw) || m.name.eq_ignore_ascii_case(&raw))
        .collect();
    if exact.len() == 1 {
        return Ok(exact);
    }
    if exact.len() > 1 {
        return Err(format!(
            "匹配到 {} 台同名显示器，请使用完整设备 ID",
            exact.len()
        ));
    }
    let lower = raw.to_ascii_lowercase();
    let partial: Vec<_> = monitors
        .iter()
        .filter(|m| {
            m.id.to_ascii_lowercase().contains(&lower)
                || m.name.to_ascii_lowercase().contains(&lower)
        })
        .collect();
    match partial.len() {
        0 => Err(format!("未找到匹配的显示器：{raw}")),
        1 => Ok(partial),
        n => Err(format!("匹配到 {n} 台显示器，请提供更精确的设备 ID")),
    }
}

fn parse_vcp_selector(vcp: Option<&Value>, code: Option<&Value>) -> Result<Option<u8>, String> {
    let candidate = vcp.or(code);
    let Some(val) = candidate else {
        return Ok(None);
    };
    match val {
        Value::Number(n) => {
            let code = n
                .as_u64()
                .and_then(|v| u8::try_from(v).ok())
                .ok_or("VCP 码须为 0–255 的整数")?;
            Ok(Some(code))
        }
        Value::String(s) => {
            let norm = s.trim().to_ascii_lowercase();
            match norm.as_str() {
                "" | "brightness" | "0x10" | "16" => Ok(None),
                "contrast" => Ok(Some(0x12)),
                "volume" => Ok(Some(0x62)),
                "input" | "inputselect" => Ok(Some(0x60)),
                other => {
                    if let Some(hex) = other.strip_prefix("0x") {
                        u8::from_str_radix(hex, 16)
                            .map(Some)
                            .map_err(|_| format!("无效的 VCP 码：{s}"))
                    } else if let Ok(dec) = other.parse::<u8>() {
                        Ok(Some(dec))
                    } else {
                        u8::from_str_radix(other, 16)
                            .map(Some)
                            .map_err(|_| format!("无效的 VCP 码：{s}"))
                    }
                }
            }
        }
        _ => Err("VCP 码格式无效".into()),
    }
}

/// Process a single raw JSON UDP datagram against the configured key and handler.
pub fn handle_datagram(
    payload: &[u8],
    cfg: &UdpServerConfig,
    handler: &mut dyn UdpHandler,
) -> Value {
    if payload.len() > MAX_PACKET_BYTES {
        return json!({ "ok": false, "error": "UDP 请求体过大" });
    }
    let text = match std::str::from_utf8(payload) {
        Ok(text) => text.trim(),
        Err(_) => return json!({ "ok": false, "error": "UDP 请求须为 UTF-8 JSON" }),
    };
    let packet: UdpPacket = match serde_json::from_str(text) {
        Ok(packet) => packet,
        Err(error) => return json!({ "ok": false, "error": format!("JSON 解析失败：{error}") }),
    };
    if !cfg.key.is_empty() && !constant_time_eq(packet.key.as_bytes(), cfg.key.as_bytes()) {
        return json!({ "ok": false, "error": "访问密钥校验失败" });
    }
    if cfg.allow_lan && cfg.key.trim().is_empty() {
        return json!({ "ok": false, "error": "局域网模式必须配置访问密钥" });
    }

    match packet.kind.trim().to_ascii_lowercase().as_str() {
        "ping" => json!({
            "ok": true,
            "app": "ShyDisplay",
            "port": cfg.port,
            "allow_lan": cfg.allow_lan
        }),
        "list" => {
            let monitors = handler.list_monitors();
            json!({ "ok": true, "monitors": monitors })
        }
        "get" => {
            let monitors = handler.list_monitors();
            let selected = match resolve_monitors(&monitors, packet.monitor.as_ref(), false) {
                Ok(selected) => selected,
                Err(error) => return json!({ "ok": false, "error": error }),
            };
            let target = selected[0];
            let prop = packet
                .property
                .as_deref()
                .unwrap_or("brightness")
                .trim()
                .to_ascii_lowercase();
            let value = match prop.as_str() {
                "brightness" => json!(target.brightness),
                "rawbrightness" => json!(target.raw_brightness),
                "maxbrightness" => json!(target.max),
                "minbrightness" => json!(target.min),
                "name" => json!(target.name),
                "id" => json!(target.id),
                "type" => json!(target.kind),
                "access" => json!(target.access),
                _ => return json!({ "ok": false, "error": format!("不支持查询属性：{prop}") }),
            };
            json!({
                "ok": true,
                "monitor": target.id,
                "property": prop,
                "value": value
            })
        }
        "set" | "setvcp" => {
            let monitors = handler.list_monitors();
            let vcp_code = match parse_vcp_selector(packet.vcp.as_ref(), packet.code.as_ref()) {
                Ok(code) => code,
                Err(error) => return json!({ "ok": false, "error": error }),
            };
            let Some(raw_value) = packet.value else {
                return json!({ "ok": false, "error": "缺少 value 参数" });
            };
            let mode = packet
                .mode
                .as_deref()
                .unwrap_or("set")
                .trim()
                .to_ascii_lowercase();
            if let Some(code) = vcp_code {
                if !matches!(code, 0x12 | 0x62) {
                    return json!({
                        "ok": false,
                        "error": format!("UDP 仅允许调整亮度、对比度(0x12)或音量(0x62)，已拒绝 0x{code:02X}")
                    });
                }
                let selected = match resolve_monitors(&monitors, packet.monitor.as_ref(), false) {
                    Ok(selected) => selected,
                    Err(error) => return json!({ "ok": false, "error": error }),
                };
                if !(0..=65535).contains(&raw_value) {
                    return json!({ "ok": false, "error": "VCP 数值须在 0–65535 之间" });
                }
                let cmd = UdpDispatch::Vcp {
                    device_id: selected[0].id.clone(),
                    property: VcpProperty::from_code(code),
                    adjustment: VcpAdjustment::SetRaw(raw_value as u32),
                };
                match handler.execute(cmd) {
                    Ok(detail) => json!({ "ok": true, "result": detail }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            } else {
                let selected = match resolve_monitors(&monitors, packet.monitor.as_ref(), true) {
                    Ok(selected) => selected,
                    Err(error) => return json!({ "ok": false, "error": error }),
                };
                if selected.is_empty() {
                    return json!({ "ok": false, "error": "没有可调光的显示器" });
                }
                let action = match mode.as_str() {
                    "set" => {
                        if !(0..=100).contains(&raw_value) {
                            return json!({ "ok": false, "error": "亮度百分比须在 0–100 之间" });
                        }
                        BrightnessAction::SetPercent(raw_value as u32)
                    }
                    "offset" => {
                        if !(-100..=100).contains(&raw_value) {
                            return json!({ "ok": false, "error": "亮度偏移须在 -100 到 100 之间" });
                        }
                        BrightnessAction::OffsetPercent(raw_value as i32)
                    }
                    _ => return json!({ "ok": false, "error": format!("不支持的 mode：{mode}") }),
                };
                let command = BrightnessCommand {
                    device_ids: selected.into_iter().map(|m| m.id.clone()).collect(),
                    property: "brightness".into(),
                    action,
                };
                match handler.execute(UdpDispatch::Brightness(command)) {
                    Ok(detail) => json!({ "ok": true, "result": detail }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }
        }
        "checktime" => match handler.execute(UdpDispatch::CheckTime) {
            Ok(detail) => json!({ "ok": true, "result": detail }),
            Err(error) => json!({ "ok": false, "error": error }),
        },
        "refresh" => match handler.execute(UdpDispatch::Refresh) {
            Ok(detail) => json!({ "ok": true, "result": detail }),
            Err(error) => json!({ "ok": false, "error": error }),
        },
        other => json!({ "ok": false, "error": format!("不支持的 UDP 命令：{other}") }),
    }
}

pub struct UdpServerHandle {
    stop: Arc<AtomicBool>,
    local_addr: SocketAddr,
    thread: Option<JoinHandle<()>>,
}

impl UdpServerHandle {
    pub fn start(cfg: UdpServerConfig, mut handler: impl UdpHandler) -> Result<Self, String> {
        cfg.validate()?;
        let host = if cfg.allow_lan {
            "0.0.0.0"
        } else {
            "127.0.0.1"
        };
        let socket = UdpSocket::bind((host, cfg.port))
            .map_err(|e| format!("UDP 服务绑定 {host}:{} 失败：{e}", cfg.port))?;
        let local_addr = socket
            .local_addr()
            .map_err(|e| format!("无法获取 UDP 监听地址：{e}"))?;
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| format!("无法设置 UDP 超时：{e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("sog-udp-server".into())
            .spawn(move || {
                let mut buf = vec![0u8; MAX_PACKET_BYTES + 1];
                while !stop_flag.load(Ordering::Acquire) {
                    match socket.recv_from(&mut buf) {
                        Ok((len, peer)) => {
                            let reply = handle_datagram(&buf[..len], &cfg, &mut handler);
                            if let Ok(encoded) = serde_json::to_vec(&reply) {
                                let _ = socket.send_to(&encoded, peer);
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(_) => {
                            if stop_flag.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })
            .map_err(|e| format!("无法启动 UDP 服务线程：{e}"))?;
        Ok(Self {
            stop,
            local_addr,
            thread: Some(thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for UdpServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Offline loopback simulation using an ephemeral `127.0.0.1` UDP socket and
/// purely in-memory simulated monitors — never touches real displays.
pub fn run_loopback_simulation() -> Result<Value, String> {
    struct SimUdpHandler {
        monitors: Vec<UdpMonitorView>,
        checktime_calls: u32,
        refresh_calls: u32,
    }
    impl UdpHandler for SimUdpHandler {
        fn list_monitors(&mut self) -> Vec<UdpMonitorView> {
            self.monitors.clone()
        }
        fn execute(&mut self, command: UdpDispatch) -> Result<Value, String> {
            match command {
                UdpDispatch::Brightness(cmd) => {
                    let mut updated = Vec::new();
                    for monitor in &mut self.monitors {
                        if !cmd
                            .device_ids
                            .iter()
                            .any(|id| id.eq_ignore_ascii_case(&monitor.id))
                        {
                            continue;
                        }
                        let next = match cmd.action {
                            BrightnessAction::SetPercent(p) => p.min(100),
                            BrightnessAction::OffsetPercent(d) => {
                                (monitor.brightness as i32 + d).clamp(0, 100) as u32
                            }
                            _ => monitor.brightness,
                        };
                        monitor.brightness = next;
                        monitor.raw_brightness = next;
                        updated.push(json!({ "id": monitor.id, "brightness": next }));
                    }
                    Ok(json!({ "updated": updated }))
                }
                UdpDispatch::Vcp {
                    device_id,
                    property,
                    adjustment,
                } => Ok(json!({
                    "device_id": device_id,
                    "property": property.label(),
                    "adjustment": format!("{adjustment:?}")
                })),
                UdpDispatch::CheckTime => {
                    self.checktime_calls += 1;
                    Ok(json!({ "checked": true, "calls": self.checktime_calls }))
                }
                UdpDispatch::Refresh => {
                    self.refresh_calls += 1;
                    Ok(json!({ "refreshed": true, "calls": self.refresh_calls }))
                }
            }
        }
    }

    let handler = SimUdpHandler {
        monitors: vec![
            UdpMonitorView {
                id: "ddc:sim-hdmi-1".into(),
                name: "HDMI".into(),
                kind: "ddcci".into(),
                brightness: 80,
                raw_brightness: 80,
                min: 0,
                max: 100,
                access: "DXVA2".into(),
            },
            UdpMonitorView {
                id: "wmi:sim-internal-1".into(),
                name: "内置屏".into(),
                kind: "wmi".into(),
                brightness: 60,
                raw_brightness: 60,
                min: 0,
                max: 100,
                access: "DXVA2".into(),
            },
        ],
        checktime_calls: 0,
        refresh_calls: 0,
    };

    // Bind an ephemeral loopback port by asking OS for port 0 first, then passing it.
    let probe = UdpSocket::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let port = probe.local_addr().map_err(|e| e.to_string())?.port();
    drop(probe);
    let cfg = UdpServerConfig {
        enabled: true,
        port,
        allow_lan: false,
        key: "sim-secret-key".into(),
    };
    let server = UdpServerHandle::start(cfg, handler)?;
    let addr = server.local_addr();
    let client = UdpSocket::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;

    let send = |payload: Value| -> Result<Value, String> {
        let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        client.send_to(&bytes, addr).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; MAX_PACKET_BYTES];
        let (len, _) = client.recv_from(&mut buf).map_err(|e| e.to_string())?;
        serde_json::from_slice(&buf[..len]).map_err(|e| e.to_string())
    };

    let ping = send(json!({ "type": "ping", "key": "sim-secret-key" }))?;
    let bad_key = send(json!({ "type": "list", "key": "wrong-key" }))?;
    let list_before = send(json!({ "type": "list", "key": "sim-secret-key" }))?;
    let set_all = send(json!({
        "type": "set",
        "key": "sim-secret-key",
        "monitor": "all",
        "value": 45
    }))?;
    let offset_one = send(json!({
        "type": "set",
        "key": "sim-secret-key",
        "monitor": "HDMI",
        "mode": "offset",
        "value": 15
    }))?;
    let get_hdmi = send(json!({
        "type": "get",
        "key": "sim-secret-key",
        "monitor": "HDMI",
        "property": "brightness"
    }))?;
    let ambiguous = send(json!({
        "type": "get",
        "key": "sim-secret-key",
        "monitor": "sim-",
        "property": "brightness"
    }))?;
    let reject_power_vcp = send(json!({
        "type": "setvcp",
        "key": "sim-secret-key",
        "monitor": "HDMI",
        "vcp": "0xD6",
        "value": 4
    }))?;
    let checktime = send(json!({ "type": "checktime", "key": "sim-secret-key" }))?;
    let refresh = send(json!({ "type": "refresh", "key": "sim-secret-key" }))?;
    server.stop();

    Ok(json!({
        "simulated": true,
        "no_real_display_write": true,
        "port": port,
        "ping": ping,
        "bad_key": bad_key,
        "list_before": list_before,
        "set_all": set_all,
        "offset_one": offset_one,
        "get_hdmi": get_hdmi,
        "ambiguous": ambiguous,
        "reject_power_vcp": reject_power_vcp,
        "checktime": checktime,
        "refresh": refresh
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_udp_protocol_validates_auth_selectors_and_updates() {
        let report = run_loopback_simulation().unwrap();
        assert_eq!(report["ping"]["ok"], true);
        assert_eq!(report["bad_key"]["ok"], false);
        assert_eq!(report["set_all"]["ok"], true);
        assert_eq!(report["offset_one"]["ok"], true);
        assert_eq!(report["get_hdmi"]["ok"], true);
        assert_eq!(report["get_hdmi"]["value"], 60);
        assert_eq!(report["ambiguous"]["ok"], false);
        assert_eq!(report["reject_power_vcp"]["ok"], false);
        assert_eq!(report["checktime"]["ok"], true);
        assert_eq!(report["refresh"]["ok"], true);
    }

    #[test]
    fn lan_mode_requires_non_empty_key() {
        let cfg = UdpServerConfig {
            enabled: true,
            port: DEFAULT_PORT,
            allow_lan: true,
            key: String::new(),
        };
        assert!(cfg.validate().is_err());
    }
}
