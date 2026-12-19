//! Explicit, user-initiated maintenance. Never linked to the TSF DLL.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
};
use windows::core::{GUID, PCWSTR};
use windows::Win32::UI::WindowsAndMessaging::*;

fn system_tool(relative: &str) -> Result<Command, String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buf = [0u16; 32768];
    let size = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if size == 0 || size >= buf.len() {
        return Err("无法定位 Windows 系统目录。".into());
    }
    let dir = PathBuf::from(String::from_utf16_lossy(&buf[..size]));
    let mut cmd = Command::new(dir.join(relative));
    cmd.creation_flags(0x08000000)
        .current_dir(dir)
        .stdin(Stdio::null());
    Ok(cmd)
}

fn message(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let text: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            windows::core::w!("Flower"),
            style | MB_SETFOREGROUND,
        )
    }
}

pub fn run(default: bool) -> Result<(), String> {
    let result = super::require_non_elevated().and_then(|()| {
        if default {
            make_default()
        } else {
            check_update()
        }
    });
    if let Err(error) = &result {
        message(error, MB_OK | MB_ICONERROR);
    }
    result
}

fn make_default() -> Result<(), String> {
    flower::platform::registration::validate_current_settings_installation()?;
    flower::platform::registration::enable().map_err(|e| e.to_string())?;
    // The International cmdlet expects 0804, while InstallLayoutOrTip uses 0x0804.
    let tip = flower::registration::FLOWER_INSTALL_LAYOUT_OR_TIP_PROFILE.trim_start_matches("0x");
    let script = format!(
        r#"$ErrorActionPreference='Stop'
Import-Module "$PSHOME\Modules\International\International.psd1"
$bar=Get-WinLanguageBarOption
Set-WinDefaultInputMethodOverride -InputTip '{tip}'
if ($bar.IsLegacySwitchingMode) {{ Set-WinLanguageBarOption -UseLegacyLanguageBar:([bool]$bar.IsLegacyLanguageBar) -UseLegacySwitchMode:$false }}
if ((Get-WinLanguageBarOption).IsLegacySwitchingMode -or (Get-WinDefaultInputMethodOverride).InputMethodTip -ne '{tip}') {{exit 2}}"#
    );
    let ok = system_tool(r"WindowsPowerShell\v1.0\powershell.exe")?
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err(
            "无法确认默认输入法。请在 Windows 的“高级键盘设置”中检查默认输入法和按窗口切换选项。"
                .into(),
        );
    }
    message(
        "已设为默认输入法，应用间共用输入法。已打开的应用可能需要重新切换或注销后生效。",
        MB_OK | MB_ICONINFORMATION,
    );
    Ok(())
}

