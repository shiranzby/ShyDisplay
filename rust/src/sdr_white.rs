use crate::{config::valid_display_id, storage};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const FILE_NAME: &str = "sdr-white-recovery.json";
pub const MIN_RAW: u32 = 1000;
pub const MAX_RAW: u32 = 6000;
pub const MANUAL_RECOVERY_FILE: &str = FILE_NAME;

pub const fn raw_to_nits(raw: u32) -> u32 {
    ((raw as u64 * 80 + 500) / 1000) as u32
}

/// Match an SDR white level readback against `expected`.
///
/// Windows DisplayConfig writes in 50-raw (4-nit) steps and can quantize a
/// non-50-multiple original baseline (such as 1763) to the nearest 50-raw step
/// (1750) when restoring. Exact matches are required for multiples of 50 or
/// when quantization tolerance is disabled.
pub fn readback_matches(expected: u32, actual: u32, allow_quantized: bool) -> bool {
    if !allow_quantized || expected.is_multiple_of(50) {
        actual == expected
    } else {
        actual.abs_diff(expected) <= 25
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Refresh,
    Set { nits: u32, expected_raw: u32 },
    SetNits(u32),
    OffsetNits(i32),
    Restore,
}

#[derive(Debug, Default, Serialize)]
pub struct Update {
    pub raw: Option<u32>,
    pub writable: bool,
    pub pending: bool,
    pub message: String,
}

pub trait Display {
    fn hdr_enabled(&self) -> Result<bool, String>;
    fn read(&mut self) -> Result<u32, String>;
    /// Recheck `current` after any blocking preparation, just before dispatch.
    fn write(&mut self, raw: u32, current: &dyn Fn() -> bool) -> Result<(), String>;
    /// Read back the written value after a write. Hardware backends may poll
    /// transiently until DisplayConfig reflects `expected`; deterministic
    /// simulations perform a single direct read.
    fn read_after_write(
        &mut self,
        _expected: u32,
        _current: &dyn Fn() -> bool,
    ) -> Result<u32, String> {
        self.read()
    }
}

pub(crate) fn ensure_current(current: &dyn Fn() -> bool) -> Result<(), String> {
    current()
        .then_some(())
        .ok_or_else(|| "显示器连接或操作状态已变化".to_owned())
}

#[derive(Serialize, Deserialize)]
struct Recovery {
    version: u32,
    display_id: String,
    original: u32,
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.strip_prefix("hdr:").is_some_and(valid_display_id)
}

pub(crate) fn valid_raw(raw: u32) -> bool {
    (MIN_RAW..=MAX_RAW).contains(&raw)
}

pub fn pending_display(dir: &Path) -> Result<Option<String>, String> {
    load(dir).map(|record| record.map(|entry| entry.display_id))
}

fn load(dir: &Path) -> Result<Option<Recovery>, String> {
    match fs::read_to_string(dir.join(FILE_NAME)) {
        Ok(text) => {
            let entry: Recovery = serde_json::from_str(&text)
                .map_err(|error| format!("SDR 白级恢复记录损坏，原文件已保留：{error}"))?;
            if entry.version != 1 || !valid_id(&entry.display_id) || !valid_raw(entry.original) {
                return Err("SDR 白级恢复记录无效，原文件已保留".into());
            }
            Ok(Some(entry))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("无法读取 SDR 白级恢复记录：{error}")),
    }
}

pub fn failure(dir: &Path, id: &str, error: String) -> Update {
    let pending = load(dir).ok().flatten();
    let same = pending
        .as_ref()
        .is_some_and(|entry| entry.display_id.eq_ignore_ascii_case(id));
    let message = if same {
        format!("{error}。已保留这台显示器的 SDR 白级原值。")
    } else if pending.is_some() {
        format!("{error}。请先选择有待恢复记录的显示器。")
    } else {
        error
    };
    Update {
        pending: same,
        message,
        ..Update::default()
    }
}

pub fn execute(
    dir: &Path,
    id: &str,
    action: Action,
    display: &mut impl Display,
    current: impl Fn() -> bool,
) -> Result<Update, String> {
    if !valid_id(id) {
        return Err("SDR 白级需要完整的显示器身份".into());
    }
    let check_current = || ensure_current(&current);
    check_current()?;
    let pending = load(dir)?;
    let recorded = pending
        .as_ref()
        .filter(|entry| entry.display_id.eq_ignore_ascii_case(id));
    if !display.hdr_enabled()? {
        if !matches!(action, Action::Refresh) {
            return Err("请先在 Windows 设置中启用该显示器的 HDR".into());
        }
        return Ok(failure(
            dir,
            id,
            "启用该显示器的 HDR 后可调整 SDR 白级".into(),
        ));
    }
    let before = display.read()?;
    check_current()?;
    if !valid_raw(before) {
        return Err(format!("当前 SDR 白级原始值 {before} 超出可恢复量程"));
    }
    let raw = match action {
        Action::Refresh => {
            return Ok(Update {
                raw: Some(before),
                writable: pending.is_none(),
                pending: recorded.is_some(),
                message: if pending.is_none() {
                    "已读取当前 SDR 白级".into()
                } else if recorded.is_some() {
                    "请先恢复上一次未确认的 SDR 白级".into()
                } else {
                    "另一台显示器有待恢复的 SDR 白级".into()
                },
            });
        }
        Action::Set { nits, expected_raw } => {
            if pending.is_some() {
                return Err("请先恢复上一次未确认的 SDR 白级".into());
            }
            if !(80..=480).contains(&nits) || !nits.is_multiple_of(4) {
                return Err("请输入 80–480 nit 的整数，步长为 4 nit".into());
            }
            if before != expected_raw {
                return Err("当前 SDR 白级已变化，请刷新后重新设置".into());
            }
            let raw = nits * 1000 / 80;
            if raw == before {
                return Ok(confirmed(before, "已是该白级，无需调整".into()));
            }
            storage::atomic_json(
                &dir.join(FILE_NAME),
                &Recovery {
                    version: 1,
                    display_id: id.into(),
                    original: before,
                },
            )?;
            raw
        }
        Action::SetNits(nits) => {
            if pending.is_some() {
                return Err("请先恢复上一次未确认的 SDR 白级".into());
            }
            if !(80..=480).contains(&nits) || !nits.is_multiple_of(4) {
                return Err("SDR 白级固定值须为 80–480 nit 的整数，步长为 4 nit".into());
            }
            if nits * 1000 / 80 == before {
                return Ok(confirmed(before, "已是该白级，无需调整".into()));
            }
            storage::atomic_json(
                &dir.join(FILE_NAME),
                &Recovery {
                    version: 1,
                    display_id: id.into(),
                    original: before,
                },
            )?;
            nits * 1000 / 80
        }
        Action::OffsetNits(delta) => {
            if pending.is_some() {
                return Err("请先恢复上一次未确认的 SDR 白级".into());
            }
            if delta == 0 || delta.unsigned_abs() > 400 || delta % 4 != 0 {
                return Err("SDR 白级偏移须为 -400 到 400 nit（步长 4 nit，不能为 0）".into());
            }
            // Operate directly in raw units (4 nit = 50 raw exact) to avoid double floor truncation.
            let delta_raw = i64::from(delta) * 50 / 4;
            let raw = (i64::from(before) + delta_raw).clamp(i64::from(MIN_RAW), i64::from(MAX_RAW))
                as u32;
            if raw == before {
                return Ok(confirmed(before, "SDR 白级已在边界，无需调整".into()));
            }
            storage::atomic_json(
                &dir.join(FILE_NAME),
                &Recovery {
                    version: 1,
                    display_id: id.into(),
                    original: before,
                },
            )?;
            raw
        }
        Action::Restore => recorded.ok_or("这台显示器没有待恢复的 SDR 白级")?.original,
    };
    check_current()?;
    let mut confirmed_raw = raw;
    if raw != before {
        display.write(raw, &current)?;
        check_current()?;
        let after = display.read_after_write(raw, &current)?;
        if !readback_matches(raw, after, matches!(action, Action::Restore)) {
            return Err(format!("SDR 白级回读不符（目标 {raw}，实际 {after}）"));
        }
        confirmed_raw = after;
    }
    check_current()?;
    match fs::remove_file(dir.join(FILE_NAME)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("无法清除 SDR 白级恢复记录：{error}")),
    }
    let nits = f64::from(confirmed_raw) * 80.0 / 1000.0;
    let verb = if matches!(action, Action::Restore) {
        "已恢复"
    } else {
        "已确认"
    };
    Ok(confirmed(
        confirmed_raw,
        format!("{verb} SDR 白级 {nits:.2} nit"),
    ))
}

