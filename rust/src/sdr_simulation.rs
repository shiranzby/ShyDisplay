use crate::{
    sdr_white::{ensure_current, execute, failure, Action, Display, Update},
    storage,
};
use serde_json::{json, Value};
use std::{cell::Cell, fs, path::Path};

const ORIGINAL_ID: &str =
    r"hdr:\\?\DISPLAY#SIM4000#5&test&0&UID4100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
const OTHER_ID: &str =
    r"hdr:\\?\DISPLAY#SIM4000#5&test&0&UID4200#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
const RECOVERY_FILE: &str = "sdr-white-recovery.json";
const READBACK_ERROR: &str = "模拟设备暂时无法回读 SDR 白级";

pub struct SimDisplay {
    hdr: bool,
    raw: u32,
    reads: usize,
    writes: usize,
    fail_after_write: bool,
    fail_next_read: bool,
}

impl Default for SimDisplay {
    fn default() -> Self {
        Self {
            hdr: true,
            raw: 1600,
            reads: 0,
            writes: 0,
            fail_after_write: false,
            fail_next_read: false,
        }
    }
}

impl Display for SimDisplay {
    fn hdr_enabled(&self) -> Result<bool, String> {
        Ok(self.hdr)
    }

    fn read(&mut self) -> Result<u32, String> {
        self.reads += 1;
        if std::mem::take(&mut self.fail_next_read) {
            return Err(READBACK_ERROR.into());
        }
        Ok(self.raw)
    }

    fn write(&mut self, raw: u32, current: &dyn Fn() -> bool) -> Result<(), String> {
        ensure_current(current)?;
        if !self.hdr {
            return Err("请先在 Windows 设置中启用该显示器的 HDR".into());
        }
        if !crate::sdr_white::valid_raw(raw) {
            return Err(format!("目标 SDR 白级原始值 {raw} 超出量程"));
        }
        self.writes += 1;
        self.raw = raw;
        self.fail_next_read = std::mem::take(&mut self.fail_after_write);
        Ok(())
    }
}

struct CancelDuringPreparation<'a> {
    display: &'a mut SimDisplay,
    current: &'a Cell<bool>,
}

impl Display for CancelDuringPreparation<'_> {
    fn hdr_enabled(&self) -> Result<bool, String> {
        self.display.hdr_enabled()
    }

    fn read(&mut self) -> Result<u32, String> {
        self.display.read()
    }

    fn write(&mut self, raw: u32, current: &dyn Fn() -> bool) -> Result<(), String> {
        self.current.set(false);
        self.display.write(raw, current)
    }
}

struct ScratchGuard(std::path::PathBuf);
impl Drop for ScratchGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Called with the isolated directory validated by the command-line parser.
pub fn run(dir: &Path) -> Result<(), String> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let scratch = dir.join(format!("sdr-white-replay-{}-{seq}", std::process::id()));
    fs::create_dir(&scratch).map_err(|error| format!("无法创建独立 SDR 白级回放目录：{error}"))?;
    let guard = ScratchGuard(scratch.clone());
    let report = replay(&scratch)?;
    storage::atomic_json(&dir.join("sdr-white-simulation.json"), &report)?;
    if report["passed"] != true {
        return Err("SDR 白级回放结果不符合恢复约束".into());
    }
    let result =
        fs::remove_dir(&scratch).map_err(|error| format!("无法清理 SDR 白级回放目录：{error}"));
    if result.is_ok() {
        std::mem::forget(guard);
    }
    result
}

fn rejected(result: &Result<Update, String>, reason: &str) -> bool {
    result.as_ref().is_err_and(|error| error.contains(reason))
}

