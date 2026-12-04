//! Release update checker & opt-in silent auto-updater (SemVer + channel filter +
//! official GitHub URL allowlist + mandatory SHA-256 verification + atomic EXE swap).
//! Stays strictly offline in test/isolated runs.
use crate::{config::UpdateChannel, i18n::Locale};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPOSITORY_URL: &str = "https://github.com/shiranzby/ShyDisplay";
pub const RELEASES_API_HOST: &str = "api.github.com";
pub const RELEASES_API_PATH: &str = "/repos/shiranzby/ShyDisplay/releases?per_page=10";
pub const ALLOWED_RELEASE_URL_PREFIX: &str = "https://github.com/shiranzby/ShyDisplay/releases/";
pub const ALLOWED_DOWNLOAD_URL_PREFIX: &str =
    "https://github.com/shiranzby/ShyDisplay/releases/download/";
const MAX_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
const MIN_BINARY_BYTES: usize = 128 * 1024;
const MAX_BINARY_BYTES: usize = 32 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreId {
    Num(u64),
    Ident(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Num(_), Self::Ident(_)) => Ordering::Less,
            (Self::Ident(_), Self::Num(_)) => Ordering::Greater,
            (Self::Ident(a), Self::Ident(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreId>,
}

impl SemVer {
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn parse_version(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = trimmed.split_once('+').map_or(trimmed, |(left, _)| left);
    let (core, pre_str) = match without_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p)),
        Some(_) => return None,
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let mut pre = Vec::new();
    if let Some(pre_str) = pre_str {
        for segment in pre_str.split('.') {
            if segment.is_empty()
                || !segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return None;
            }
            if segment.bytes().all(|b| b.is_ascii_digit()) {
                pre.push(PreId::Num(segment.parse::<u64>().ok()?));
            } else {
                pre.push(PreId::Ident(segment.to_ascii_lowercase()));
            }
        }
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn starts_with_ignore_ascii_case(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

pub fn is_allowed_release_url(url: &str) -> bool {
    starts_with_ignore_ascii_case(url, ALLOWED_RELEASE_URL_PREFIX)
        && url.len() > ALLOWED_RELEASE_URL_PREFIX.len()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub fn is_allowed_download_url(url: &str) -> bool {
    starts_with_ignore_ascii_case(url, ALLOWED_DOWNLOAD_URL_PREFIX)
        && url.len() > ALLOWED_DOWNLOAD_URL_PREFIX.len()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub fn is_allowed_download_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "github.com"
            | "api.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

pub fn parse_https_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    if rest.is_empty() || rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return None;
    }
    Some((host.to_string(), path.to_string()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub name: String,
    pub html_url: String,
    pub draft: bool,
    pub prerelease: bool,
    pub published_at: String,
    pub body: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UpdateCheckOutcome {
    UpToDate {
        current: String,
        latest: Option<String>,
        channel: UpdateChannel,
    },
    UpdateAvailable {
        current: String,
        latest: String,
        release_name: String,
        url: String,
        prerelease: bool,
        published_at: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        asset_name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        asset_url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        checksum_url: Option<String>,
    },
    SkippedOffline {
        current: String,
        channel: UpdateChannel,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub staged_path: PathBuf,
    pub expected_sha256: String,
}

impl UpdateCheckOutcome {
    pub fn format_status(&self, locale: Locale) -> String {
        match self {
            Self::UpToDate {
                current,
                latest,
                channel,
            } => {
                let channel_label = match (locale, channel) {
                    (Locale::Zh, UpdateChannel::Stable) => "正式版通道",
                    (Locale::Zh, UpdateChannel::Preview) => "预览版通道",
                    (Locale::En, UpdateChannel::Stable) => "Stable channel",
                    (Locale::En, UpdateChannel::Preview) => "Preview channel",
                };
                match (locale, latest) {
                    (Locale::Zh, Some(latest)) => {
                        format!("已是最新（当前 v{current}，{channel_label}最新 {latest}）")
                    }
                    (Locale::Zh, None) => {
                        format!("已是最新（当前 v{current}，{channel_label}暂无更新）")
                    }
                    (Locale::En, Some(latest)) => {
                        format!("Up to date (v{current}; latest on {channel_label}: {latest})")
                    }
                    (Locale::En, None) => {
                        format!("Up to date (v{current}; no releases on {channel_label})")
                    }
                }
            }
            Self::UpdateAvailable {
                current,
                latest,
                prerelease,
                ..
            } => match locale {
                Locale::Zh => format!(
                    "发现新版本 {latest}{}（当前 v{current}）",
                    if *prerelease { "（预览版）" } else { "" }
                ),
                Locale::En => format!(
                    "Update available: {latest}{} (current v{current})",
                    if *prerelease { " (preview)" } else { "" }
                ),
            },
            Self::SkippedOffline { reason, .. } => reason.clone(),
        }
    }
}

fn select_release_assets(
    assets: &[ReleaseAsset],
) -> (Option<String>, Option<String>, Option<String>) {
    let exe_asset = assets
        .iter()
        .find(|asset| {
            let lower = asset.name.to_ascii_lowercase();
            lower.starts_with("shydisplay-")
                && lower.ends_with("-windows-x64.exe")
                && is_allowed_download_url(&asset.browser_download_url)
        })
        .or_else(|| {
            assets.iter().find(|asset| {
                let lower = asset.name.to_ascii_lowercase();
                lower.ends_with(".exe") && is_allowed_download_url(&asset.browser_download_url)
            })
        });

    let Some(exe) = exe_asset else {
        return (None, None, None);
    };

    let exact_sha_name = format!("{}.sha256", exe.name).to_ascii_lowercase();
    let checksum_asset = assets
        .iter()
        .find(|asset| {
            asset.name.to_ascii_lowercase() == exact_sha_name
                && is_allowed_download_url(&asset.browser_download_url)
        })
        .or_else(|| {
            assets.iter().find(|asset| {
                let lower = asset.name.to_ascii_lowercase();
                (lower == "sha256sums.txt" || lower == "sha256sums")
                    && is_allowed_download_url(&asset.browser_download_url)
            })
        });

    (
        Some(exe.name.clone()),
        Some(exe.browser_download_url.clone()),
        checksum_asset.map(|a| a.browser_download_url.clone()),
    )
}

pub fn select_update(
    current_version: &str,
    channel: UpdateChannel,
    releases_json: &str,
) -> Result<UpdateCheckOutcome, String> {
    let current = parse_version(current_version)
        .ok_or_else(|| format!("无法解析当前版本号：{current_version}"))?;
    let releases: Vec<ReleaseInfo> = serde_json::from_str(releases_json)
        .map_err(|error| format!("无法解析版本列表：{error}"))?;
    let mut best: Option<(SemVer, ReleaseInfo)> = None;
    for release in releases {
        if release.draft || !is_allowed_release_url(&release.html_url) {
            continue;
        }
        let Some(version) = parse_version(&release.tag_name) else {
            continue;
        };
        let is_pre = release.prerelease || version.is_prerelease();
        if channel == UpdateChannel::Stable && is_pre {
            continue;
        }
        if best.as_ref().is_none_or(|(best_v, _)| version > *best_v) {
            best = Some((version, release));
        }
    }
    match best {
        Some((version, release)) if version > current => {
            let (asset_name, asset_url, checksum_url) = select_release_assets(&release.assets);
            Ok(UpdateCheckOutcome::UpdateAvailable {
                current: current_version.to_string(),
                latest: release.tag_name.clone(),
                release_name: if release.name.trim().is_empty() {
                    release.tag_name
                } else {
                    release.name
                },
                url: release.html_url,
                prerelease: release.prerelease || version.is_prerelease(),
                published_at: release.published_at,
                asset_name,
                asset_url,
                checksum_url,
            })
        }
        Some((_, release)) => Ok(UpdateCheckOutcome::UpToDate {
            current: current_version.to_string(),
            latest: Some(release.tag_name),
            channel,
        }),
        None => Ok(UpdateCheckOutcome::UpToDate {
            current: current_version.to_string(),
            latest: None,
            channel,
        }),
    }
}

/// Pure-Rust RFC 6234 SHA-256 returning lowercase 64-character hex digest.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(out, "{word:08x}");
    }
    out
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("读取校验文件失败：{e}"))?;
    Ok(sha256_hex(&bytes))
}

pub fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x.to_ascii_lowercase() ^ y.to_ascii_lowercase();
    }
    diff == 0
}

fn is_valid_sha256_hex(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses either a single-asset `.sha256` file or a multi-entry `SHA256SUMS.txt`.
pub fn parse_sha256_for_asset(content: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim().to_ascii_lowercase();
    let lines: Vec<&str> = content
        .lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}'))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if lines.is_empty() {
        return None;
    }
    for line in &lines {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        if !is_valid_sha256_hex(hash) {
            continue;
        }
        if let Some(file_part) = parts.next() {
            let clean = file_part
                .trim_start_matches('*')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(file_part)
                .to_ascii_lowercase();
            if clean == target {
                return Some(hash.to_ascii_lowercase());
            }
        } else if lines.len() == 1 {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn check_for_updates(
    channel: UpdateChannel,
    offline: bool,
    locale: Locale,
) -> Result<UpdateCheckOutcome, String> {
    if offline {
        let reason = match locale {
            Locale::Zh => "测试或隔离模式下已禁用联网检查更新。".into(),
            Locale::En => "Update check is disabled in isolated/test mode.".into(),
        };
        return Ok(UpdateCheckOutcome::SkippedOffline {
            current: CURRENT_VERSION.into(),
            channel,
            reason,
        });
    }
    #[cfg(windows)]
    {
        let body = fetch_releases_json_winhttp()?;
        select_update(CURRENT_VERSION, channel, &body)
    }
    #[cfg(not(windows))]
    {
        Err("当前平台不支持 WinHTTP 更新检查".into())
    }
}

pub fn stage_verified_bytes(
    version: &str,
    bytes: &[u8],
    expected_sha256: &str,
    target_exe: &Path,
) -> Result<StagedUpdate, String> {
    if !is_valid_sha256_hex(expected_sha256) {
        return Err("无效的 SHA-256 校验值".into());
    }
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return Err("下载文件不是有效的 Windows 可执行文件".into());
    }
    let actual = sha256_hex(bytes);
    if !constant_time_eq_hex(&actual, expected_sha256) {
        return Err(format!(
            "SHA-256 校验失败（期望 {expected_sha256}，实际 {actual}）"
        ));
    }
    let staged_path = PathBuf::from(format!("{}.update.tmp", target_exe.display()));
    let mut file = fs::File::create(&staged_path)
        .map_err(|e| format!("目标目录不可写，无法暂存静默更新：{e}"))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| {
            let _ = fs::remove_file(&staged_path);
            format!("写入更新暂存文件失败：{e}")
        })?;
    drop(file);
    let disk_hash = sha256_file(&staged_path)?;
    if !constant_time_eq_hex(&disk_hash, expected_sha256) {
        let _ = fs::remove_file(&staged_path);
        return Err("暂存文件落盘复检 SHA-256 不一致".into());
    }
    Ok(StagedUpdate {
        version: version.to_string(),
        staged_path,
        expected_sha256: expected_sha256.to_ascii_lowercase(),
    })
}

/// Downloads the official release binary + checksum over HTTPS, verifies SHA-256,
/// and stages it next to `target_exe` as `<exe>.update.tmp`.
pub fn download_and_stage_update(
    version: &str,
    asset_name: &str,
    asset_url: &str,
    checksum_url: &str,
    target_exe: &Path,
    offline: bool,
) -> Result<StagedUpdate, String> {
    if offline {
        return Err("测试或隔离模式下禁止下载自动更新".into());
    }
    if !is_allowed_download_url(asset_url) || !is_allowed_download_url(checksum_url) {
        return Err("拒绝从非官方发布地址下载更新".into());
    }
    #[cfg(windows)]
    {
        let checksum_bytes = download_https_bytes(checksum_url, MAX_CHECKSUM_BYTES, false)?;
        let checksum_text =
            String::from_utf8(checksum_bytes).map_err(|_| "校验文件不是有效的 UTF-8 文本")?;
        let expected = parse_sha256_for_asset(&checksum_text, asset_name)
            .ok_or_else(|| format!("校验文件中未找到 {asset_name} 对应的 SHA-256"))?;
        let bin = download_https_bytes(asset_url, MAX_BINARY_BYTES, false)?;
        if bin.len() < MIN_BINARY_BYTES {
            return Err("下载的更新包过小，已中止替换".into());
        }
        stage_verified_bytes(version, &bin, &expected, target_exe)
    }
    #[cfg(not(windows))]
    {
        let _ = (version, asset_name, target_exe);
        Err("当前平台不支持自动更新下载".into())
    }
}

/// Atomically replaces `current_exe` with the verified staged file, returning the
/// backup `.old` path so the newly spawned instance can clean it up on startup.
pub fn apply_staged_update(staged: &StagedUpdate, current_exe: &Path) -> Result<PathBuf, String> {
    let actual = sha256_file(&staged.staged_path)?;
    if !constant_time_eq_hex(&actual, &staged.expected_sha256) {
        let _ = fs::remove_file(&staged.staged_path);
        return Err("应用前复检 SHA-256 失败，已取消替换".into());
    }
    let backup = PathBuf::from(format!("{}.old", current_exe.display()));
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    fs::rename(current_exe, &backup).map_err(|e| format!("无法备份当前程序文件：{e}"))?;
    if let Err(error) = fs::rename(&staged.staged_path, current_exe) {
        let _ = fs::rename(&backup, current_exe);
        return Err(format!("替换新版本失败，已回滚原程序：{error}"));
    }
    Ok(backup)
}

/// Deletes a previous `.old` executable left over from a silent update.
/// Refuses any path that does not end with `.old`.
pub fn cleanup_old_exe(path: &Path) {
    let is_old = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("old"));
    if !is_old || !path.exists() {
        return;
    }
    for _ in 0..10 {
        if fs::remove_file(path).is_ok() || !path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

/// Offline end-to-end simulation verifying checksum rejection, staging, atomic swap,
/// and `.old` cleanup strictly inside `dir`.
pub fn simulate_updater_cycle(dir: &Path) -> Result<serde_json::Value, String> {
    let sim = dir.join("updater-sim");
    let _ = fs::remove_dir_all(&sim);
    fs::create_dir_all(&sim).map_err(|e| format!("创建模拟目录失败：{e}"))?;

    let current_exe = sim.join("ShyDisplay.exe");
    let old_payload = b"MZ_OLD_VERSION_1_0_0_PAYLOAD".to_vec();
    let new_payload = b"MZ_NEW_VERSION_1_1_0_PAYLOAD_VERIFIED".to_vec();
    fs::write(&current_exe, &old_payload).map_err(|e| e.to_string())?;

    let new_hash = sha256_hex(&new_payload);
    let bad_hash = "0".repeat(64);
    let rejected_bad_hash =
        stage_verified_bytes("v1.1.0", &new_payload, &bad_hash, &current_exe).is_err();

    let sums = format!("{new_hash}  ShyDisplay-v1.1.0-windows-x64.exe\n");
    let parsed_hash = parse_sha256_for_asset(&sums, "ShyDisplay-v1.1.0-windows-x64.exe")
        .ok_or("校验和解析失败")?;
    let staged = stage_verified_bytes("v1.1.0", &new_payload, &parsed_hash, &current_exe)?;
    let backup = apply_staged_update(&staged, &current_exe)?;
    let replaced_ok = fs::read(&current_exe).map_err(|e| e.to_string())? == new_payload;
    let backup_ok = fs::read(&backup).map_err(|e| e.to_string())? == old_payload;
    cleanup_old_exe(&backup);
    let cleanup_ok = !backup.exists();
    let _ = fs::remove_dir_all(&sim);

    if !(rejected_bad_hash && replaced_ok && backup_ok && cleanup_ok) {
        return Err("静默更新离线模拟未通过".into());
    }
    Ok(serde_json::json!({
        "passed": true,
        "rejected_bad_hash": rejected_bad_hash,
        "replaced_ok": replaced_ok,
        "backup_ok": backup_ok,
        "cleanup_ok": cleanup_ok,
        "verified_sha256": new_hash,
    }))
}

#[cfg(windows)]
fn fetch_releases_json_winhttp() -> Result<String, String> {
    let url = format!("https://{RELEASES_API_HOST}{RELEASES_API_PATH}");
    let bytes = download_https_bytes(&url, MAX_RESPONSE_BYTES, true)?;
    String::from_utf8(bytes).map_err(|_| "更新服务返回了非 UTF-8 数据".into())
}

#[cfg(windows)]
fn download_https_bytes(url: &str, max_bytes: usize, github_api: bool) -> Result<Vec<u8>, String> {
    use std::ffi::c_void;

    type HInternet = *mut c_void;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_LOCATION: u32 = 33;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
    const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access_type: u32,
            proxy: *const u16,
            proxy_bypass: *const u16,
            flags: u32,
        ) -> HInternet;
        fn WinHttpSetTimeouts(
            internet: HInternet,
            resolve_timeout: i32,
            connect_timeout: i32,
            send_timeout: i32,
            receive_timeout: i32,
        ) -> i32;
        fn WinHttpSetOption(
            internet: HInternet,
            option: u32,
            buffer: *const c_void,
            buffer_len: u32,
        ) -> i32;
        fn WinHttpConnect(
            session: HInternet,
            server_name: *const u16,
            server_port: u16,
            reserved: u32,
        ) -> HInternet;
        fn WinHttpOpenRequest(
            connect: HInternet,
            verb: *const u16,
            object_name: *const u16,
            version: *const u16,
            referrer: *const u16,
            accept_types: *const *const u16,
            flags: u32,
        ) -> HInternet;
        fn WinHttpSendRequest(
            request: HInternet,
            headers: *const u16,
            headers_len: u32,
            optional: *const c_void,
            optional_len: u32,
            total_len: u32,
            context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(request: HInternet, reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            request: HInternet,
            info_level: u32,
            name: *const u16,
            buffer: *mut c_void,
            buffer_len: *mut u32,
            index: *mut u32,
        ) -> i32;
        fn WinHttpQueryDataAvailable(request: HInternet, available: *mut u32) -> i32;
        fn WinHttpReadData(
            request: HInternet,
            buffer: *mut c_void,
            to_read: u32,
            read: *mut u32,
        ) -> i32;
        fn WinHttpCloseHandle(handle: HInternet) -> i32;
    }

    struct Handle(HInternet);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    let agent = wide(&format!("ShyDisplay/{CURRENT_VERSION}"));
    let verb = wide("GET");
    let api_headers =
        wide("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");

    let mut current_url = url.to_string();
    unsafe {
        let session = Handle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(format!(
                "无法初始化 WinHTTP：{}",
                windows::core::Error::from_win32()
            ));
        }
        let recv_timeout = if github_api { 10_000 } else { 30_000 };
        let _ = WinHttpSetTimeouts(session.0, 6_000, 8_000, 8_000, recv_timeout);

        for _ in 0..=MAX_REDIRECTS {
            let (host_str, path_str) =
                parse_https_url(&current_url).ok_or("拒绝非 HTTPS 或格式异常的更新地址")?;
            if !is_allowed_download_host(&host_str) {
                return Err(format!("拒绝连接非官方更新域名：{host_str}"));
            }
            let host = wide(&host_str);
            let path = wide(&path_str);
            let connect = Handle(WinHttpConnect(
                session.0,
                host.as_ptr(),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ));
            if connect.0.is_null() {
                return Err(format!(
                    "无法连接更新服务：{}",
                    windows::core::Error::from_win32()
                ));
            }
            let request = Handle(WinHttpOpenRequest(
                connect.0,
                verb.as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ));
            if request.0.is_null() {
                return Err(format!(
                    "无法创建更新请求：{}",
                    windows::core::Error::from_win32()
                ));
            }
            let no_redirect = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            let _ = WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&no_redirect as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let hdr_ptr = if github_api {
                api_headers.as_ptr()
            } else {
                std::ptr::null()
            };
            let hdr_len = if github_api { u32::MAX } else { 0 };
            if WinHttpSendRequest(request.0, hdr_ptr, hdr_len, std::ptr::null(), 0, 0, 0) == 0 {
                return Err(format!(
                    "发送更新请求失败：{}",
                    windows::core::Error::from_win32()
                ));
            }
            if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0 {
                return Err(format!(
                    "接收更新响应失败：{}",
                    windows::core::Error::from_win32()
                ));
            }
            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            if WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                (&mut status_code as *mut u32).cast(),
                &mut status_len,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err("无法读取更新服务状态码".into());
            }
            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                let mut loc_len: u32 = 0;
                let _ = WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_LOCATION,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut loc_len,
                    std::ptr::null_mut(),
                );
                if loc_len == 0 || loc_len > 8192 {
                    return Err("更新重定向缺少有效 Location".into());
                }
                let mut buf = vec![0u16; (loc_len as usize / 2) + 1];
                if WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_LOCATION,
                    std::ptr::null(),
                    buf.as_mut_ptr().cast(),
                    &mut loc_len,
                    std::ptr::null_mut(),
                ) == 0
                {
                    return Err("无法读取更新重定向地址".into());
                }
                let chars = (loc_len as usize / 2).min(buf.len());
                current_url = String::from_utf16_lossy(&buf[..chars])
                    .trim_end_matches('\0')
                    .to_string();
                continue;
            }
            if status_code != 200 {
                return Err(format!("更新服务返回 HTTP {status_code}"));
            }
            let mut body = Vec::new();
            loop {
                let mut available: u32 = 0;
                if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                    return Err(format!(
                        "读取更新响应失败：{}",
                        windows::core::Error::from_win32()
                    ));
                }
                if available == 0 {
                    break;
                }
                let remaining = max_bytes.saturating_sub(body.len());
                if remaining == 0 {
                    return Err("更新响应超出大小限制".into());
                }
                let chunk_len = (available as usize).min(remaining).min(64 * 1024);
                let mut chunk = vec![0u8; chunk_len];
                let mut read: u32 = 0;
                if WinHttpReadData(
                    request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk_len as u32,
                    &mut read,
                ) == 0
                {
                    return Err(format!(
                        "下载更新数据失败：{}",
                        windows::core::Error::from_win32()
                    ));
                }
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
            }
            return Ok(body);
        }
        Err("更新重定向次数过多".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn semver_orders_prereleases_numerically_and_below_stable() {
        let v040 = parse_version("v0.4.0").unwrap();
        let v050_p9 = parse_version("v0.5.0-preview.9").unwrap();
        let v050_p10 = parse_version("0.5.0-preview.10").unwrap();
        let v100 = parse_version("v1.0.0").unwrap();
        assert!(v040 < v050_p9);
        assert!(v050_p9 < v050_p10);
        assert!(v050_p10 < v100);
        assert!(parse_version("invalid").is_none());
        assert!(parse_version("1.2").is_none());
        assert!(parse_version("1.2.3-").is_none());
    }

    #[test]
    fn select_update_respects_channel_drafts_and_extracts_verified_assets() {
        let json = r#"[
            {
                "tag_name": "v2.0.0",
                "name": "Draft Release",
                "html_url": "https://github.com/shiranzby/ShyDisplay/releases/tag/v2.0.0",
                "draft": true,
                "prerelease": false,
                "published_at": "2026-12-05T00:00:00Z"
            },
            {
                "tag_name": "v9.9.9",
                "name": "Evil URL",
                "html_url": "https://evil.example/releases/tag/v9.9.9",
                "draft": false,
                "prerelease": false,
                "published_at": "2026-12-05T00:00:00Z"
            },
            {
                "tag_name": "v1.1.0-preview.1",
                "name": "Preview 1",
                "html_url": "https://github.com/shiranzby/ShyDisplay/releases/tag/v1.1.0-preview.1",
                "draft": false,
                "prerelease": true,
                "published_at": "2026-12-05T12:00:00Z",
                "assets": [
                    {
                        "name": "ShyDisplay-v1.1.0-preview.1-windows-x64.exe",
                        "browser_download_url": "https://github.com/shiranzby/ShyDisplay/releases/download/v1.1.0-preview.1/ShyDisplay-v1.1.0-preview.1-windows-x64.exe",
                        "size": 2400000
                    },
                    {
                        "name": "SHA256SUMS.txt",
                        "browser_download_url": "https://github.com/shiranzby/ShyDisplay/releases/download/v1.1.0-preview.1/SHA256SUMS.txt",
                        "size": 120
                    }
                ]
            },
            {
                "tag_name": "v1.0.0",
                "name": "v1.0.0",
                "html_url": "https://github.com/shiranzby/ShyDisplay/releases/tag/v1.0.0",
                "draft": false,
                "prerelease": false,
                "published_at": "2026-12-05T04:00:00Z"
            }
        ]"#;

        let stable = select_update("1.0.0", UpdateChannel::Stable, json).unwrap();
        assert_eq!(
            stable,
            UpdateCheckOutcome::UpToDate {
                current: "1.0.0".into(),
                latest: Some("v1.0.0".into()),
                channel: UpdateChannel::Stable,
            }
        );

        let preview = select_update("1.0.0", UpdateChannel::Preview, json).unwrap();
        match preview {
            UpdateCheckOutcome::UpdateAvailable {
                latest,
                prerelease,
                asset_name,
                asset_url,
                checksum_url,
                ..
            } => {
                assert_eq!(latest, "v1.1.0-preview.1");
                assert!(prerelease);
                assert_eq!(
                    asset_name.as_deref(),
                    Some("ShyDisplay-v1.1.0-preview.1-windows-x64.exe")
                );
                assert!(asset_url.unwrap().starts_with(ALLOWED_DOWNLOAD_URL_PREFIX));
                assert!(checksum_url
                    .unwrap()
                    .ends_with("/v1.1.0-preview.1/SHA256SUMS.txt"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn checksum_parser_and_atomic_swap_work_and_reject_tampering() {
        let dir = std::env::temp_dir().join(format!("sog-updater-test-{}", std::process::id()));
        let report = simulate_updater_cycle(&dir).unwrap();
        assert_eq!(report["passed"], true);
        let _ = fs::remove_dir_all(&dir);

        let hash = "a".repeat(64);
        assert_eq!(
            parse_sha256_for_asset(&hash, "ShyDisplay-v1.0.0-windows-x64.exe").as_deref(),
            Some(hash.as_str())
        );
        let sums = format!(
            "{}  other.exe\n{}  *ShyDisplay-v1.0.0-windows-x64.exe\n",
            "b".repeat(64),
            hash
        );
        assert_eq!(
            parse_sha256_for_asset(&sums, "ShyDisplay-v1.0.0-windows-x64.exe").as_deref(),
            Some(hash.as_str())
        );
        assert!(parse_sha256_for_asset(&sums, "missing.exe").is_none());
        assert!(is_allowed_download_host("objects.githubusercontent.com"));
        assert!(!is_allowed_download_host("evil.example.com"));
        assert!(parse_https_url("http://github.com/a").is_none());
    }

    #[test]
    fn offline_update_check_never_touches_network() {
        let outcome = check_for_updates(UpdateChannel::Stable, true, Locale::En).unwrap();
        assert!(matches!(outcome, UpdateCheckOutcome::SkippedOffline { .. }));
    }
}
