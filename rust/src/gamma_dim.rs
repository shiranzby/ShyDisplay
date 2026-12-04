//! Experimental v1.18-beta software Gamma ramp dimming below hardware 0%.
//!
//! Always snapshots each display's original 256-entry RGB LUT to
//! `gamma-recovery.json` via atomic JSON BEFORE applying any software darkening,
//! enforces a 15% minimum luminance floor (`dim_percent <= 85`), and restores
//! the exact original LUT on disable, exit, or crash recovery.
use crate::{config::GammaDimConfig, storage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub const GAMMA_RECOVERY_FILE_NAME: &str = "gamma-recovery.json";
pub const MAX_DIM_PERCENT: u32 = GammaDimConfig::MAX_DIM_PERCENT;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GammaRamp {
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

impl GammaRamp {
    pub fn identity() -> Self {
        let channel: Vec<u16> = (0..256).map(|i| (i * 256) as u16).collect();
        Self {
            red: channel.clone(),
            green: channel.clone(),
            blue: channel,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.red.len() == 256 && self.green.len() == 256 && self.blue.len() == 256
    }

    /// Scale the baseline gamma ramp downward by `dim_percent` (clamped to 0..=85%).
    pub fn scaled(&self, dim_percent: u32) -> Self {
        let clamped = dim_percent.min(MAX_DIM_PERCENT);
        if clamped == 0 {
            return self.clone();
        }
        let scale = f64::from(100 - clamped) / 100.0;
        let map_channel = |ch: &[u16]| -> Vec<u16> {
            ch.iter()
                .map(|&v| (f64::from(v) * scale).round().clamp(0.0, 65535.0) as u16)
                .collect()
        };
        Self {
            red: map_channel(&self.red),
            green: map_channel(&self.green),
            blue: map_channel(&self.blue),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct GammaRecoveryFile {
    schema_version: u32,
    baselines: BTreeMap<String, GammaRamp>,
}

pub trait GammaBackend {
    fn list_displays(&self) -> Vec<String>;
    fn get_ramp(&self, display_name: &str) -> Result<GammaRamp, String>;
    fn set_ramp(&mut self, display_name: &str, ramp: &GammaRamp) -> Result<(), String>;
}

fn recovery_path(dir: &Path) -> PathBuf {
    dir.join(GAMMA_RECOVERY_FILE_NAME)
}

pub fn load_recovery(dir: &Path) -> Result<BTreeMap<String, GammaRamp>, String> {
    let path = recovery_path(dir);
    match fs::read_to_string(&path) {
        Ok(text) => {
            let parsed: GammaRecoveryFile =
                serde_json::from_str(text.trim_start_matches('\u{feff}'))
                    .map_err(|e| format!("Gamma 恢复记录解析失败：{e}"))?;
            if parsed.schema_version != 1 || parsed.baselines.values().any(|ramp| !ramp.is_valid())
            {
                return Err("Gamma 恢复记录格式无效，已保留原文件".into());
            }
            Ok(parsed.baselines)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("无法读取 Gamma 恢复记录：{e}")),
    }
}

fn save_recovery(dir: &Path, baselines: &BTreeMap<String, GammaRamp>) -> Result<(), String> {
    storage::atomic_json(
        &recovery_path(dir),
        &GammaRecoveryFile {
            schema_version: 1,
            baselines: baselines.clone(),
        },
    )
}

fn clear_recovery(dir: &Path) -> Result<(), String> {
    let path = recovery_path(dir);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("无法清理 Gamma 恢复记录：{e}")),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GammaApplySummary {
    pub active: bool,
    pub dim_percent: u32,
    pub applied_displays: Vec<String>,
    pub restored_displays: Vec<String>,
    pub warnings: Vec<String>,
}

/// Apply software Gamma dimming (or restore baselines when disabled or `dim_percent == 0`).
pub fn apply_gamma_dim(
    dir: &Path,
    cfg: GammaDimConfig,
    backend: &mut dyn GammaBackend,
) -> Result<GammaApplySummary, String> {
    cfg.validate()?;
    let mut baselines = load_recovery(dir)?;
    if !cfg.enabled || cfg.dim_percent == 0 {
        return restore_gamma_dim(dir, backend);
    }

    let displays = backend.list_displays();
    let mut warnings = Vec::new();
    let mut new_baselines = false;
    for display in &displays {
        if !baselines.contains_key(display) {
            match backend.get_ramp(display) {
                Ok(ramp) if ramp.is_valid() => {
                    baselines.insert(display.clone(), ramp);
                    new_baselines = true;
                }
                Ok(_) => warnings.push(format!("{display}：读取到无效 Gamma 表，已跳过")),
                Err(err) => warnings.push(format!("{display}：{err}")),
            }
        }
    }
    if new_baselines && !baselines.is_empty() {
        save_recovery(dir, &baselines)?;
    }

    let mut applied_displays = Vec::new();
    for display in &displays {
        let Some(base) = baselines.get(display) else {
            continue;
        };
        let target = base.scaled(cfg.dim_percent);
        match backend.set_ramp(display, &target) {
            Ok(()) => applied_displays.push(display.clone()),
            Err(err) => warnings.push(format!("{display}：{err}")),
        }
    }
    Ok(GammaApplySummary {
        active: !applied_displays.is_empty(),
        dim_percent: cfg.dim_percent,
        applied_displays,
        restored_displays: Vec::new(),
        warnings,
    })
}

/// Restore every saved display Gamma LUT back to its recorded baseline.
pub fn restore_gamma_dim(
    dir: &Path,
    backend: &mut dyn GammaBackend,
) -> Result<GammaApplySummary, String> {
    let mut baselines = load_recovery(dir)?;
    if baselines.is_empty() {
        return Ok(GammaApplySummary {
            active: false,
            dim_percent: 0,
            applied_displays: Vec::new(),
            restored_displays: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let mut restored_displays = Vec::new();
    let mut warnings = Vec::new();
    let keys: Vec<String> = baselines.keys().cloned().collect();
    for display in keys {
        let ramp = &baselines[&display];
        match backend.set_ramp(&display, ramp) {
            Ok(()) => {
                restored_displays.push(display.clone());
                baselines.remove(&display);
            }
            Err(err) => warnings.push(format!("{display}：{err}")),
        }
    }
    if baselines.is_empty() {
        clear_recovery(dir)?;
    } else {
        save_recovery(dir, &baselines)?;
    }
    Ok(GammaApplySummary {
        active: false,
        dim_percent: 0,
        applied_displays: Vec::new(),
        restored_displays,
        warnings,
    })
}

#[cfg(windows)]
#[link(name = "gdi32")]
extern "system" {
    fn GetDeviceGammaRamp(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        lp_ramp: *mut std::ffi::c_void,
    ) -> windows::Win32::Foundation::BOOL;
    fn SetDeviceGammaRamp(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        lp_ramp: *const std::ffi::c_void,
    ) -> windows::Win32::Foundation::BOOL;
}

#[cfg(windows)]
pub struct NativeGammaBackend;

#[cfg(windows)]
impl NativeGammaBackend {
    fn open_dc(display_name: &str) -> Result<windows::Win32::Graphics::Gdi::HDC, String> {
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::Gdi::CreateDCW;
        let driver: Vec<u16> = "DISPLAY\0".encode_utf16().collect();
        let device: Vec<u16> = display_name.encode_utf16().chain(Some(0)).collect();
        let dc = unsafe {
            CreateDCW(
                PCWSTR(driver.as_ptr()),
                PCWSTR(device.as_ptr()),
                PCWSTR::null(),
                None,
            )
        };
        if dc.0.is_null() {
            return Err(format!("无法打开显示设备 DC：{display_name}"));
        }
        Ok(dc)
    }
}

#[cfg(windows)]
impl GammaBackend for NativeGammaBackend {
    fn list_displays(&self) -> Vec<String> {
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::Gdi::{
            EnumDisplayDevicesW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ACTIVE,
        };
        let mut names = Vec::new();
        for index in 0..32u32 {
            let mut dev = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut dev, 0) }.as_bool() {
                break;
            }
            if dev.StateFlags & DISPLAY_DEVICE_ACTIVE == 0 {
                continue;
            }
            let end = dev
                .DeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dev.DeviceName.len());
            let name = String::from_utf16_lossy(&dev.DeviceName[..end]);
            if !name.is_empty() {
                names.push(name);
            }
        }
        names
    }

    fn get_ramp(&self, display_name: &str) -> Result<GammaRamp, String> {
        use windows::Win32::Graphics::Gdi::DeleteDC;
        let dc = Self::open_dc(display_name)?;
        let mut raw = [[0u16; 256]; 3];
        let ok = unsafe { GetDeviceGammaRamp(dc, raw.as_mut_ptr().cast()) }.as_bool();
        unsafe {
            let _ = DeleteDC(dc);
        }
        if !ok {
            return Err("GetDeviceGammaRamp 不受当前显示驱动支持".into());
        }
        Ok(GammaRamp {
            red: raw[0].to_vec(),
            green: raw[1].to_vec(),
            blue: raw[2].to_vec(),
        })
    }

    fn set_ramp(&mut self, display_name: &str, ramp: &GammaRamp) -> Result<(), String> {
        use windows::Win32::Graphics::Gdi::DeleteDC;
        if !ramp.is_valid() {
            return Err("Gamma 查找表长度无效".into());
        }
        let dc = Self::open_dc(display_name)?;
        let mut raw = [[0u16; 256]; 3];
        raw[0].copy_from_slice(&ramp.red);
        raw[1].copy_from_slice(&ramp.green);
        raw[2].copy_from_slice(&ramp.blue);
        let ok = unsafe { SetDeviceGammaRamp(dc, raw.as_ptr().cast()) }.as_bool();
        unsafe {
            let _ = DeleteDC(dc);
        }
        if !ok {
            return Err("SetDeviceGammaRamp 写入被显示驱动拒绝".into());
        }
        Ok(())
    }
}

/// Deterministic in-memory Gamma backend used in `--ui-test` and `--simulate-gamma`.
#[derive(Default)]
pub struct SimGammaBackend {
    pub ramps: BTreeMap<String, GammaRamp>,
    pub writes: Vec<(String, u16)>,
}

impl SimGammaBackend {
    pub fn with_displays(names: &[&str]) -> Self {
        let ramps = names
            .iter()
            .map(|name| ((*name).to_owned(), GammaRamp::identity()))
            .collect();
        Self {
            ramps,
            writes: Vec::new(),
        }
    }
}

impl GammaBackend for SimGammaBackend {
    fn list_displays(&self) -> Vec<String> {
        self.ramps.keys().cloned().collect()
    }

    fn get_ramp(&self, display_name: &str) -> Result<GammaRamp, String> {
        self.ramps
            .get(display_name)
            .cloned()
            .ok_or_else(|| format!("未找到模拟显示器：{display_name}"))
    }

    fn set_ramp(&mut self, display_name: &str, ramp: &GammaRamp) -> Result<(), String> {
        if !ramp.is_valid() {
            return Err("Gamma LUT 无效".into());
        }
        let entry = self
            .ramps
            .get_mut(display_name)
            .ok_or_else(|| format!("未找到模拟显示器：{display_name}"))?;
        *entry = ramp.clone();
        self.writes.push((display_name.to_owned(), ramp.red[255]));
        Ok(())
    }
}

pub fn run_simulation(dir: &Path) -> Result<Value, String> {
    let mut backend = SimGammaBackend::with_displays(&[r"\\.\DISPLAY1", r"\\.\DISPLAY2"]);
    let peak_before = backend.ramps[r"\\.\DISPLAY1"].red[255];

    let step_dim = apply_gamma_dim(
        dir,
        GammaDimConfig {
            enabled: true,
            dim_percent: 50,
        },
        &mut backend,
    )?;
    let peak_50 = backend.ramps[r"\\.\DISPLAY1"].red[255];
    let recovery_exists_during_dim = recovery_path(dir).exists();

    let step_floor = apply_gamma_dim(
        dir,
        GammaDimConfig {
            enabled: true,
            dim_percent: MAX_DIM_PERCENT,
        },
        &mut backend,
    )?;
    let peak_floor = backend.ramps[r"\\.\DISPLAY1"].red[255];

    let reject_over_floor = GammaDimConfig {
        enabled: true,
        dim_percent: 95,
    }
    .validate()
    .is_err();

    let step_restore = apply_gamma_dim(
        dir,
        GammaDimConfig {
            enabled: false,
            dim_percent: 0,
        },
        &mut backend,
    )?;
    let peak_restored = backend.ramps[r"\\.\DISPLAY1"].red[255];
    let recovery_cleaned = !recovery_path(dir).exists();

    Ok(json!({
        "simulated": true,
        "no_real_display_write": true,
        "peak_before": peak_before,
        "peak_50": peak_50,
        "peak_floor_85": peak_floor,
        "peak_restored": peak_restored,
        "recovery_exists_during_dim": recovery_exists_during_dim,
        "recovery_cleaned": recovery_cleaned,
        "reject_over_floor": reject_over_floor,
        "step_dim": step_dim,
        "step_floor": step_floor,
        "step_restore": step_restore
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_dim_persists_baseline_respects_floor_and_restores_cleanly() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".local")
            .join(format!(
                "gamma-sim-{}-{}",
                std::process::id(),
                crate::storage::test_sequence()
            ));
        fs::create_dir_all(&dir).unwrap();
        let report = run_simulation(&dir).unwrap();
        assert_eq!(report["peak_before"], 65280);
        assert_eq!(report["peak_50"], 32640);
        assert_eq!(report["peak_floor_85"], 9792);
        assert_eq!(report["peak_restored"], 65280);
        assert_eq!(report["recovery_exists_during_dim"], true);
        assert_eq!(report["recovery_cleaned"], true);
        assert_eq!(report["reject_over_floor"], true);
        let _ = fs::remove_dir_all(&dir);
    }
}
