//! Experimental v1.18-beta Ambient Light Sensor (ALS / Yocto-Light) controller.
//!
//! Provides a perceptual lux→brightness curve, 3-sample moving average,
//! hysteresis deadband, 10-minute manual override yield, Windows built-in ALS
//! probing via Sensors COM (`ISensorManager`), and opt-in Yocto VirtualHub
//! HTTP/JSON reading. Strictly offline in `--ui-test` and simulations.
use crate::config::{AmbientLightConfig, AmbientSource};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    time::Duration,
};

pub const MANUAL_YIELD_MS: u64 = 10 * 60 * 1000;
const SMOOTH_WINDOW: usize = 3;

/// Perceptual lux → screen brightness percentage control points.
pub const DEFAULT_LUX_CURVE: &[(f32, u32)] = &[
    (0.0, 15),
    (20.0, 28),
    (80.0, 45),
    (250.0, 65),
    (600.0, 85),
    (1200.0, 100),
];

pub fn lux_to_percent(lux: f32) -> u32 {
    if !lux.is_finite() || lux <= DEFAULT_LUX_CURVE[0].0 {
        return DEFAULT_LUX_CURVE[0].1;
    }
    let last = DEFAULT_LUX_CURVE[DEFAULT_LUX_CURVE.len() - 1];
    if lux >= last.0 {
        return last.1;
    }
    for pair in DEFAULT_LUX_CURVE.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        if lux <= x1 {
            let t = ((lux - x0) / (x1 - x0)).clamp(0.0, 1.0);
            let mapped = f32::from(y0 as u16) + t * f32::from((y1 - y0) as u16);
            return mapped.round().clamp(0.0, 100.0) as u32;
        }
    }
    last.1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum AmbientDecision {
    Apply(u32),
    SuppressedHysteresis { target: u32, last: u32 },
    YieldedManual,
}

#[derive(Default)]
pub struct AmbientController {
    samples: VecDeque<f32>,
    last_applied: Option<u32>,
    last_manual_ms: Option<u64>,
}

impl AmbientController {
    pub fn reset(&mut self) {
        self.samples.clear();
        self.last_applied = None;
    }

    pub fn notify_manual(&mut self, now_ms: u64) {
        self.last_manual_ms = Some(now_ms);
    }

    pub fn last_applied(&self) -> Option<u32> {
        self.last_applied
    }

    pub fn evaluate(&mut self, lux: f32, now_ms: u64, hysteresis_percent: u32) -> AmbientDecision {
        let clean_lux = if lux.is_finite() { lux.max(0.0) } else { 0.0 };
        if self.samples.len() >= SMOOTH_WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back(clean_lux);
        let avg_lux = self.samples.iter().copied().sum::<f32>() / self.samples.len() as f32;
        let target = lux_to_percent(avg_lux);

        if let Some(manual_ms) = self.last_manual_ms {
            if now_ms.saturating_sub(manual_ms) < MANUAL_YIELD_MS {
                return AmbientDecision::YieldedManual;
            }
        }
        if let Some(last) = self.last_applied {
            if target.abs_diff(last) < hysteresis_percent.max(1) {
                return AmbientDecision::SuppressedHysteresis { target, last };
            }
        }
        self.last_applied = Some(target);
        AmbientDecision::Apply(target)
    }
}

/// Parse a lux reading from Yocto-Light VirtualHub JSON responses.
/// Supports `{"currentValue":"142.5"}`, `{"lightSensor":{"currentValue":"142.5"}}`,
/// and `{"lux":142.5}`.
pub fn parse_yocto_lux_json(raw: &str) -> Result<f32, String> {
    let parsed: Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("Yocto JSON 解析失败：{e}"))?;
    let extract = |val: &Value| -> Option<f32> {
        match val {
            Value::Number(n) => n.as_f64().map(|v| v as f32),
            Value::String(s) => s.trim().parse::<f32>().ok(),
            _ => None,
        }
    };
    let lux = parsed
        .get("currentValue")
        .and_then(extract)
        .or_else(|| {
            parsed
                .get("lightSensor")
                .and_then(|obj| obj.get("currentValue"))
                .and_then(extract)
        })
        .or_else(|| parsed.get("lux").and_then(extract))
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or("Yocto 响应中缺少有效的光照度数值（currentValue / lux）")?;
    Ok(lux)
}

