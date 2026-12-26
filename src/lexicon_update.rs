//! 可独立升级的词库包：本地存放、清单与运行时加载。
//!
//! 设置程序把下载并校验过的 `flower-lexicon-<版本>.bin` 写到
//! `%LOCALAPPDATA%\Flower\lexicon\current.tsv`，旁边记录 `manifest.json`。
//! 输入法只把该文件当作个人词典之外的额外 overlay：文件缺失、损坏或
//! 解析失败时静默忽略，绝不让输入不可用，也不改动内置词库。

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 词库包体积上限。更大的文件既不下载也不参与输入。
pub const MAX_PACKAGE_BYTES: u64 = 32 * 1024 * 1024;
/// 参与 overlay 的最大行数；多出的行被忽略。
pub const MAX_PACKAGE_LINES: usize = 200_000;

const DIRECTORY: &str = "lexicon";
const CURRENT_FILE: &str = "current.tsv";
const MANIFEST_FILE: &str = "manifest.json";

/// `manifest.json` 的内容：已安装词库包的版本、哈希与安装时间。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub sha256: String,
    pub updated_at: String,
}

/// 运行时读到的词库包文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayText {
    pub text: String,
    pub truncated: bool,
}

/// 当前用户的词库包目录：`%LOCALAPPDATA%\Flower\lexicon`。
pub fn lexicon_directory() -> Result<PathBuf, String> {
    let folder = local_app_data().ok_or("无法定位当前用户的本地数据目录。")?;
    Ok(folder.join("Flower").join(DIRECTORY))
}

/// 已安装词库包在磁盘上的唯一入口，缺失时返回 `None`。
pub fn current_package_path() -> Option<PathBuf> {
    Some(lexicon_directory().ok()?.join(CURRENT_FILE))
}

/// 本机已安装词库包的版本；没有清单或清单损坏时视为未安装。
pub fn installed_version() -> Option<String> {
    installed_version_at(&lexicon_directory().ok()?)
}

fn installed_version_at(directory: &Path) -> Option<String> {
    verified_package(&directory.join(CURRENT_FILE)).map(|package| package.manifest.version)
}

fn version_parts(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next()?;
        *number = part.parse().ok()?;
        if number.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(numbers)
}

struct VerifiedPackage {
    manifest: Manifest,
    version: [u32; 3],
    bytes: Vec<u8>,
}

fn verified_package(path: &Path) -> Option<VerifiedPackage> {
    let manifest = read_manifest(path.parent()?)?;
    let version = version_parts(&manifest.version)?;
    let bytes = read_limited(path, MAX_PACKAGE_BYTES).ok()?;
    matches_sha(&bytes, &manifest.sha256).then_some(VerifiedPackage {
        manifest,
        version,
        bytes,
    })
}

fn matches_sha(bytes: &[u8], expected: &str) -> bool {
    format!("{:x}", Sha256::digest(bytes)).eq_ignore_ascii_case(expected)
}