// Update source: the project's own GitCode (AtomGit) release page, read
// anonymously. Only names and URLs inside this repository are trusted; every
// download address is rebuilt locally from the tag and the expected file name.
const RELEASES: &str = "https://api.gitcode.com/api/v5/repos/axflower/flower/releases";
const DOWNLOADS: &str = "https://gitcode.com/axflower/flower/releases/download";
const RELEASES_PER_PAGE: usize = 100;
const MAX_RELEASE_PAGES: usize = 3;
const MAX_METADATA: u64 = 2 * 1024 * 1024;
const MAX_CHECKSUM: u64 = 4096;
const MAX_INSTALLER: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}
/// Release attachments. GitCode publishes uploaded files as `type: "attach"`
/// with just a name and a download address, so every other field is optional
/// and only used when the service happens to send it.
#[derive(Deserialize, Clone)]
struct Asset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default, rename = "browser_download_url")]
    url: Option<String>,
    #[serde(default, alias = "digest", alias = "checksum")]
    sha256: Option<String>,
}
struct Update {
    tag: String,
    version: String,
    installer: Asset,
    checksum: Asset,
    sha: Option<String>,
}
fn version(s: &str) -> Option<[u32; 3]> {
    let mut fields = s.split('.');
    let mut v = [0; 3];
    for n in &mut v {
        let value = fields.next()?;
        *n = value.parse().ok()?;
        if n.to_string() != value {
            return None;
        }
    }
    fields.next().is_none().then_some(v)
}
fn asset_url(tag: &str, name: &str) -> String {
    format!("{DOWNLOADS}/{tag}/{name}")
}
fn sha256_text(raw: &str) -> Option<String> {
    let hex = raw.strip_prefix("sha256:").unwrap_or(raw);
    (hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_lowercase())
}
/// Parses the `<64 hex>  <file name>` sidecar that ships next to the installer.
/// The name has to be the installer itself, otherwise the hash describes some
/// other download.
fn parse_checksum(text: &str, installer: &str) -> Option<String> {
    let mut fields = text.split_whitespace();
    let hash = fields.next()?;
    let name = fields.next()?;
    if fields.next().is_some() || name.strip_prefix('*').unwrap_or(name) != installer {
        return None;
    }
    sha256_text(hash)
}
/// Picks the highest stable `vX.Y.Z` release that is newer than `installed`.
/// Drafts, pre-releases and tags that are not a plain version are skipped
/// instead of failing the whole check, because a stray tag must not block an
/// update to a proper release.
fn select(
    releases: impl IntoIterator<Item = Release>,
    installed: &str,
) -> Result<Option<Update>, String> {
    let bad = "发布信息无效，已停止更新。";
    let installed = version(installed).ok_or("无法确认当前版本。")?;
    let mut newest: Option<([u32; 3], Release)> = None;
    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        let Some(parsed) = release.tag_name.strip_prefix('v').and_then(version) else {
            continue;
        };
        if parsed <= installed || newest.as_ref().is_some_and(|(v, _)| *v >= parsed) {
            continue;
        }
        newest = Some((parsed, release));
    }
    let Some((_, release)) = newest else {
        return Ok(None);
    };
    let tag = release.tag_name;
    let version = tag.strip_prefix('v').ok_or(bad)?.to_owned();
    let name = format!("flower-{version}-windows-x64-setup.exe");
    let checksum_name = format!("{name}.sha256");
    let (mut installer, mut checksum) = (None, None);
    for asset in release.assets {
        // Generated source archives are typed `source` and are never an
        // installer, whatever they are called.
        if asset
            .kind
            .as_deref()
            .is_some_and(|kind| !kind.eq_ignore_ascii_case("attach"))
        {
            continue;
        }
        if asset.name == name {
            if installer.replace(asset).is_some() {
                return Err(bad.into());
            }
        } else if asset.name == checksum_name {
            if checksum.replace(asset).is_some() {
                return Err(bad.into());
            }
        }
    }
    let installer: Asset = installer.ok_or("新版本暂未提供 Windows 安装包。")?;
    let checksum: Asset = checksum.ok_or("新版本缺少安装包校验文件，已停止更新。")?;
    let suffix = format!("/releases/download/{tag}/");
    if installer
        .url
        .as_deref()
        .is_some_and(|url| !url.ends_with(&format!("{suffix}{name}")))
        || checksum
            .url
            .as_deref()
            .is_some_and(|url| !url.ends_with(&format!("{suffix}{checksum_name}")))
        || installer
            .size
            .is_some_and(|size| !(1..=MAX_INSTALLER).contains(&size))
    {
        return Err(bad.into());
    }
    let sha = match installer.sha256.as_deref() {
        None => None,
        Some(raw) => Some(sha256_text(raw).ok_or(bad)?),
    };
    Ok(Some(Update {
        tag,
        version,
        installer,
        checksum,
        sha,
    }))
}