/// Minimal synchronous HTTP/1.1 GET reader for a local/LAN Yocto VirtualHub endpoint.
pub fn read_yocto_http_lux(url: &str) -> Result<f32, String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or("本机轻量采集当前仅支持明文局域网 http:// Yocto VirtualHub 接口")?;
    let (host_port, path) = match rest.split_once('/') {
        Some((hp, p)) => (hp, format!("/{p}")),
        None => (rest, "/api/lightSensor.json".into()),
    };
    let addr_str = if host_port.contains(':') {
        host_port.to_owned()
    } else {
        format!("{host_port}:4444")
    };
    let addr = addr_str
        .to_socket_addrs()
        .map_err(|e| format!("无法解析 Yocto 地址 {addr_str}：{e}"))?
        .next()
        .ok_or("无法解析 Yocto 主机地址")?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1200))
        .map_err(|e| format!("连接 Yocto VirtualHub 失败：{e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1200)));
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("发送 Yocto 请求失败：{e}"))?;
    let mut buf = Vec::new();
    stream
        .take(32 * 1024)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取 Yocto 响应失败：{e}"))?;
    let resp = String::from_utf8_lossy(&buf);
    let (_, body) = resp
        .split_once("\r\n\r\n")
        .ok_or("Yocto HTTP 响应头不完整")?;
    parse_yocto_lux_json(body)
}