fn confirmed(raw: u32, message: String) -> Update {
    Update {
        raw: Some(raw),
        writable: true,
        pending: false,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    const DISPLAY_ID: &str =
        r"hdr:\\?\DISPLAY#SIM9000#5&test&0&UID9100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    struct QuantizingDisplay {
        raw: u32,
        quantize_step: Option<u32>,
        override_readback: Option<u32>,
    }

    impl Display for QuantizingDisplay {
        fn hdr_enabled(&self) -> Result<bool, String> {
            Ok(true)
        }
        fn read(&mut self) -> Result<u32, String> {
            Ok(self.raw)
        }
        fn write(&mut self, raw: u32, _: &dyn Fn() -> bool) -> Result<(), String> {
            self.raw = if let Some(forced) = self.override_readback {
                forced
            } else if let Some(step) = self.quantize_step {
                ((raw + step / 2) / step) * step
            } else {
                raw
            };
            Ok(())
        }
    }

    #[test]
    fn readback_matches_enforces_exact_steps_and_allows_quantized_non_step_restore() {
        assert!(readback_matches(2000, 2000, true));
        assert!(!readback_matches(2000, 1990, true));
        assert!(!readback_matches(1763, 1750, false));
        assert!(readback_matches(1763, 1763, true));
        assert!(readback_matches(1763, 1750, true));
        assert!(readback_matches(1775, 1750, true));
        assert!(readback_matches(1775, 1800, true));
        assert!(!readback_matches(1763, 1800, true));
        assert!(!readback_matches(1763, 1900, true));
    }

    #[test]
    fn restore_accepts_quantized_baseline_and_rejects_far_off_readback() {
        let dir = std::env::temp_dir().join(format!(
            "sog-sdr-quantize-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let recovery_path = dir.join(FILE_NAME);
        storage::atomic_json(
            &recovery_path,
            &Recovery {
                version: 1,
                display_id: DISPLAY_ID.into(),
                original: 1763,
            },
        )
        .unwrap();

        // Far-off readback fails and keeps recovery journal intact.
        let mut bad = QuantizingDisplay {
            raw: 3000,
            quantize_step: None,
            override_readback: Some(1900),
        };
        assert!(execute(&dir, DISPLAY_ID, Action::Restore, &mut bad, || true).is_err());
        assert!(recovery_path.exists());

        // Quantized 1763 -> 1750 succeeds and clears recovery journal.
        let mut quantized = QuantizingDisplay {
            raw: 3000,
            quantize_step: Some(50),
            override_readback: None,
        };
        let update = execute(&dir, DISPLAY_ID, Action::Restore, &mut quantized, || true).unwrap();
        assert_eq!(update.raw, Some(1750));
        assert!(update.writable);
        assert!(!update.pending);
        assert!(!recovery_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
