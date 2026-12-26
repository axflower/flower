//! Explicit, user-initiated maintenance. Never linked to the TSF DLL.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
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
    clean_installed_versions();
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
const MAX_LEXICON: u64 = flower::lexicon_update::MAX_PACKAGE_BYTES;

/// Which package a maintenance command works on. Titles, progress windows and
/// user-facing copy are the only differences between the two channels; the
/// gitcode request, selection, download, digest and failure handling are shared.
#[derive(Clone, Copy, PartialEq)]
enum Channel {
    Installer,
    Lexicon,
}

impl Channel {
    fn download_title(self) -> PCWSTR {
        match self {
            Channel::Installer => windows::core::w!("正在下载 Flower 安装包"),
            Channel::Lexicon => windows::core::w!("正在下载 Flower 词库"),
        }
    }

    fn check_title(self) -> PCWSTR {
        match self {
            Channel::Installer => windows::core::w!("正在检查 Flower 更新"),
            Channel::Lexicon => windows::core::w!("正在检查 Flower 词库更新"),
        }
    }

    fn transfer_error(self) -> &'static str {
        match self {
            Channel::Installer => "无法从 GitCode 获取更新。请检查网络或从项目发布页下载安装包。",
            Channel::Lexicon => "无法从 GitCode 获取词库更新。请检查网络后重新打开设置重试。",
        }
    }

    fn cancelled(self) -> &'static str {
        match self {
            Channel::Installer => "已取消更新，未安装任何文件。",
            Channel::Lexicon => "已取消词库更新，已保留原词库。",
        }
    }
}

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
        let duplicate = if asset.name == name {
            installer.replace(asset).is_some()
        } else if asset.name == checksum_name {
            checksum.replace(asset).is_some()
        } else {
            false
        };
        if duplicate {
            return Err(bad.into());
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
    Payload,
}
/// Downloads one gitcode asset. `channel` only selects the progress copy.
fn fetch(
    kind: Transfer,
    url: &str,
    limit: u64,
    channel: Channel,
    mut dest: impl Write + Send,
) -> Result<(), String> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    let payload = kind == Transfer::Payload;
    let accept = match kind {
        Transfer::Metadata => "Accept: application/json",
        Transfer::Checksum | Transfer::Payload => "Accept: application/octet-stream",
    };
    let err = channel.transfer_error();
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
            if payload { "1800" } else { "30" },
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
            let _ = p.SetTitle(if payload {
                channel.download_title()
            } else {
                channel.check_title()
            });
            let _ = p.StartProgressDialog(
                None,
                None,
                if payload {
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
                    if payload {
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
        return Err(channel.cancelled().into());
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
/// Shared digest check: the download must be non-empty, within the channel
/// limit, match the published size when there is one, and match SHA-256.
fn verify_stream(mut input: impl Read, sha: Option<&str>, size: Option<u64>, limit: u64) -> bool {
    let Some(sha) = sha else {
        return false;
    };
    let limit = size.unwrap_or(limit);
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)
        .is_ok_and(|n| (1..=limit).contains(&n) && size.map_or(true, |size| n == size))
        && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(sha)
}
fn verify(input: impl Read, u: &Update) -> bool {
    verify_stream(input, u.sha.as_deref(), u.installer.size, MAX_INSTALLER)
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
        fetch(
            Transfer::Metadata,
            &url,
            MAX_METADATA,
            Channel::Installer,
            &mut body,
        )?;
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
            Channel::Installer,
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
    // One question, then nothing else to click: the download runs in its own
    // progress window, Windows asks for elevation on its own, and only a
    // failure reports back. Success simply ends.
    let prompt = format!(
        "有新版本 {} 可以更新，是否更新？{size}\n\n将下载、校验并在原目录更新，保留设置和词典。安装器未签名，Windows 会要求管理员确认。",
        u.version,
    );
    if message(&prompt, MB_YESNO | MB_ICONINFORMATION) != IDYES {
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
        Transfer::Payload,
        &asset_url(&u.tag, &u.installer.name),
        u.installer.size.unwrap_or(MAX_INSTALLER),
        Channel::Installer,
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
    // Keep the running process and the registered build. Another upgrade
    // might already be staging a newer build in the same tree.
    if let (Some(previous), Ok(installed)) = (
        current.parent().map(Path::to_path_buf),
        flower::platform::registration::registered_payload_directory(),
    ) {
        if installation_root(&previous) == installation_root(&installed) {
            let _ = clean_stale_versions(&installed, Some(&previous));
        }
    }
    Ok(())
}

/// A lexicon package offered by one stable gitcode release.
struct LexiconUpdate {
    tag: String,
    version: String,
    package: Asset,
    checksum: Asset,
    sha: Option<String>,
}

/// Picks the lexicon package of the newest stable `vX.Y.Z` release. A release
/// that publishes no `flower-lexicon-<版本>.bin` attachment cannot update
/// anything and says so instead of silently using an older package.
/// `installed` is the version recorded in the local manifest; `None` means no
/// package has been installed yet, so the first update installs whatever the
/// newest release carries.
fn select_lexicon(
    releases: impl IntoIterator<Item = Release>,
    installed: Option<&str>,
) -> Result<Option<LexiconUpdate>, String> {
    let bad = "发布信息无效，已停止更新。";
    let installed = match installed {
        None => [0, 0, 0],
        Some(text) => version(text).ok_or("无法确认当前词库版本。")?,
    };
    let mut newest: Option<([u32; 3], Release)> = None;
    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        let Some(parsed) = release.tag_name.strip_prefix('v').and_then(version) else {
            continue;
        };
        if newest
            .as_ref()
            .is_some_and(|(current, _)| *current >= parsed)
        {
            continue;
        }
        newest = Some((parsed, release));
    }
    let Some((parsed, release)) = newest else {
        return Err("该版本没有提供可更新的词库。".into());
    };
    let tag = release.tag_name;
    let version = tag.strip_prefix('v').ok_or(bad)?.to_owned();
    let name = format!("flower-lexicon-{version}.bin");
    let checksum_name = format!("{name}.sha256");
    let (mut package, mut checksum) = (None, None);
    for asset in release.assets {
        // Generated source archives are never a lexicon package, whatever
        // they are named.
        if asset
            .kind
            .as_deref()
            .is_some_and(|kind| !kind.eq_ignore_ascii_case("attach"))
        {
            continue;
        }
        let duplicate = if asset.name == name {
            package.replace(asset).is_some()
        } else if asset.name == checksum_name {
            checksum.replace(asset).is_some()
        } else {
            false
        };
        if duplicate {
            return Err(bad.into());
        }
    }
    let Some(package) = package else {
        return Err("该版本没有提供可更新的词库。".into());
    };
    let checksum = checksum.ok_or("该版本缺少词库校验文件，已停止更新。")?;
    let suffix = format!("/releases/download/{tag}/");
    if package
        .url
        .as_deref()
        .is_some_and(|url| !url.ends_with(&format!("{suffix}{name}")))
        || checksum
            .url
            .as_deref()
            .is_some_and(|url| !url.ends_with(&format!("{suffix}{checksum_name}")))
        || package
            .size
            .is_some_and(|size| !(1..=MAX_LEXICON).contains(&size))
    {
        return Err(bad.into());
    }
    let sha = match package.sha256.as_deref() {
        None => None,
        Some(raw) => Some(sha256_text(raw).ok_or(bad)?),
    };
    if parsed <= installed {
        return Ok(None);
    }
    Ok(Some(LexiconUpdate {
        tag,
        version,
        package,
        checksum,
        sha,
    }))
}

/// Entry point for `flower-settings --update-lexicon`.
pub fn run_lexicon() -> Result<(), String> {
    let result = super::require_non_elevated().and_then(|()| update_lexicon());
    if let Err(error) = &result {
        message(error, MB_OK | MB_ICONERROR);
    }
    clean_installed_versions();
    result
}

/// Downloads, verifies and installs `flower-lexicon-<版本>.bin` into the current
/// user's data directory. The previously installed package is kept on any
/// failure, and the temporary download is always removed.
fn update_lexicon() -> Result<(), String> {
    let installed = flower::lexicon_update::installed_version();
    let Some(mut u) = select_lexicon(releases()?, installed.as_deref())? else {
        message("当前词库已是最新版本。", MB_OK | MB_ICONINFORMATION);
        return Ok(());
    };
    if u.sha.is_none() {
        let mut body = Vec::new();
        fetch(
            Transfer::Checksum,
            &asset_url(&u.tag, &u.checksum.name),
            MAX_CHECKSUM,
            Channel::Lexicon,
            &mut body,
        )?;
        let text = std::str::from_utf8(&body).map_err(|_| "校验文件无法解析，已停止更新。")?;
        u.sha = Some(
            parse_checksum(text, &u.package.name)
                .ok_or("校验文件无效或与词库包不匹配，已停止更新。")?,
        );
    }
    let id = GUID::new().map_err(|_| "无法生成下载目录。")?;
    let dir = std::env::temp_dir().join(format!("Flower-{id:?}"));
    let err = "无法保存词库包，请检查可用磁盘空间。";
    fs::create_dir(&dir).map_err(|_| err)?;
    let file = Download(dir.join(&u.package.name));
    let mut dest = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&file.0)
        .map_err(|_| err)?;
    fetch(
        Transfer::Payload,
        &asset_url(&u.tag, &u.package.name),
        u.package.size.unwrap_or(MAX_LEXICON),
        Channel::Lexicon,
        &mut dest,
    )?;
    dest.sync_all().map_err(|_| err)?;
    drop(dest);
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&file.0)
        .map_err(|_| err)?;
    let sha = u.sha.as_deref().ok_or("缺少词库包校验值，已保留原词库。")?;
    if !verify_stream(&locked, Some(sha), u.package.size, MAX_LEXICON) {
        return Err("词库包大小或 SHA-256 不符，已保留原词库。".into());
    }
    drop(locked);
    flower::lexicon_update::install_package(&file.0, &u.version, sha)?;
    message(
        &format!("词库已更新（{}），重新切换 Flower 后生效。", u.version),
        MB_OK | MB_ICONINFORMATION,
    );
    Ok(())
}