fn read_limited(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !(1..=limit).contains(&meta.len()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn read_manifest(directory: &Path) -> Option<Manifest> {
    let json = read_limited(&directory.join(MANIFEST_FILE), 4096).ok()?;
    serde_json::from_slice(&json).ok()
}

/// 把调用方已校验过的词库包写入当前用户目录并更新清单。
///
/// 先完整解析一次包内文本，坏包不会覆盖已经装好的词库；写入经同目录临时
/// 文件原子替换，失败时原 `current.tsv` 与清单保持原样。
pub fn install_package(source: &Path, version: &str, sha256: &str) -> Result<(), String> {
    let directory = lexicon_directory()?;
    install_package_at(&directory, source, version, sha256)
}

/// Same as [`install_package`] for an explicit directory, so the fallback
/// behaviour can be tested without touching a real user profile.
fn install_package_at(
    directory: &Path,
    source: &Path,
    version: &str,
    sha256: &str,
) -> Result<(), String> {
    let requested = version_parts(version).ok_or("词库版本无效，已保留原词库。")?;
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("词库版本或哈希无效，已保留原词库。".into());
    }
    fs::create_dir_all(directory).map_err(|_| "无法创建词库目录。".to_string())?;
    let bytes = read_limited(source, MAX_PACKAGE_BYTES)
        .map_err(|_| "无法读取下载的词库包或大小超限，已保留原词库。".to_string())?;
    if !matches_sha(&bytes, sha256) {
        return Err("词库包内容与校验值不符，已保留原词库。".into());
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "词库包不是有效的 UTF-8 文本，已保留原词库。".to_string())?;
    if text.lines().nth(MAX_PACKAGE_LINES).is_some() || crate::Lexicon::from_tsv(text).is_err() {
        return Err("词库包格式无效，已保留原词库。".to_string());
    }
    let manifest = Manifest {
        version: version.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
        updated_at: timestamp(),
    };
    let json = serde_json::to_vec_pretty(&manifest)
        .map_err(|_| "无法生成词库清单，已保留原词库。".to_string())?;
    // Publish the small manifest first. current.tsv is the runtime commit point.
    // Readers checking the version reject a temporarily mismatched checksum.
    let current = directory.join(CURRENT_FILE);
    let target = directory.join(MANIFEST_FILE);
    let _lock = crate::user_dictionary::StoreLock::acquire(&current)
        .map_err(|_| "无法锁定词库目录，已保留原词库。")?;
    // Selection and download happen before acquiring the writer lock. Another
    // updater may have finished in the meantime. Only a matching pair counts
    // as installed: an interrupted update must remain repairable.
    if let Some(installed) = verified_package(&current) {
        if installed.version > requested {
            return Err("已安装更高版本的词库，已取消本次更新。".into());
        }
        if installed.version == requested {
            return if installed.manifest.sha256.eq_ignore_ascii_case(sha256) {
                Ok(())
            } else {
                Err("同版本词库的校验值不一致，已保留原词库。".into())
            };
        }
    }
    let package = stage_file(directory, CURRENT_FILE, &bytes)?;
    let metadata = stage_file(directory, MANIFEST_FILE, &json)?;
    let backup = match fs::symlink_metadata(&target) {
        Ok(meta) if meta.is_file() => {
            let old = if meta.len() == 0 {
                Vec::new()
            } else {
                read_limited(&target, MAX_PACKAGE_BYTES).map_err(|_| "无法备份原词库清单。")?
            };
            Some(stage_file(directory, "previous", &old)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        _ => return Err("无法更新词库清单，已保留原词库。".into()),
    };
    replace_file(&metadata.0, &target).map_err(|_| "无法写入词库清单，已保留原词库。")?;
    if replace_file(&package.0, &current).is_err() {
        let rollback = match &backup {
            Some(previous) => replace_file(&previous.0, &target),
            None => fs::remove_file(&target),
        };
        return Err(if rollback.is_err() {
            "原词库未变，但清单恢复失败，请重试词库更新。"
        } else {
            "无法替换词库，已保留原词库和清单。"
        }
        .into());
    }
    if let Ok(mut cached) = cache().lock() {
        *cached = None;
    }
    Ok(())
}

/// 读取已安装的词库包文本；任何异常都返回 `None`，调用方据此忽略该词库。
///
/// 重新激活时核对清单和当前文件的实际内容。只复用成功解析过的相同内容，
/// 读取失败或更新中途的清单不匹配不会阻止下一次重试。
pub fn external_overlay() -> Option<OverlayText> {
    external_overlay_at(&current_package_path()?)
}

struct Cached {
    path: PathBuf,
    sha256: String,
    overlay: OverlayText,
}

fn cache() -> &'static Mutex<Option<Cached>> {
    static CACHE: OnceLock<Mutex<Option<Cached>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn external_overlay_at(path: &Path) -> Option<OverlayText> {
    let VerifiedPackage {
        manifest, bytes, ..
    } = verified_package(path)?;
    if let Ok(guard) = cache().lock() {
        if let Some(cached) = guard.as_ref() {
            if cached.path == path && cached.sha256 == manifest.sha256 {
                return Some(cached.overlay.clone());
            }
        }
    }
    let overlay = parse_overlay(bytes)?;
    if let Ok(mut guard) = cache().lock() {
        *guard = Some(Cached {
            path: path.to_owned(),
            sha256: manifest.sha256,
            overlay: overlay.clone(),
        });
    }
    Some(overlay)
}

fn parse_overlay(bytes: Vec<u8>) -> Option<OverlayText> {
    let text = String::from_utf8(bytes).ok()?;
    let (text, truncated) = limit_lines(text);
    // 引擎将要解析同一份文本；解析失败时整份忽略，避免输入法被坏包拖垮。
    crate::Lexicon::from_tsv(&text).ok()?;
    Some(OverlayText { text, truncated })
}

/// 截断到 [`MAX_PACKAGE_LINES`] 行，只在整行边界切分。
fn limit_lines(text: String) -> (String, bool) {
    limit_lines_to(text, MAX_PACKAGE_LINES)
}

fn limit_lines_to(text: String, limit: usize) -> (String, bool) {
    let mut lines = 0;
    for (index, byte) in text.bytes().enumerate() {
        if byte != b'\n' {
            continue;
        }
        lines += 1;
        if lines == limit {
            if index + 1 < text.len() {
                let mut text = text;
                text.truncate(index + 1);
                return (text, true);
            }
            return (text, false);
        }
    }
    (text, false)
}

struct StagedFile(PathBuf);

impl Drop for StagedFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stage_file(directory: &Path, name: &str, bytes: &[u8]) -> Result<StagedFile, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let temporary = directory.join(format!(".{name}.{}.{id}.tmp", std::process::id()));
    let error = || format!("无法写入 {name}，已保留原词库。");
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)
        .map_err(|_| error())?;
    let staged = StagedFile(temporary);
    // Drop the open handle before the cleanup guard on every error path.
    let mut file = file;
    file.write_all(bytes).map_err(|_| error())?;
    file.sync_all().map_err(|_| error())?;
    Ok(staged)
}

/// 清单里的 `updated_at`：UTC 时间，例如 `2026-12-19T08:30:00Z`。
fn timestamp() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    format_utc(seconds)
}

