use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(crate) fn test_sequence() -> u64 {
    SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

pub fn atomic_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    atomic_write(path, &data)
}
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("数据文件缺少父目录")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::create_dir_all(parent)
        .map_err(|e| format!("无法创建数据目录 {}：{e}", parent.display()))?;
    // Pass verbatim paths to the raw Win32 replacement APIs, including for
    // profiles nested beyond MAX_PATH.
    #[cfg(windows)]
    let (resolved_parent, resolved_path) = {
        let directory = fs::canonicalize(parent)
            .map_err(|e| format!("无法确认数据目录 {}：{e}", parent.display()))?;
        let file = directory.join(path.file_name().ok_or("数据文件缺少文件名")?);
        (directory, file)
    };
    #[cfg(windows)]
    let (parent, path) = (resolved_parent.as_path(), resolved_path.as_path());
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let mut temp = PathBuf::new();
    let mut file = None;
    for _ in 0..8 {
        let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".sog-{}-{:x}-{seq}.tmp",
            std::process::id(),
            nonce ^ seq
        ));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&candidate)
        {
            Ok(opened) => {
                temp = candidate;
                file = Some(opened);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!("无法创建保存临时文件 {}：{e}", candidate.display()));
            }
        }
    }
    let mut f = file.ok_or_else(|| "无法分配唯一的保存临时文件".to_string())?;
    let result = (|| {
        f.write_all(bytes)
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("无法写入保存临时文件 {}：{e}", temp.display()))?;
        drop(f);
        replace(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
#[cfg(windows)]
fn replace(source: &Path, destination: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::PCWSTR,
        Win32::Storage::FileSystem::{
            MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
            REPLACE_FILE_FLAGS,
        },
    };
    let s: Vec<_> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let d: Vec<_> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut last_error = None;
    for attempt in 0..4 {
        match unsafe {
            MoveFileExW(
                PCWSTR(s.as_ptr()),
                PCWSTR(d.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = Some(error);
                if attempt < 3 {
                    std::thread::sleep(std::time::Duration::from_millis(8 << attempt));
                }
            }
        }
    }

    if destination.is_file() {
        // ReplaceFileW can move the original before a later step fails.
        let backup = source.with_extension("bak");
        let b: Vec<_> = backup.as_os_str().encode_wide().chain(Some(0)).collect();
        match unsafe {
            ReplaceFileW(
                PCWSTR(d.as_ptr()),
                PCWSTR(s.as_ptr()),
                PCWSTR(b.as_ptr()),
                REPLACE_FILE_FLAGS(0),
                None,
                None,
            )
        } {
            Ok(()) => {
                let _ = fs::remove_file(&backup);
                return Ok(());
            }
            Err(error) => {
                if backup.exists() {
                    // A concurrent writer may have already recreated the target.
                    if unsafe {
                        MoveFileExW(
                            PCWSTR(b.as_ptr()),
                            PCWSTR(d.as_ptr()),
                            MOVEFILE_WRITE_THROUGH,
                        )
                    }
                    .is_err()
                    {
                        return Err(format!(
                            "替换失败：{error}；原文件备份：{}",
                            backup.display()
                        ));
                    }
                }
                last_error = Some(error);
            }
        }
    }

    let detail = last_error
        .map(|error| error.to_string())
        .unwrap_or_else(|| "未知错误".into());
    Err(format!(
        "无法替换数据文件 {}：{detail}",
        destination.display()
    ))
}
#[cfg(not(windows))]
fn replace(source: &Path, destination: &Path) -> Result<(), String> {
    fs::rename(source, destination).map_err(|e| e.to_string())
}

pub fn default_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ShyDisplay")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_dir_uses_shydisplay_folder() {
        assert_eq!(
            default_dir().file_name().and_then(|s| s.to_str()),
            Some("ShyDisplay")
        );
    }
    #[test]
    fn atomic_unicode_roundtrip_and_failed_replace_preserves_target() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-storage-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let file = dir.join("中文 路径/settings.json");
        atomic_write(&file, "原值".as_bytes()).unwrap();
        atomic_write(&file, "新值".as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "新值");
        let blocked = dir.join("directory.json");
        fs::create_dir(&blocked).unwrap();
        assert!(atomic_write(&blocked, b"must fail").is_err());
        assert!(blocked.is_dir());
        assert!(!fs::read_dir(&dir).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
        fs::remove_file(&file).unwrap();
        fs::remove_dir(file.parent().unwrap()).unwrap();
        fs::remove_dir(blocked).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_replaces_settings_in_long_unicode_path() {
        use std::os::windows::ffi::OsStrExt;

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-storage-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let outer = dir.join("长路径".repeat(32));
        let inner = outer.join("嵌套目录".repeat(32));
        let file = inner.join("settings.json");
        assert!(file.as_os_str().encode_wide().count() > 260);

        let result = (|| {
            atomic_write(&file, b"original")?;
            atomic_write(&file, b"updated")?;
            fs::read(&file).map_err(|error| error.to_string())
        })();

        if file.exists() {
            fs::remove_file(&file).unwrap();
        }
        for path in [&inner, &outer, &dir] {
            if path.exists() {
                fs::remove_dir(path).unwrap();
            }
        }
        assert_eq!(result.unwrap(), b"updated");
    }

    #[cfg(windows)]
    #[test]
    fn locked_settings_are_preserved_and_can_be_saved_after_release() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-storage-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let file = dir.join("settings.json");
        let original = crate::config::Config::default();
        atomic_json(&file, &original).unwrap();
        let bytes = fs::read(&file).unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&file)
            .unwrap();
        let draft = crate::config::Config {
            delay_ms: 142,
            ..original
        };
        assert!(atomic_json(&file, &draft)
            .unwrap_err()
            .contains("settings.json"));
        assert_eq!(fs::read(&file).unwrap(), bytes);
        drop(lock);
        atomic_json(&file, &draft).unwrap();
        let saved = crate::config::Config::decode(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved.delay_ms, 142);
        fs::remove_file(&file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