/// Query Windows built-in Ambient Light Sensor (ALS) via Sensors API COM.
/// Safely returns a descriptive error when no ALS hardware is installed.
#[cfg(windows)]
pub fn read_windows_als_lux() -> Result<f32, String> {
    use std::ffi::c_void;
    use windows::core::{GUID, HRESULT};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };

    // CLSID_SensorManager {77A1C827-FCD2-4689-8915-9D613CC5FA3E}
    const CLSID_SENSOR_MANAGER: GUID = GUID::from_u128(0x77A1C827_FCD2_4689_8915_9D613CC5FA3E);
    // IID_ISensorManager {BD77DB67-45A8-42DC-8D00-6DCF15F8377A}
    const IID_ISENSOR_MANAGER: GUID = GUID::from_u128(0xBD77DB67_45A8_42DC_8D00_6DCF15F8377A);
    // SENSOR_TYPE_AMBIENT_LIGHT {97F115C8-599A-4153-8894-D2D12899918A}
    const SENSOR_TYPE_AMBIENT_LIGHT: GUID = GUID::from_u128(0x97F115C8_599A_4153_8894_D2D12899918A);
    // SENSOR_DATA_TYPE_LIGHT_LEVEL_LUX {E4C77CE2-DCB7-46E9-8439-4FEC548833A6}, pid 2
    #[repr(C)]
    struct PropertyKey {
        fmtid: GUID,
        pid: u32,
    }
    const PKEY_LUX: PropertyKey = PropertyKey {
        fmtid: GUID::from_u128(0xE4C77CE2_DCB7_46E9_8439_4FEC548833A6),
        pid: 2,
    };

    #[repr(C)]
    struct RawPropVariant {
        vt: u16,
        r1: u16,
        r2: u16,
        r3: u16,
        data: [u8; 16],
    }

    #[repr(C)]
    struct ComObj {
        vtable: *const *const c_void,
    }
    unsafe fn release(ptr: *mut ComObj) {
        if !ptr.is_null() {
            let f: extern "system" fn(*mut ComObj) -> u32 =
                std::mem::transmute(*(*ptr).vtable.add(2));
            f(ptr);
        }
    }

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = init_hr.is_ok();
        let res = (|| -> Result<f32, String> {
            let mut mgr: *mut ComObj = std::ptr::null_mut();
            let hr = CoCreateInstance::<_, windows::core::IUnknown>(
                &CLSID_SENSOR_MANAGER,
                None,
                CLSCTX_INPROC_SERVER,
            );
            let unk = match hr {
                Ok(u) => u,
                Err(_) => return Err("当前系统未启用 Windows 传感器服务 (ALS)".into()),
            };
            let qi_hr = windows::core::Interface::query(
                &unk,
                &IID_ISENSOR_MANAGER,
                &mut mgr as *mut *mut ComObj as *mut *mut c_void,
            );
            if qi_hr.is_err() || mgr.is_null() {
                return Err("当前系统不支持 ISensorManager".into());
            }
            // ISensorManager::GetSensorsByType is vtable index 4 (after QI, AddRef, Release, GetSensorsByCategory)
            let get_by_type: extern "system" fn(
                *mut ComObj,
                *const GUID,
                *mut *mut ComObj,
            ) -> HRESULT = std::mem::transmute(*(*mgr).vtable.add(4));
            let mut coll: *mut ComObj = std::ptr::null_mut();
            let hr = get_by_type(mgr, &SENSOR_TYPE_AMBIENT_LIGHT, &mut coll);
            release(mgr);
            if hr.is_err() || coll.is_null() {
                return Err("当前设备未检测到内置环境光传感器 (ALS)".into());
            }
            // ISensorCollection::GetCount is vtable index 4 (QI, AddRef, Release, GetAt, GetCount)
            let get_count: extern "system" fn(*mut ComObj, *mut u32) -> HRESULT =
                std::mem::transmute(*(*coll).vtable.add(4));
            let mut count = 0u32;
            let hr = get_count(coll, &mut count);
            if hr.is_err() || count == 0 {
                release(coll);
                return Err("当前设备未检测到内置环境光传感器 (ALS)".into());
            }
            let get_at: extern "system" fn(*mut ComObj, u32, *mut *mut ComObj) -> HRESULT =
                std::mem::transmute(*(*coll).vtable.add(3));
            let mut sensor: *mut ComObj = std::ptr::null_mut();
            let hr = get_at(coll, 0, &mut sensor);
            release(coll);
            if hr.is_err() || sensor.is_null() {
                return Err("无法访问内置环境光传感器".into());
            }
            // ISensor::GetData is vtable index 16
            let get_data: extern "system" fn(*mut ComObj, *mut *mut ComObj) -> HRESULT =
                std::mem::transmute(*(*sensor).vtable.add(16));
            let mut report: *mut ComObj = std::ptr::null_mut();
            let hr = get_data(sensor, &mut report);
            release(sensor);
            if hr.is_err() || report.is_null() {
                return Err("环境光传感器暂无可用读数（可能需要权限或传感器休眠）".into());
            }
            // ISensorDataReport::GetSensorValue is vtable index 4 (QI, AddRef, Release, GetTimestamp, GetSensorValue)
            let get_val: extern "system" fn(
                *mut ComObj,
                *const PropertyKey,
                *mut RawPropVariant,
            ) -> HRESULT = std::mem::transmute(*(*report).vtable.add(4));
            let mut pv = RawPropVariant {
                vt: 0,
                r1: 0,
                r2: 0,
                r3: 0,
                data: [0; 16],
            };
            let hr = get_val(report, &PKEY_LUX, &mut pv);
            release(report);
            if hr.is_err() {
                return Err("环境光传感器未返回光照度字段".into());
            }
            // VT_R4 = 4 (f32), VT_R8 = 5 (f64), VT_UI4 = 19 (u32), VT_I4 = 3 (i32)
            let lux = match pv.vt {
                4 => f32::from_le_bytes([pv.data[0], pv.data[1], pv.data[2], pv.data[3]]),
                5 => f64::from_le_bytes([
                    pv.data[0], pv.data[1], pv.data[2], pv.data[3], pv.data[4], pv.data[5],
                    pv.data[6], pv.data[7],
                ]) as f32,
                19 => u32::from_le_bytes([pv.data[0], pv.data[1], pv.data[2], pv.data[3]]) as f32,
                3 => i32::from_le_bytes([pv.data[0], pv.data[1], pv.data[2], pv.data[3]]) as f32,
                other => return Err(format!("环境光读数类型不受支持（VT={other}）")),
            };
            if !lux.is_finite() || lux < 0.0 {
                return Err("环境光传感器返回无效光照度".into());
            }
            Ok(lux)
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

#[cfg(not(windows))]
pub fn read_windows_als_lux() -> Result<f32, String> {
    Err("仅 Windows 支持内置环境光传感器".into())
}

pub fn sample_lux(cfg: &AmbientLightConfig, test_mode: bool) -> Result<f32, String> {
    if test_mode {
        return Ok(240.0);
    }
    match cfg.source {
        AmbientSource::WindowsAls => read_windows_als_lux(),
        AmbientSource::YoctoHttp => read_yocto_http_lux(&cfg.yocto_url),
        AmbientSource::Simulated => Ok(240.0),
    }
}

/// Offline deterministic simulation covering lux ramp-up/down, hysteresis
/// deadband, 10-minute manual override yield, and Yocto JSON parsing.
pub fn run_simulation() -> Result<Value, String> {
    let mut ctrl = AmbientController::default();
    let mut trace = Vec::new();
    let samples = [
        ("dark_room_1", 10.0f32, 10_000u64, false),
        ("dark_room_2", 12.0, 15_000, false),
        ("tiny_jitter", 14.0, 20_000, false),
        ("bright_desk_1", 300.0, 25_000, false),
        ("bright_desk_2", 500.0, 30_000, false),
        ("bright_desk_3", 600.0, 35_000, false),
        ("manual_override_active", 5.0, 40_000, true),
        (
            "after_yield_expired",
            5.0,
            40_000 + MANUAL_YIELD_MS + 1000,
            false,
        ),
        (
            "after_yield_settle",
            5.0,
            40_000 + MANUAL_YIELD_MS + 6000,
            false,
        ),
    ];
    for (label, lux, now_ms, trigger_manual) in samples {
        if trigger_manual {
            ctrl.notify_manual(now_ms - 1000);
        }
        let decision = ctrl.evaluate(lux, now_ms, 4);
        trace.push(json!({
            "step": label,
            "lux": lux,
            "now_ms": now_ms,
            "decision": decision
        }));
    }
    let yocto_direct = parse_yocto_lux_json(r#"{"currentValue":"142.5"}"#)?;
    let yocto_nested = parse_yocto_lux_json(r#"{"lightSensor":{"currentValue":"318.2"}}"#)?;
    Ok(json!({
        "simulated": true,
        "no_real_display_write": true,
        "trace": trace,
        "yocto_direct_lux": yocto_direct,
        "yocto_nested_lux": yocto_nested,
        "yocto_direct_percent": lux_to_percent(yocto_direct),
        "yocto_nested_percent": lux_to_percent(yocto_nested)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lux_curve_is_monotonic_and_bounded() {
        assert_eq!(lux_to_percent(-5.0), 15);
        assert_eq!(lux_to_percent(0.0), 15);
        assert_eq!(lux_to_percent(1200.0), 100);
        assert_eq!(lux_to_percent(5000.0), 100);
        let levels: Vec<u32> = [0.0, 20.0, 80.0, 250.0, 600.0, 1200.0]
            .into_iter()
            .map(lux_to_percent)
            .collect();
        assert!(levels.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn controller_applies_hysteresis_and_manual_yield() {
        let report = run_simulation().unwrap();
        let trace = report["trace"].as_array().unwrap();
        assert!(trace[0]["decision"].get("Apply").is_some());
        assert!(trace[2]["decision"].get("SuppressedHysteresis").is_some());
        assert_eq!(trace[6]["decision"], "YieldedManual");
        assert!(trace[7]["decision"].get("Apply").is_some());
        assert!((report["yocto_direct_lux"].as_f64().unwrap() - 142.5).abs() < 0.01);
        assert!((report["yocto_nested_lux"].as_f64().unwrap() - 318.2).abs() < 0.01);
    }
}