#[derive(Clone, Copy, PartialEq)]
enum Transfer {
    Metadata,
    Checksum,
    Installer,
}
fn fetch(kind: Transfer, url: &str, limit: u64, mut dest: impl Write + Send) -> Result<(), String> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    let installer = kind == Transfer::Installer;
    let accept = match kind {
        Transfer::Metadata => "Accept: application/json",
        Transfer::Checksum | Transfer::Installer => "Accept: application/octet-stream",
    };
    let err = "无法从 GitCode 获取更新。请检查网络或从项目发布页下载安装包。";
    // -q is deliberately first. No local curl configuration or arbitrary release URL.
    let mut child = system_tool("curl.exe")?
        .args([
            "-q",
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "4",
            "--connect-timeout",
            "15",
            "--max-time",
            if installer { "1800" } else { "30" },
            "--header",
            accept,
            "--user-agent",
            "Flower-update",
            "--url",
            url,
        ])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| err)?;
    let mut stream = child.stdout.take().unwrap().take(limit + 1);
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let progress: Option<IProgressDialog> =
        unsafe { CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_INPROC_SERVER) }.ok();
    if let Some(p) = &progress {
        unsafe {
            let _ = p.SetTitle(if installer {
                windows::core::w!("正在下载 Flower 安装包")
            } else {
                windows::core::w!("正在检查 Flower 更新")
            });
            let _ = p.StartProgressDialog(
                None,
                None,
                if installer {
                    PROGDLG_AUTOTIME
                } else {
                    PROGDLG_MARQUEEPROGRESS
                },
                None,
            );
            let _ = p.SetLine(
                1,
                windows::core::w!("GitCode · axflower/flower"),
                false,
                None,
            );
        }
    }
    // Keep cancellation responsive even when the network is stalled. Only the
    // settings process owns the child and no transfer thread outlives it.
    let bytes = std::sync::atomic::AtomicU64::new(0);
    let mut cancelled = false;
    let result = std::thread::scope(|scope| {
        let transfer = scope.spawn(|| -> io::Result<u64> {
            let mut buf = vec![0; 65536];
            let mut n = 0;
            loop {
                let k = stream.read(&mut buf)?;
                if k == 0 {
                    break;
                }
                n += k as u64;
                if n > limit {
                    break;
                }
                dest.write_all(&buf[..k])?;
                bytes.store(n, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(n)
        });
        while !transfer.is_finished() {
            if let Some(p) = &progress {
                unsafe {
                    if p.HasUserCancelled().as_bool() {
                        cancelled = true;
                        let _ = child.kill();
                        break;
                    }
                    if installer {
                        let _ = p
                            .SetProgress64(bytes.load(std::sync::atomic::Ordering::Relaxed), limit);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        transfer
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("下载失败")))
    });
    drop(stream);
    if let Some(p) = progress {
        unsafe {
            let _ = p.StopProgressDialog();
        }
    }
    if initialized {
        unsafe {
            CoUninitialize();
        }
    }
    if cancelled {
        let _ = child.wait();
        return Err("已取消更新，未安装任何文件。".into());
    }
    if !matches!(result,Ok(n) if n<=limit) {
        let _ = child.kill();
        let _ = child.wait();
        return Err("下载超出限制或无法保存。".into());
    }
    if !child.wait().is_ok_and(|s| s.success()) {
        return Err(err.into());
    }
    Ok(())
}
fn verify(mut input: impl Read, u: &Update) -> bool {
    let Some(sha) = u.sha.as_deref() else {
        return false;
    };
    let size = u.installer.size;
    let limit = size.unwrap_or(MAX_INSTALLER);
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)
        .is_ok_and(|n| (1..=limit).contains(&n) && size.map_or(true, |size| n == size))
        && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(sha)
}
struct Download(PathBuf);
impl Drop for Download {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = fs::remove_dir(dir);
        }
    }
}
fn update_parameters(build: &str, installed: &str) -> Result<String, String> {
    if !build.split_once('-').is_some_and(|(v, hash)| {
        version(v).is_some()
            && v == installed
            && hash.len() == 12
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        return Err("无法确认当前版本目录，请使用正式安装包更新。".into());
    }
    Ok(format!(
        "/SILENT /SUPPRESSMSGBOXES /NORESTART /FLOWERUPDATE={build}"
    ))
}

fn update_exit(code: u32) -> Result<(), String> {
    match code {
        0 => Ok(()),
        16 => Err("已更新，但当前用户的开机自启动未能迁移，请检查启动项。".into()),
        _ => Err(format!(
            "更新未完成（安装器退出码 {code}），请保留原目录并检查安装日志。"
        )),
    }
}

/// Reads the release list page by page. GitCode returns the oldest release
/// first unless asked otherwise, so the request asks for newest first and the
/// pages are merged anyway: the highest stable version wins in any order.
fn releases() -> Result<Vec<Release>, String> {
    let mut all = Vec::new();
    for page in 1..=MAX_RELEASE_PAGES {
        let url = format!(
            "{RELEASES}?per_page={RELEASES_PER_PAGE}&page={page}&sort=created_at&direction=desc"
        );
        let mut body = Vec::new();
        fetch(Transfer::Metadata, &url, MAX_METADATA, &mut body)?;
        let releases: Vec<Release> =
            serde_json::from_slice(&body).map_err(|_| "无法读取 GitCode 版本信息。")?;
        let last = releases.len() < RELEASES_PER_PAGE;
        all.extend(releases);
        if last {
            break;
        }
    }
    Ok(all)
}

fn check_update() -> Result<(), String> {
    let installed = env!("CARGO_PKG_VERSION");
    let Some(mut u) = select(releases()?, installed)? else {
        message(
            &format!("当前版本 {installed}，没有更新的稳定版。"),
            MB_OK | MB_ICONINFORMATION,
        );
        return Ok(());
    };
    // GitCode publishes no digest for uploaded files, so the hash comes from
    // the `<installer>.sha256` sidecar unless the release JSON already has one.
    if u.sha.is_none() {
        let mut body = Vec::new();
        fetch(
            Transfer::Checksum,
            &asset_url(&u.tag, &u.checksum.name),
            MAX_CHECKSUM,
            &mut body,
        )?;
        let text = std::str::from_utf8(&body).map_err(|_| "校验文件无法解析，已停止更新。")?;
        u.sha = Some(
            parse_checksum(text, &u.installer.name)
                .ok_or("校验文件无效或与安装包不匹配，已停止更新。")?,
        );
    }
    let current = flower::platform::registration::validate_current_settings_installation()?;
    let build = current
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .ok_or("无法识别安装目录。")?;
    let args = update_parameters(build, installed)?;
    let size = u.installer.size.map_or_else(String::new, |size| {
        format!("（{:.1} MiB）", size as f64 / 1048576.)
    });
    if message(
        &format!(
            "发现 Flower {}{size}\n\n现在从 GitCode 下载、校验并在原目录更新？将保留设置和词典。请先保存工作。安装器未签名，Windows 会要求管理员确认。",
            u.version,
        ),
        MB_YESNO | MB_ICONINFORMATION,
    ) != IDYES
    {
        return Ok(());
    }
    let id = GUID::new().map_err(|_| "无法生成下载目录。")?;
    let dir = std::env::temp_dir().join(format!("Flower-{id:?}"));
    let err = "无法保存安装包，请检查可用磁盘空间。";
    fs::create_dir(&dir).map_err(|_| err)?;
    let file = Download(dir.join(&u.installer.name));
    let mut dest = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&file.0)
        .map_err(|_| err)?;
    fetch(
        Transfer::Installer,
        &asset_url(&u.tag, &u.installer.name),
        u.installer.size.unwrap_or(MAX_INSTALLER),
        &mut dest,
    )?;
    dest.sync_all().map_err(|_| err)?;
    drop(dest);
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&file.0)
        .map_err(|_| err)?;
    if !verify(&locked, &u) {
        return Err("安装包大小或 SHA-256 不符，已取消安装。".into());
    }
    if flower::platform::registration::validate_current_settings_installation()? != current {
        return Err("安装已变化，请重新检查更新。".into());
    }
    use windows::Win32::UI::Shell::*;
    let parameters: Vec<_> = args.encode_utf16().chain(Some(0)).collect();
    let name: Vec<_> = file.0.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut exec = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpFile: PCWSTR(name.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::*;
        ShellExecuteExW(&mut exec).map_err(|_| "已取消提权或无法启动更新。")?;
        if exec.hProcess.is_invalid() {
            return Err("无法跟踪更新进程，请检查安装日志。".into());
        }
        let mut code = 0;
        let finished = WaitForSingleObject(exec.hProcess, INFINITE) == WAIT_OBJECT_0
            && GetExitCodeProcess(exec.hProcess, &mut code).is_ok();
        let _ = CloseHandle(exec.hProcess);
        if !finished {
            return Err("无法确认更新结果，请检查安装日志。".into());
        }
        update_exit(code)?;
    }
    flower::platform::registration::verify_updated_installation(&current, &u.version)?;
    message(
        &format!(
            "已更新到 Flower {}。请重新打开设置和使用输入法的应用，必要时注销后重新登录。",
            u.version
        ),
        MB_OK | MB_ICONINFORMATION,
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upgrade_binds_only_the_installed_build_and_reports_partial_failure() {
        assert_eq!(
            update_parameters("1.2.3-0123abcdef45", "1.2.3").unwrap(),
            "/SILENT /SUPPRESSMSGBOXES /NORESTART /FLOWERUPDATE=1.2.3-0123abcdef45"
        );
        for bad in [
            "",
            "1.2.2-0123abcdef45",
            "1.2.3-0123abcdef45 /DIR=x",
            "1.2.3-fffffffffffz",
        ] {
            assert!(update_parameters(bad, "1.2.3").is_err());
        }
        assert!(update_exit(0).is_ok());
        for code in [1, 2, 5, 15, 16, 259] {
            assert!(update_exit(code).is_err());
        }
    }
    const INSTALLER: &str = "flower-0.6.11-windows-x64-setup.exe";
    const CHECKSUM: &str = "flower-0.6.11-windows-x64-setup.exe.sha256";
    /// Shape copied from a live GitCode answer
    /// (`https://api.gitcode.com/api/v5/repos/axmol/axmol/releases`): every
    /// repository returns the same keys, and uploaded files are `type: "attach"`
    /// entries that carry no size, digest or upload state.
    fn listed() -> Vec<Release> {
        serde_json::from_str(
            r#"[
              {
                "tag_name": "v0.6.10",
                "target_commitish": "dd174b8",
                "prerelease": false,
                "name": "v0.6.10",
                "body": "older release",
                "created_at": "2026-10-06T15:00:18+08:00",
                "assets": [
                  {"browser_download_url": "https://raw.gitcode.com/axflower/flower/archive/refs/heads/v0.6.10.zip", "name": "v0.6.10.zip", "type": "source"},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.10/flower-0.6.10-windows-x64-setup.exe", "name": "flower-0.6.10-windows-x64-setup.exe", "type": "attach", "id": 1001}
                ]
              },
              {
                "tag_name": "v0.6.11",
                "target_commitish": "0b151ef",
                "prerelease": false,
                "name": "v0.6.11",
                "body": "newer release",
                "created_at": "2026-12-11T00:18:41+08:00",
                "assets": [
                  {"browser_download_url": "https://raw.gitcode.com/axflower/flower/archive/refs/heads/v0.6.11.zip", "name": "v0.6.11.zip", "type": "source"},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.11/flower-0.6.11-windows-x64-setup.exe", "name": "flower-0.6.11-windows-x64-setup.exe", "type": "attach", "id": 2001},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.11/flower-0.6.11-windows-x64-setup.exe.sha256", "name": "flower-0.6.11-windows-x64-setup.exe.sha256", "type": "attach", "id": 2002}
                ]
              },
              {"tag_name": "v0.6.12", "prerelease": false, "draft": true, "name": "v0.6.12", "assets": []},
              {"tag_name": "v0.6.13-beta", "prerelease": false, "name": "nightly", "assets": []},
              {"tag_name": "v0.6.14", "prerelease": true, "name": "release candidate", "assets": []},
              {"tag_name": "release-0.7.0", "prerelease": false, "name": "other", "assets": []}
            ]"#,
        )
        .unwrap()
    }
    #[test]
    fn newest_stable_release_wins_and_older_or_unsupported_tags_are_ignored() {
        let u = select(listed(), "0.6.9").unwrap().unwrap();
        assert_eq!(u.version, "0.6.11");
        assert_eq!(u.tag, "v0.6.11");
        assert_eq!(u.installer.name, INSTALLER);
        assert_eq!(u.checksum.name, CHECKSUM);
        // GitCode publishes no digest, so the sidecar has to supply the hash.
        assert!(u.sha.is_none());
        assert_eq!(
            asset_url(&u.tag, &u.installer.name),
            "https://gitcode.com/axflower/flower/releases/download/v0.6.11/flower-0.6.11-windows-x64-setup.exe"
        );
        assert_eq!(
            asset_url(&u.tag, &u.checksum.name),
            "https://gitcode.com/axflower/flower/releases/download/v0.6.11/flower-0.6.11-windows-x64-setup.exe.sha256"
        );
        assert!(select(listed(), "0.6.10").unwrap().is_some());
        // Drafts (0.6.12), pre-releases (0.6.14), pre-release tags and tags that
        // are not `vX.Y.Z` (0.6.13-beta, release-0.7.0) are never candidates.
        assert!(select(listed(), "0.6.11").unwrap().is_none());
        assert!(select(listed(), "1.0.0").unwrap().is_none());
        assert!(select(Vec::new(), "0.6.10").unwrap().is_none());
        for bad in ["0.6.11-beta", "../1.2.3", "1.2.3.4", "01.2.3"] {
            assert!(version(bad).is_none());
        }
    }
    #[test]
    fn sidecar_checksum_binds_the_hash_to_the_installer_name() {
        let hash = format!("{:x}", Sha256::digest(b"abc"));
        assert_eq!(
            parse_checksum(&format!("{hash}  {INSTALLER}\n"), INSTALLER),
            Some(hash.clone())
        );
        assert_eq!(
            parse_checksum(&format!("{hash} *{INSTALLER}"), INSTALLER),
            Some(hash.clone())
        );
        assert_eq!(
            parse_checksum(
                &format!("{}  {INSTALLER}\n", hash.to_ascii_uppercase()),
                INSTALLER
            ),
            Some(hash.clone())
        );
        for bad in [
            format!("{hash}  other-setup.exe\n"),
            format!("{hash}\n"),
            format!("{hash}  {INSTALLER} extra\n"),
            format!("{}  {INSTALLER}\n", &hash[..63]),
            format!("{}  {INSTALLER}\n", "z".repeat(64)),
            String::new(),
        ] {
            assert!(parse_checksum(&bad, INSTALLER).is_none(), "{bad}");
        }
    }
    #[test]
    fn downloaded_installer_must_match_size_and_hash() {
        let mut u = select(listed(), "0.6.10").unwrap().unwrap();
        u.sha = Some(format!("{:x}", Sha256::digest(b"abc")));
        assert!(verify(&b"abc"[..], &u));
        assert!(!verify(&b"abd"[..], &u));
        assert!(!verify(&b"ab"[..], &u));
        assert!(!verify(&[][..], &u));
        // A size published by the release JSON, when present, is enforced too.
        u.installer.size = Some(3);
        assert!(verify(&b"abc"[..], &u));
        u.installer.size = Some(4);
        assert!(!verify(&b"abc"[..], &u));
        u.installer.size = Some(0);
        assert!(!verify(&b"abc"[..], &u));
        // Without any expected hash nothing is trusted.
        u.installer.size = None;
        u.sha = None;
        assert!(!verify(&b"abc"[..], &u));
    }
    #[test]
    fn missing_or_ambiguous_attachments_stop_the_update() {
        let bad = "发布信息无效，已停止更新。";
        let mut releases = listed();
        releases[1].assets.retain(|a| a.name != INSTALLER);
        assert_eq!(
            select(releases, "0.6.10").err().unwrap(),
            "新版本暂未提供 Windows 安装包。"
        );

        let mut releases = listed();
        releases[1].assets.retain(|a| a.name != CHECKSUM);
        assert_eq!(
            select(releases, "0.6.10").err().unwrap(),
            "新版本缺少安装包校验文件，已停止更新。"
        );

        // Two installer attachments: ambiguous.
        let mut releases = listed();
        let duplicate = releases[1]
            .assets
            .iter()
            .find(|a| a.name == INSTALLER)
            .unwrap()
            .clone();
        releases[1].assets.push(duplicate);
        assert_eq!(select(releases, "0.6.10").err().unwrap(), bad);

        // A generated source archive can never stand in for the installer.
        let mut releases = listed();
        for asset in &mut releases[1].assets {
            if asset.name == INSTALLER {
                asset.kind = Some("source".into());
            }
        }
        assert_eq!(
            select(releases, "0.6.10").err().unwrap(),
            "新版本暂未提供 Windows 安装包。"
        );

        // A download address that names another tag or file is refused.
        let mut releases = listed();
        for asset in &mut releases[1].assets {
            if asset.name == INSTALLER {
                asset.url =
                    Some("https://gitcode.com/other/repo/releases/download/v0.6.11/x.exe".into());
            }
        }
        assert_eq!(select(releases, "0.6.10").err().unwrap(), bad);

        // Implausible sizes and malformed inline digests are refused.
        for broken in [Some(MAX_INSTALLER + 1), Some(0)] {
            let mut releases = listed();
            for asset in &mut releases[1].assets {
                if asset.name == INSTALLER {
                    asset.size = broken;
                }
            }
            assert_eq!(select(releases, "0.6.10").err().unwrap(), bad);
        }
        let mut releases = listed();
        for asset in &mut releases[1].assets {
            if asset.name == INSTALLER {
                asset.sha256 = Some("sha256:not-a-digest".into());
            }
        }
        assert_eq!(select(releases, "0.6.10").err().unwrap(), bad);
    }
    #[test]
    fn inline_digest_is_preferred_while_the_sidecar_stays_required() {
        let hash = format!("{:x}", Sha256::digest(b"abc"));
        let mut releases = listed();
        for asset in &mut releases[1].assets {
            if asset.name == INSTALLER {
                asset.sha256 = Some(format!("sha256:{hash}"));
            }
        }
        let u = select(releases, "0.6.10").unwrap().unwrap();
        assert_eq!(u.sha.as_deref(), Some(hash.as_str()));
        let mut releases = listed();
        releases[1].assets.retain(|a| a.name != CHECKSUM);
        assert_eq!(
            select(releases, "0.6.10").err().unwrap(),
            "新版本缺少安装包校验文件，已停止更新。"
        );
    }
    #[test]
    #[ignore = "reads public GitCode release metadata only, never launches setup"]
    fn gitcode_public_update_probe() {
        let releases = releases().unwrap();
        println!("GitCode releases published: {}", releases.len());
        match select(releases, "0.0.0").unwrap() {
            Some(u) => println!(
                "GitCode {} selected, installer {} (inline hash: {})",
                u.version,
                u.installer.name,
                u.sha.is_some()
            ),
            None => println!("GitCode repository has no stable release yet"),
        }
    }
}