fn format_utc(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest / 60) % 60,
        rest % 60
    )
}

/// 从 1970-01-01 起的天数换算公历日期（Howard Hinnant 的 civil_from_days）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

#[cfg(target_os = "windows")]
fn local_app_data() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    // SAFETY: valid static folder ID and the current user's token; the shell
    // allocation returned below is released exactly once.
    let pointer =
        unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, HANDLE::default()) }
            .ok()?;
    // SAFETY: the shell returned a valid, null-terminated UTF-16 allocation.
    let folder = std::ffi::OsString::from_wide(unsafe { pointer.as_wide() });
    unsafe {
        windows::Win32::System::Com::CoTaskMemFree(Some(pointer.0.cast()));
    }
    Some(PathBuf::from(folder))
}

#[cfg(not(target_os = "windows"))]
fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

#[cfg(target_os = "windows")]
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both buffers are live, null-terminated UTF-16 paths, and the
    // temporary file lives in the destination directory (same volume).
    unsafe {
        MoveFileExW(
            PCWSTR::from_raw(from.as_ptr()),
            PCWSTR::from_raw(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(not(target_os = "windows"))]
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "flower-lexicon-{}-{name}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn utc_timestamps_are_formatted_without_external_crates() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc(1_777_000_000), "2026-04-24T03:06:40Z");
        assert!(timestamp().ends_with('Z'));
    }

    #[test]
    fn overlay_reads_only_valid_packages_inside_the_limits() {
        let parse_file = |path: &Path| parse_overlay(read_limited(path, MAX_PACKAGE_BYTES).ok()?);
        let directory = scratch("overlay");
        let valid = directory.join("current.tsv");
        fs::write(&valid, "emojis\t😀\t1024\nhello\t你好\t2048\n").unwrap();
        let overlay = parse_file(&valid).unwrap();
        assert_eq!(overlay.text, "emojis\t😀\t1024\nhello\t你好\t2048\n");
        assert!(!overlay.truncated);

        // 缺失、空文件、损坏的 UTF-8 与坏行都被静默忽略。
        assert!(parse_file(&directory.join("missing.tsv")).is_none());
        let empty = directory.join("empty.tsv");
        fs::write(&empty, "").unwrap();
        assert!(parse_file(&empty).is_none());
        let broken = directory.join("broken.tsv");
        fs::write(&broken, [0xff, 0xfe, 0x00, 0x01]).unwrap();
        assert!(parse_file(&broken).is_none());
        let malformed = directory.join("malformed.tsv");
        fs::write(&malformed, "pinyin\ttext\tnot-a-weight\n").unwrap();
        assert!(parse_file(&malformed).is_none());
        // 目录本身不是词库文件。
        assert!(parse_file(&directory).is_none());

        // 只保留注释和空行的包同样被视为空包而忽略。
        let comments = directory.join("comments.tsv");
        fs::write(&comments, "# 仅注释\n\n").unwrap();
        assert!(parse_file(&comments).is_none());
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn line_limit_truncates_whole_lines_only() {
        let text = "a\t甲\t1\nb\t乙\t1\nc\t丙\t1\n".to_string();
        assert_eq!(limit_lines(text.clone()), (text.clone(), false));
        // 达到上限时只保留完整行，不切半个词条。
        let (limited, truncated) = limit_lines_to(text.clone(), 2);
        assert!(truncated);
        assert_eq!(limited, "a\t甲\t1\nb\t乙\t1\n");
        let (limited, truncated) = limit_lines_to(text, 3);
        assert!(!truncated);
        assert_eq!(limited, "a\t甲\t1\nb\t乙\t1\nc\t丙\t1\n");
    }

    #[test]
    fn failed_publication_preserves_both_targets_and_removes_staging_files() {
        for blocked in [MANIFEST_FILE, CURRENT_FILE] {
            let dir = scratch("publish");
            let source = dir.join("download");
            let bytes = b"new\tNew\t100\n";
            fs::write(&source, bytes).unwrap();
            let sha = format!("{:x}", Sha256::digest(bytes));
            let other = if blocked == MANIFEST_FILE {
                CURRENT_FILE
            } else {
                MANIFEST_FILE
            };
            fs::write(dir.join(other), b"previous").unwrap();
            fs::create_dir(dir.join(blocked)).unwrap();
            assert!(install_package_at(&dir, &source, "1.2.3", &sha).is_err());
            assert_eq!(fs::read(dir.join(other)).unwrap(), b"previous");
            assert!(dir.join(blocked).is_dir());
            fs::remove_dir(dir.join(blocked)).unwrap();
            install_package_at(&dir, &source, "1.2.3", &sha).unwrap();
            assert_eq!(installed_version_at(&dir).as_deref(), Some("1.2.3"));
            assert!(fs::read_dir(&dir).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    #[cfg(windows)]
    fn locked_runtime_table_rolls_back_the_published_manifest() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch("locked");
        let source = dir.join("download");
        let install = |version: &str, text: &str| {
            fs::write(&source, text).unwrap();
            install_package_at(
                &dir,
                &source,
                version,
                &format!("{:x}", Sha256::digest(text)),
            )
        };
        install("1.0.0", "ni\t你\t100").unwrap();
        let manifest = fs::read(dir.join(MANIFEST_FILE)).unwrap();
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.join(CURRENT_FILE))
            .unwrap();
        assert!(install("1.0.1", "hao\t好\t200").is_err());
        assert_eq!(fs::read(dir.join(MANIFEST_FILE)).unwrap(), manifest);
        assert_eq!(installed_version_at(&dir).as_deref(), Some("1.0.0"));
        drop(locked);
        install("1.0.1", "hao\t好\t200").unwrap();
        assert_eq!(installed_version_at(&dir).as_deref(), Some("1.0.1"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn delayed_downloads_cannot_overwrite_an_installed_update() {
        let dir = scratch("delayed");
        let source = dir.join("download");
        let install = |version: &str, text: &str| {
            fs::write(&source, text).unwrap();
            install_package_at(
                &dir,
                &source,
                version,
                &format!("{:x}", Sha256::digest(text)),
            )
        };
        let current = "ni\t你\t100\n";
        let stale = "ni\t泥\t100\n";
        install("0.7.9", stale).unwrap();
        install("0.7.10", current).unwrap();
        let receipt = fs::read(dir.join(MANIFEST_FILE)).unwrap();
        assert!(install("0.7.9", stale).is_err());
        assert!(install("0.7.10", stale).is_err());
        install("0.7.10", current).unwrap();
        assert_eq!(fs::read(dir.join(MANIFEST_FILE)).unwrap(), receipt);
        assert_eq!(fs::read_to_string(dir.join(CURRENT_FILE)).unwrap(), current);
        assert_eq!(installed_version_at(&dir).as_deref(), Some("0.7.10"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn overlay_rejects_mismatched_receipts_and_retries_after_repair() {
        let dir = scratch("repair");
        let source = dir.join("download");
        let current = dir.join(CURRENT_FILE);
        let manifest = dir.join(MANIFEST_FILE);
        let text = "ni\t你\t100\n";
        let sha = format!("{:x}", Sha256::digest(text));
        fs::write(&source, text).unwrap();
        let install = || install_package_at(&dir, &source, "0.7.10", &sha).unwrap();
        install();
        assert_eq!(external_overlay_at(&current).unwrap().text, text);
        // Still a well-formed table, even the byte count is identical.
        fs::write(&current, "ni\t泥\t100\n").unwrap();
        assert!(external_overlay_at(&current).is_none());
        assert!(installed_version_at(&dir).is_none());
        install();
        assert_eq!(external_overlay_at(&current).unwrap().text, text);
        fs::write(&manifest, b"partial").unwrap();
        assert!(external_overlay_at(&current).is_none());
        fs::remove_file(&manifest).unwrap();
        assert!(external_overlay_at(&current).is_none());
        install();
        assert_eq!(external_overlay_at(&current).unwrap().text, text);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_package_never_replaces_the_installed_lexicon() {
        let directory = scratch("install");
        let good = directory.join("download-good.tsv");
        let text = "emojis\t😀\t1024\nhello\t你好\t2048\n";
        fs::write(&good, text).unwrap();
        let sha = &format!("{:X}", Sha256::digest(text.as_bytes()));
        install_package_at(&directory, &good, "0.6.12", sha).unwrap();
        assert_eq!(
            fs::read_to_string(directory.join(CURRENT_FILE)).unwrap(),
            text
        );
        let manifest = read_manifest(&directory).unwrap();
        assert_eq!(manifest.version, "0.6.12");
        assert_eq!(manifest.sha256, sha.to_ascii_lowercase());
        // The stamp is the wall clock at install time; comparing it against a
        // second `timestamp()` call flakes whenever the second ticks over.
        assert!(
            manifest.updated_at.len() == 20 && manifest.updated_at.ends_with('Z'),
            "{}",
            manifest.updated_at
        );

        // 格式错误的包：拒绝安装，已装好的词库与清单原样保留。
        let broken = directory.join("download-broken.tsv");
        fs::write(&broken, "pinyin\ttext\n仅两列\n").unwrap();
        let broken_sha = format!("{:x}", Sha256::digest(fs::read(&broken).unwrap()));
        assert!(install_package_at(&directory, &broken, "0.6.13", &broken_sha).is_err());
        assert_eq!(
            fs::read_to_string(directory.join(CURRENT_FILE)).unwrap(),
            text
        );
        assert_eq!(read_manifest(&directory).unwrap().version, "0.6.12");
        // 空包、目录和无效版本/哈希同样不覆盖。
        let empty = directory.join("download-empty.tsv");
        fs::write(&empty, "").unwrap();
        assert!(install_package_at(&directory, &empty, "0.6.13", sha).is_err());
        assert!(install_package_at(&directory, &directory, "0.6.13", sha).is_err());
        assert!(install_package_at(&directory, &good, "", sha).is_err());
        assert!(install_package_at(&directory, &good, "0.6.013", sha).is_err());
        assert!(install_package_at(&directory, &good, "0.6.13", "sha256:xyz").is_err());
        assert_eq!(
            fs::read_to_string(directory.join(CURRENT_FILE)).unwrap(),
            text
        );
        // 失败时没有留下半成品临时文件。
        let leftovers: Vec<_> = fs::read_dir(&directory)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert_eq!(installed_version_at(&directory).as_deref(), Some("0.6.12"));
        fs::write(&good, "ni\t你\t123\n").unwrap();
        assert!(install_package_at(&directory, &good, "0.6.13", sha).is_err());
        let current = directory.join(CURRENT_FILE);
        assert_eq!(fs::read_to_string(&current).unwrap(), text);
        fs::write(&current, "hao\t好\t123\n").unwrap();
        assert!(installed_version_at(&directory).is_none());
        fs::remove_file(current).unwrap();
        assert!(installed_version_at(&directory).is_none());
        fs::remove_dir_all(&directory).unwrap();
    }
}
