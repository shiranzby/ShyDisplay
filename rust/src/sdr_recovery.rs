use crate::{
    sdr_white::{valid_id, valid_raw},
    storage,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::ErrorKind, path::PathBuf};

const VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
struct RecoveryFile {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    display_id: String,
    original_raw: u32,
}

/// Stores one layer's SDR baselines. The display worker serializes updates.
pub struct FileSdrRecovery(pub PathBuf);

impl FileSdrRecovery {
    /// Keys are lowercase full `hdr:` identities.
    pub fn load(&self) -> Result<BTreeMap<String, u32>, String> {
        let text = match fs::read_to_string(&self.0) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(format!("无法读取 SDR 白级恢复记录：{error}")),
        };
        let file: RecoveryFile = serde_json::from_str(&text)
            .map_err(|error| format!("SDR 白级恢复记录损坏，原文件已保留：{error}"))?;
        if file.version != VERSION {
            return Err(format!(
                "不支持 SDR 白级恢复记录版本 {}，原文件已保留",
                file.version
            ));
        }
        normalize(
            file.entries
                .iter()
                .map(|entry| (entry.display_id.as_str(), entry.original_raw)),
        )
        .map_err(|error| format!("{error}，原文件已保留"))
    }

    pub fn save(&self, originals: &BTreeMap<String, u32>) -> Result<(), String> {
        let existing = self.load()?;
        let originals = normalize(originals.iter().map(|(id, raw)| (id.as_str(), *raw)))?;
        if originals.is_empty() {
            return match fs::remove_file(&self.0) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!("无法清除 SDR 白级恢复记录：{error}")),
            };
        }
        if originals == existing {
            return Ok(());
        }
        storage::atomic_json(
            &self.0,
            &RecoveryFile {
                version: VERSION,
                entries: originals
                    .into_iter()
                    .map(|(display_id, original_raw)| Entry {
                        display_id,
                        original_raw,
                    })
                    .collect(),
            },
        )
    }
}

fn normalize<'a>(
    entries: impl IntoIterator<Item = (&'a str, u32)>,
) -> Result<BTreeMap<String, u32>, String> {
    let mut originals = BTreeMap::new();
    for (id, raw) in entries {
        let id = id.to_ascii_lowercase();
        if !valid_id(&id) || !valid_raw(raw) {
            return Err("SDR 白级恢复记录中的显示器身份或原值无效".into());
        }
        if originals.insert(id, raw).is_some() {
            return Err("SDR 白级恢复记录包含重复的显示器身份".into());
        }
    }
    Ok(originals)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = r"hdr:\\?\display#panel#instance0#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const SECOND: &str = r"hdr:\\?\display#panel#instance1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn test_store() -> FileSdrRecovery {
        FileSdrRecovery(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-sdr-recovery-{}-{}.json",
            std::process::id(),
            storage::test_sequence()
        )))
    }

    #[test]
    fn saves_distinct_screens_and_removes_only_confirmed_entries() {
        let store = test_store();
        assert!(store.load().unwrap().is_empty());
        let mut originals =
            BTreeMap::from([(FIRST.to_ascii_uppercase(), 1501), (SECOND.into(), 6000)]);
        store.save(&originals).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&store.0).unwrap()).unwrap();
        assert_eq!(saved["version"], 1);
        assert_eq!(
            saved["entries"][0],
            serde_json::json!({ "display_id": FIRST, "original_raw": 1501 })
        );
        originals = store.load().unwrap();
        assert_eq!(originals.remove(FIRST), Some(1501));
        store.save(&originals).unwrap();
        assert_eq!(
            store.load().unwrap(),
            BTreeMap::from([(SECOND.into(), 6000)])
        );
        store.save(&BTreeMap::new()).unwrap();
        assert!(!store.0.exists());
        store.save(&BTreeMap::new()).unwrap();
    }

    #[test]
    fn corrupt_or_invalid_file_survives_load_and_save() {
        let store = test_store();
        for (version, display_id, raw) in
            [(2, FIRST, 1500), (1, "hdr:DISPLAY1", 1500), (1, FIRST, 999)]
        {
            let file = serde_json::json!({
                "version": version,
                "entries": [{ "display_id": display_id, "original_raw": raw }],
            });
            fs::write(&store.0, file.to_string()).unwrap();
            assert!(store.load().is_err());
            assert!(store.save(&BTreeMap::new()).is_err());
            assert_eq!(fs::read_to_string(&store.0).unwrap(), file.to_string());
        }
        let duplicate = serde_json::json!({
            "version": 1,
            "entries": [
                { "display_id": FIRST, "original_raw": 1500 },
                { "display_id": FIRST.to_ascii_uppercase(), "original_raw": 1600 },
            ],
        });
        fs::write(&store.0, duplicate.to_string()).unwrap();
        assert!(store.load().unwrap_err().contains("重复"));
        assert!(store
            .save(&BTreeMap::from([(SECOND.into(), 2500)]))
            .is_err());
        assert_eq!(fs::read_to_string(&store.0).unwrap(), duplicate.to_string());
        fs::write(&store.0, b"{").unwrap();
        assert!(store.load().unwrap_err().contains("损坏"));
        assert!(store.save(&BTreeMap::new()).is_err());
        assert_eq!(fs::read(&store.0).unwrap(), b"{");
        fs::remove_file(&store.0).unwrap();
    }
}