/// Compare numeric release components, never build hashes or string order.
fn payload_version(name: &std::ffi::OsStr) -> Option<[u32; 3]> {
    let (release, build) = name.to_str()?.split_once('-')?;
    if build.len() != 12 || !build.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    version(release)
}

fn older_payload(entry: &fs::DirEntry, current: [u32; 3]) -> bool {
    payload_version(&entry.file_name()).is_some_and(|v| v < current)
        && entry
            .file_type()
            .is_ok_and(|t| t.is_dir() && !t.is_symlink())
        && entry.path().join("flower.dll").is_file()
}

/// `{安装目录}` for a payload directory inside `{安装目录}\versions\{构建}`.
fn installation_root(payload_directory: &Path) -> Option<&Path> {
    let versions = payload_directory.parent()?;
    if !versions
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("versions"))
    {
        return None;
    }
    versions.parent()
}

fn same_directory(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Only a verified registered installation supplies the cutoff and the
/// versions directory. The process that requested an upgrade may still be
/// running from an older directory. Keep that one as well.
fn clean_stale_versions(installed: &Path, running: Option<&Path>) -> Vec<(PathBuf, String)> {
    let mut skipped = Vec::new();
    let (Some(root), Some(current)) = (
        installation_root(installed),
        installed.file_name().and_then(payload_version),
    ) else {
        return skipped;
    };
    if !installed.join("flower.dll").is_file() {
        return skipped;
    }
    let Ok(entries) = fs::read_dir(root.join("versions")) else {
        return skipped;
    };
    for entry in entries.flatten().filter(|e| older_payload(e, current)) {
        let path = entry.path();
        if running.is_some_and(|kept| same_directory(kept, &path)) {
            continue;
        }
        // Check the entire tree before the first removal. A locked DLL
        // must not leave a half-deleted settings executable or AI bundle.
        if let Err(error) = flower::platform::install_path::check_payload_for_cleanup(&path) {
            skipped.push((path, error));
            continue;
        }
        if let Err(error) = fs::remove_dir_all(&path) {
            skipped.push((path, error.to_string()));
        }
    }
    skipped
}

/// Skip development builds and unpacked archives. Validate the machine
/// registration only when there is an older payload to consider.
pub fn clean_installed_versions() {
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let Some(directory) = executable.parent() else {
        return;
    };
    let (Some(root), Some(version)) = (
        installation_root(directory),
        directory.file_name().and_then(payload_version),
    ) else {
        return;
    };
    let Ok(entries) = fs::read_dir(root.join("versions")) else {
        return;
    };
    let stale = entries
        .flatten()
        .any(|entry| older_payload(&entry, version));
    // 发现更旧的载荷后才做完整的安装归属校验。
    if !stale {
        return;
    }
    let Ok(current) = flower::platform::registration::validate_current_settings_installation()
    else {
        return;
    };
    if let Some(installed) = current.parent() {
        let _ = clean_stale_versions(installed, None);
    }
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
    const LEXICON: &str = "flower-lexicon-0.6.12.bin";
    const LEXICON_CHECKSUM: &str = "flower-lexicon-0.6.12.bin.sha256";
    /// Same attachment shape as [`listed`], plus the lexicon package that
    /// releases since 0.6.12 ship next to the installer.
    fn listed_with_lexicon() -> Vec<Release> {
        serde_json::from_str(
            r#"[
              {
                "tag_name": "v0.6.11",
                "prerelease": false,
                "name": "v0.6.11",
                "assets": [
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.11/flower-0.6.11-windows-x64-setup.exe", "name": "flower-0.6.11-windows-x64-setup.exe", "type": "attach", "id": 2001},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.11/flower-0.6.11-windows-x64-setup.exe.sha256", "name": "flower-0.6.11-windows-x64-setup.exe.sha256", "type": "attach", "id": 2002}
                ]
              },
              {
                "tag_name": "v0.6.12",
                "prerelease": false,
                "name": "v0.6.12",
                "assets": [
                  {"browser_download_url": "https://raw.gitcode.com/axflower/flower/archive/refs/heads/v0.6.12.zip", "name": "v0.6.12.zip", "type": "source"},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.12/flower-0.6.12-windows-x64-setup.exe", "name": "flower-0.6.12-windows-x64-setup.exe", "type": "attach", "id": 3001},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.12/flower-0.6.12-windows-x64-setup.exe.sha256", "name": "flower-0.6.12-windows-x64-setup.exe.sha256", "type": "attach", "id": 3002},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.12/flower-lexicon-0.6.12.bin", "name": "flower-lexicon-0.6.12.bin", "type": "attach", "id": 3003},
                  {"browser_download_url": "https://gitcode.com/axflower/flower/releases/download/v0.6.12/flower-lexicon-0.6.12.bin.sha256", "name": "flower-lexicon-0.6.12.bin.sha256", "type": "attach", "id": 3004}
                ]
              },
              {"tag_name": "v0.6.13-rc", "prerelease": false, "name": "nightly", "assets": []},
              {"tag_name": "v0.6.14", "prerelease": true, "name": "candidate", "assets": []}
            ]"#,
        )
        .unwrap()
    }

    #[test]
    fn lexicon_package_follows_the_local_manifest_version() {
        // 本机还没有清单：第一次“更新词库”把最新稳定发布里的词库包装上。
        let u = select_lexicon(listed_with_lexicon(), None)
            .unwrap()
            .unwrap();
        assert_eq!(u.version, "0.6.12");
        assert_eq!(u.tag, "v0.6.12");
        assert_eq!(u.package.name, LEXICON);
        assert_eq!(u.checksum.name, LEXICON_CHECKSUM);
        assert!(
            u.sha.is_none(),
            "GitCode publishes no digest for attachments"
        );
        assert_eq!(
            asset_url(&u.tag, &u.package.name),
            format!("https://gitcode.com/axflower/flower/releases/download/v0.6.12/{LEXICON}")
        );
        assert_eq!(
            asset_url(&u.tag, &u.checksum.name),
            format!(
                "https://gitcode.com/axflower/flower/releases/download/v0.6.12/{LEXICON_CHECKSUM}"
            )
        );
        // 装过较旧版本仍然更新到最新发布。
        assert!(select_lexicon(listed_with_lexicon(), Some("0.6.11"))
            .unwrap()
            .is_some());
        // 装过同一版本后再点是“已是最新”，更新的版本也不会降级。
        assert!(select_lexicon(listed_with_lexicon(), Some("0.6.12"))
            .unwrap()
            .is_none());
        assert!(select_lexicon(listed_with_lexicon(), Some("0.6.13"))
            .unwrap()
            .is_none());
        assert_eq!(
            select_lexicon(listed_with_lexicon(), Some("unknown"))
                .err()
                .unwrap(),
            "无法确认当前词库版本。"
        );
    }

    #[test]
    fn lexicon_release_without_a_usable_package_stops_the_update() {
        let bad = "发布信息无效，已停止更新。";
        // 最新稳定发布不带词库附件（例如当前 0.6.11）。
        let mut releases = listed_with_lexicon();
        releases[1]
            .assets
            .retain(|a| !a.name.starts_with("flower-lexicon-"));
        assert_eq!(
            select_lexicon(releases, None).err().unwrap(),
            "该版本没有提供可更新的词库。"
        );

        let mut releases = listed_with_lexicon();
        releases[1].assets.retain(|a| a.name != LEXICON_CHECKSUM);
        assert_eq!(
            select_lexicon(releases, None).err().unwrap(),
            "该版本缺少词库校验文件，已停止更新。"
        );

        // 两个同名词库包：无法判断该用哪个。
        let mut releases = listed_with_lexicon();
        let duplicate = releases[1]
            .assets
            .iter()
            .find(|a| a.name == LEXICON)
            .unwrap()
            .clone();
        releases[1].assets.push(duplicate);
        assert_eq!(select_lexicon(releases, None).err().unwrap(), bad);

        // 生成的源码包永远不能冒充词库包。
        let mut releases = listed_with_lexicon();
        for asset in &mut releases[1].assets {
            if asset.name == LEXICON {
                asset.kind = Some("source".into());
            }
        }
        assert_eq!(
            select_lexicon(releases, None).err().unwrap(),
            "该版本没有提供可更新的词库。"
        );

        // 指向别的 tag 或别的文件名的下载地址一律拒绝。
        let mut releases = listed_with_lexicon();
        for asset in &mut releases[1].assets {
            if asset.name == LEXICON {
                asset.url =
                    Some("https://gitcode.com/other/repo/releases/download/v0.6.12/x.tsv".into());
            }
        }
        assert_eq!(select_lexicon(releases, None).err().unwrap(), bad);

        // 超出体积上限或为 0 的包不下载，内嵌摘要格式错误也停下。
        for broken in [Some(0), Some(MAX_LEXICON + 1)] {
            let mut releases = listed_with_lexicon();
            for asset in &mut releases[1].assets {
                if asset.name == LEXICON {
                    asset.size = broken;
                }
            }
            assert_eq!(select_lexicon(releases, None).err().unwrap(), bad);
        }
        let mut releases = listed_with_lexicon();
        for asset in &mut releases[1].assets {
            if asset.name == LEXICON {
                asset.sha256 = Some("sha256:not-a-digest".into());
            }
        }
        assert_eq!(select_lexicon(releases, None).err().unwrap(), bad);

        // 没有任何稳定发布时同样没有可更新的词库。
        assert_eq!(
            select_lexicon(Vec::new(), None).err().unwrap(),
            "该版本没有提供可更新的词库。"
        );
        assert_eq!(
            select_lexicon(listed(), Some("0.6.11")).err().unwrap(),
            "该版本没有提供可更新的词库。"
        );
    }

    #[test]
    fn lexicon_sidecar_checksum_binds_the_hash_to_the_package_name() {
        let hash = format!("{:x}", Sha256::digest(b"lexicon"));
        assert_eq!(
            parse_checksum(&format!("{hash}  {LEXICON}\n"), LEXICON),
            Some(hash.clone())
        );
        assert_eq!(
            parse_checksum(&format!("{hash} *{LEXICON}\n"), LEXICON),
            Some(hash.clone())
        );
        // 安装包的侧车不能拿来校验词库包，反之亦然。
        assert!(parse_checksum(&format!("{hash}  {INSTALLER}\n"), LEXICON).is_none());
        assert!(parse_checksum(&format!("{hash}  {LEXICON}\n"), INSTALLER).is_none());
        assert!(parse_checksum(&format!("{hash}\n"), LEXICON).is_none());
        assert!(parse_checksum(&format!("{}  {LEXICON}\n", &hash[..63]), LEXICON).is_none());
    }

    #[test]
    fn lexicon_package_must_match_its_size_and_hash() {
        let sha = format!("{:x}", Sha256::digest(b"lexicon"));
        assert!(verify_stream(
            &b"lexicon"[..],
            Some(sha.as_str()),
            None,
            MAX_LEXICON
        ));
        // 下载不完整、超出上限、被替换或没有摘要时都不安装。
        assert!(!verify_stream(
            &b"lexi"[..],
            Some(sha.as_str()),
            None,
            MAX_LEXICON
        ));
        assert!(!verify_stream(
            &b"lexicon"[..],
            Some(sha.as_str()),
            Some(6),
            MAX_LEXICON
        ));
        assert!(!verify_stream(
            &b""[..],
            Some(sha.as_str()),
            None,
            MAX_LEXICON
        ));
        assert!(!verify_stream(&b"lexicon"[..], Some(sha.as_str()), None, 4));
        assert!(!verify_stream(
            &b"lexicon!"[..],
            Some(sha.as_str()),
            None,
            MAX_LEXICON
        ));
        assert!(!verify_stream(&b"lexicon"[..], None, None, MAX_LEXICON));
    }

    fn scratch_directory(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "flower-versions-{}-{name}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn payload(directory: &Path) {
        fs::create_dir_all(directory.join("licenses")).unwrap();
        fs::write(directory.join("flower.dll"), b"payload").unwrap();
    }

    #[test]
    fn stale_version_sweep_removes_only_old_payload_directories() {
        let root = scratch_directory("sweep");
        let versions = root.join("versions");
        let oldest = versions.join("0.6.10-0123456789ab");
        let previous = versions.join("0.6.11-ba9876543210");
        let keep = versions.join("0.6.12-abcdef012345");
        for directory in [&oldest, &previous, &keep] {
            payload(directory);
        }
        // 名称不是版本目录、普通文件与安装根下的其它内容都必须留下。
        let logs = versions.join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("install.log"), b"log").unwrap();
        let short_hash = versions.join("0.6.12-abc");
        fs::create_dir_all(&short_hash).unwrap();
        let loose_file = versions.join("0.6.10-0123456789ab.txt");
        fs::write(&loose_file, b"not a directory").unwrap();
        let installer = root.join("unins000.exe");
        fs::write(&installer, b"installer").unwrap();
        let user_data = root.join("dictionary.json");
        fs::write(&user_data, b"user data").unwrap();

        let skipped = clean_stale_versions(&keep, None);
        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(!oldest.exists());
        assert!(!previous.exists());
        assert!(keep.join("flower.dll").is_file());
        assert!(logs.join("install.log").is_file());
        assert!(short_hash.is_dir());
        assert!(loose_file.is_file());
        assert!(installer.is_file());
        assert!(user_data.is_file());

        // 幂等：再次运行没有新的删除，也不会删掉保留目录。
        assert!(clean_stale_versions(&keep, None).is_empty());
        assert!(keep.join("flower.dll").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stale_version_sweep_skips_concurrent_upgrades_and_other_builds() {
        let root = scratch_directory("upgrading");
        let versions = root.join("versions");
        let previous = versions.join("0.7.8-0123456789ab");
        let current = versions.join("0.7.9-ba9876543210");
        let other = versions.join("0.7.9-0123456789ab");
        let upgrading = versions.join("0.7.10-0123456789ab");
        let newer = versions.join("1.0.0-0123456789ab");
        let old = versions.join("0.6.22-aabbccddeeff");
        for directory in [&previous, &current, &other, &upgrading, &newer, &old] {
            payload(directory);
        }
        assert!(clean_stale_versions(&current, Some(&previous)).is_empty());
        assert!(!old.exists());
        for directory in [&upgrading, &other, &current, &newer, &previous] {
            assert!(directory.join("flower.dll").is_file(), "lost {directory:?}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stale_version_sweep_skips_unrecognized_payloads_and_invalid_roots() {
        let root = scratch_directory("unknown");
        let versions = root.join("versions");
        let keep = versions.join("0.7.9-ba9876543210");
        let old = versions.join("0.7.1-aabbccddeeff");
        let unknown = versions.join("0.6.22-aaaaaaaaaaaa");
        payload(&keep);
        payload(&old);
        fs::create_dir(&unknown).unwrap();
        fs::write(unknown.join("notes.txt"), b"preserve").unwrap();
        assert!(clean_stale_versions(&root, None).is_empty());
        assert!(old.join("flower.dll").is_file());
        for invalid in [
            root.join("versions").join("logs"),
            root.join("0.7.9-ba9876543210"),
        ] {
            payload(&invalid);
            assert!(clean_stale_versions(&invalid, None).is_empty());
            assert!(old.join("flower.dll").is_file());
        }
        assert!(clean_stale_versions(&keep, None).is_empty());
        assert!(!old.exists());
        assert_eq!(fs::read(unknown.join("notes.txt")).unwrap(), b"preserve");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stale_version_sweep_reports_a_directory_that_is_still_in_use() {
        let root = scratch_directory("busy");
        let busy = root.join("versions").join("0.6.10-0123456789ab");
        let keep = root.join("versions").join("0.7.1-aabbccddeeff");
        payload(&keep);
        payload(&busy);
        fs::write(busy.join("flower-settings.exe"), b"preserve").unwrap();
        // 独占打开一个文件，让 Windows 像对待已加载的 DLL 一样拒绝删除。
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(busy.join("flower.dll"))
            .unwrap();
        let skipped = clean_stale_versions(&keep, None);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].0, busy);
        assert!(!skipped[0].1.is_empty());
        assert!(busy.join("flower-settings.exe").is_file());
        drop(locked);
        assert!(clean_stale_versions(&keep, None).is_empty());
        assert!(!busy.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stale_version_sweep_preflights_nested_files_before_removal() {
        let root = scratch_directory("nested");
        let versions = root.join("versions");
        let old = versions.join("0.7.8-ba9876543210");
        let keep = versions.join("0.7.9-ba9876543210");
        payload(&keep);
        payload(&old);
        let nested = old.join("licenses").join("NOTICE.txt");
        fs::write(&nested, b"preserve").unwrap();
        // A mapped image can allow delete access while denying writes.
        let in_use = fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 4)
            .open(&nested)
            .unwrap();
        assert_eq!(clean_stale_versions(&keep, None).len(), 1);
        assert!(old.join("flower.dll").is_file());
        drop(in_use);
        let original = fs::metadata(&nested).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&nested, readonly).unwrap();
        assert_eq!(clean_stale_versions(&keep, None).len(), 1);
        assert!(old.join("flower.dll").is_file());
        assert_eq!(fs::read(&nested).unwrap(), b"preserve");
        fs::set_permissions(&nested, original).unwrap();
        assert!(clean_stale_versions(&keep, None).is_empty());
        assert!(!old.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn version_directories_are_recognized_by_name_and_layout() {
        for good in ["0.6.11-0b151ef12345", "1.0.0-0123456789ab"] {
            assert!(
                payload_version(std::ffi::OsStr::new(good)).is_some(),
                "{good}"
            );
        }
        for bad in [
            "0.6.11",
            "0.6.11-0b151ef1234",
            "0.6.11-0b151ef123456",
            "0.6.11-0b151ef1234z",
            "0.6.11-0b151ef12345-x",
            "v0.6.11-0b151ef12345",
            "0.6-0b151ef12345",
            "logs",
            "",
        ] {
            assert!(
                payload_version(std::ffi::OsStr::new(bad)).is_none(),
                "{bad}"
            );
        }
        assert_eq!(
            installation_root(Path::new(r"D:\Flower\versions\0.6.12-abcdef012345")),
            Some(Path::new(r"D:\Flower"))
        );
        // 手工解压的目录没有 versions 层，清理一律跳过。
        assert_eq!(
            installation_root(Path::new(r"D:\Flower\manual\0.6.12-abcdef012345")),
            None
        );
        // 没有 versions 目录时清理什么都不做。
        let packed = scratch_directory("packed");
        assert!(clean_stale_versions(&packed, None).is_empty());
        fs::remove_dir_all(&packed).unwrap();
    }
}