fn replay(dir: &Path) -> Result<Value, String> {
    let journal = dir.join(RECOVERY_FILE);
    let set = |nits, expected_raw| Action::Set { nits, expected_raw };
    let on_original =
        |action, display: &mut SimDisplay| execute(dir, ORIGINAL_ID, action, display, || true);
    let mut original = SimDisplay {
        hdr: false,
        ..SimDisplay::default()
    };
    let hdr_off_refresh = on_original(Action::Refresh, &mut original)?;
    let hdr_off_write = on_original(set(200, 1600), &mut original);
    let hdr_off_passed = hdr_off_refresh.raw.is_none()
        && !hdr_off_refresh.writable
        && rejected(&hdr_off_write, "启用该显示器的 HDR")
        && original.reads == 0
        && original.writes == 0
        && !journal.exists();

    original.hdr = true;
    let fresh = on_original(Action::Refresh, &mut original)?;
    let baseline = 1763;
    original.raw = baseline;
    let stale = on_original(set(200, 1600), &mut original);
    let stale_passed = fresh.writable
        && fresh.raw == Some(1600)
        && rejected(&stale, "请刷新")
        && original.writes == 0
        && !journal.exists();

    let bad_nits = [76, 82, 484].map(|nits| on_original(set(nits, baseline), &mut original));
    original.raw = 999;
    let bad_raw = on_original(Action::Refresh, &mut original);
    let range_passed = bad_nits.iter().all(|result| rejected(result, "80–480 nit"))
        && rejected(&bad_raw, "超出可恢复量程")
        && original.writes == 0
        && !journal.exists();
    original.raw = baseline;

    original.fail_after_write = true;
    let unconfirmed = on_original(set(480, baseline), &mut original);
    let after_failed_write = original.raw;
    let saved =
        fs::read(&journal).map_err(|error| format!("回读失败后无法读取恢复记录：{error}"))?;
    let recovery: Value = serde_json::from_slice(&saved).map_err(|error| error.to_string())?;
    let pending = failure(dir, ORIGINAL_ID, READBACK_ERROR.into());
    let journal_passed = rejected(&unconfirmed, READBACK_ERROR)
        && original.writes == 1
        && after_failed_write == 6000
        && recovery == json!({"version": 1, "display_id": ORIGINAL_ID, "original": baseline})
        && pending.pending
        && !pending.writable;

    let mut other = SimDisplay {
        raw: 2100,
        ..SimDisplay::default()
    };
    let wrong_screen = execute(dir, OTHER_ID, Action::Restore, &mut other, || true);
    let blocked = rejected(&wrong_screen, "没有待恢复")
        && other.raw == 2100
        && other.writes == 0
        && fs::read(&journal).is_ok_and(|bytes| bytes == saved);
    let current = Cell::new(true);
    let cancelled = execute(
        dir,
        ORIGINAL_ID,
        Action::Restore,
        &mut CancelDuringPreparation {
            display: &mut original,
            current: &current,
        },
        || current.get(),
    );
    let cancellation_passed = rejected(&cancelled, "状态已变化")
        && original.raw == after_failed_write
        && original.writes == 1
        && fs::read(&journal).is_ok_and(|bytes| bytes == saved);
    let restored = on_original(Action::Restore, &mut original)?;
    let recovered = restored.raw == Some(baseline)
        && restored.writable
        && !restored.pending
        && original.raw == baseline
        && original.writes == 2
        && !journal.exists();

    let low = on_original(set(80, baseline), &mut original)?;
    let high = on_original(set(480, 1000), &mut original)?;
    let confirmed = low.raw == Some(1000)
        && high.raw == Some(6000)
        && !low.pending
        && !high.pending
        && original.writes == 4
        && !journal.exists();
    let offset = on_original(Action::OffsetNits(-80), &mut original)?;
    let set_nits = on_original(Action::SetNits(240), &mut original)?;
    let hotkey_actions_passed = offset.raw == Some(5000)
        && set_nits.raw == Some(3000)
        && original.raw == 3000
        && original.writes == 6
        && !journal.exists();
    Ok(json!({
        "simulated": true,
        "no_real_display_write": true,
        "passed": hdr_off_passed && stale_passed && range_passed && journal_passed
            && blocked && cancellation_passed && recovered && confirmed && hotkey_actions_passed,
        "cases": {
            "hdr_disabled": { "passed": hdr_off_passed, "refresh": hdr_off_refresh, "set": hdr_off_write },
            "stale_reading": { "passed": stale_passed, "refresh": fresh, "set": stale },
            "invalid_range": { "passed": range_passed, "set": bad_nits, "read": bad_raw },
            "failed_readback": { "passed": journal_passed, "set": unconfirmed,
                "raw_after_write": after_failed_write, "recovery": recovery, "state": pending },
            "wrong_screen_restore": { "passed": blocked, "id": OTHER_ID, "restore": wrong_screen,
                "raw": other.raw, "writes": other.writes },
            "cancelled_restore": { "passed": cancellation_passed, "restore": cancelled },
            "restore_original": { "passed": recovered, "restore": restored },
            "confirm_range_limits": { "passed": confirmed, "80_nit": low, "480_nit": high },
            "hotkey_actions": {
                "passed": hotkey_actions_passed,
                "offset": offset,
                "set_nits": set_nits
            }
        },
        "recovery_cleared": !journal.exists()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdr_white_replays_an_unconfirmed_write_and_exact_restore() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../.local")
            .join(format!(
                "sdr-white-test-{}-{}",
                std::process::id(),
                storage::test_sequence()
            ));
        fs::create_dir_all(&dir).unwrap();
        run(&dir).unwrap();
        let evidence = dir.join("sdr-white-simulation.json");
        let report: Value = serde_json::from_slice(&fs::read(&evidence).unwrap()).unwrap();
        assert_eq!(report["no_real_display_write"], true);
        assert_eq!(report["cases"]["restore_original"]["restore"]["raw"], 1763);
        assert_eq!(report["recovery_cleared"], true);
        fs::remove_file(evidence).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
