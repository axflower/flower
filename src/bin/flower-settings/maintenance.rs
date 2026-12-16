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

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    size: u64,
    digest: Option<String>,
    state: String,
}
struct Update {
    version: String,
    asset: Asset,
    sha: String,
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
fn select(r: Release, installed: &str) -> Result<Option<Update>, String> {
    let bad = "发布信息无效，已停止更新。";
    let tag = r.tag_name.strip_prefix('v').ok_or(bad)?;
    if r.draft || r.prerelease {
        return Err(bad.into());
    }
    if version(tag).ok_or(bad)? <= version(installed).ok_or(bad)? {
        return Ok(None);
    }
    let name = format!("flower-{tag}-windows-x64-setup.exe");
    let mut matches = r.assets.into_iter().filter(|a| a.name == name);
    let asset = matches.next().ok_or("新版本暂未提供 Windows 安装包。")?;
    let sha = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or(bad)?
        .to_owned();
    if matches.next().is_some()
        || asset.id == 0
        || asset.state != "uploaded"
        || !(1..=536870912).contains(&asset.size)
        || sha.len() != 64
        || !sha.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(bad.into());
    }
    Ok(Some(Update {
        version: tag.to_owned(),
        asset,
        sha,
    }))
}

fn fetch(id: Option<u64>, limit: u64, mut dest: impl Write + Send) -> Result<(), String> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    let (suffix, accept) = match id {
        None => ("latest".to_string(), "Accept: application/vnd.github+json"),
        Some(id) => (format!("assets/{id}"), "Accept: application/octet-stream"),
    };
    let err = "无法从 GitHub 获取更新。请检查网络或从项目发布页下载安装包。";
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
            if id.is_none() { "30" } else { "1800" },
            "--header",
            accept,
            "--user-agent",
            "Flower-update",
            "--url",
            &format!("https://api.github.com/repos/axflower/flower/releases/{suffix}"),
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
            let _ = p.SetTitle(if id.is_some() {
                windows::core::w!("正在下载 Flower 安装包")
            } else {
                windows::core::w!("正在检查 Flower 更新")
            });
            let _ = p.StartProgressDialog(
                None,
                None,
                if id.is_some() {
                    PROGDLG_AUTOTIME
                } else {
                    PROGDLG_MARQUEEPROGRESS
                },
                None,
            );
            let _ = p.SetLine(
                1,
                windows::core::w!("GitHub · axflower/flower"),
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
                    if id.is_some() {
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
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash).is_ok_and(|n| n == u.asset.size)
        && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&u.sha)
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

fn check_update() -> Result<(), String> {
    let mut info = Vec::new();
    fetch(None, 2 * 1024 * 1024, &mut info)?;
    let installed = env!("CARGO_PKG_VERSION");
    let Some(u) = select(
        serde_json::from_slice(&info).map_err(|_| "无法读取 GitHub 版本信息。")?,
        installed,
    )?
    else {
        message(
            &format!("当前版本 {installed}，没有更新的稳定版。"),
            MB_OK | MB_ICONINFORMATION,
        );
        return Ok(());
    };
    let current = flower::platform::registration::validate_current_settings_installation()?;
    let build = current
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .ok_or("无法识别安装目录。")?;
    let args = update_parameters(build, installed)?;
    if message(
        &format!(
            "发现 Flower {}（{:.1} MiB）\n\n现在从 GitHub 下载、校验并在原目录更新？将保留设置和词典。请先保存工作。安装器未签名，Windows 会要求管理员确认。",
            u.version,
            u.asset.size as f64 / 1048576.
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
    let file = Download(dir.join(&u.asset.name));
    let mut dest = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&file.0)
        .map_err(|_| err)?;
    fetch(Some(u.asset.id), u.asset.size, &mut dest)?;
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
    #[test]
    #[ignore = "reads public GitHub release metadata and a checksum only, never launches setup"]
    fn github_public_update_probe() {
        let mut json = Vec::new();
        fetch(None, 2 * 1024 * 1024, &mut json).unwrap();
        let r: Release = serde_json::from_slice(&json).unwrap();
        let u = select(serde_json::from_slice(&json).unwrap(), "0.0.0")
            .unwrap()
            .unwrap();
        let checksum = r
            .assets
            .iter()
            .find(|a| a.name == format!("{}.sha256", u.asset.name))
            .unwrap();
        assert!(checksum.size <= 4096);
        let mut bytes = Vec::new();
        fetch(Some(checksum.id), checksum.size, &mut bytes).unwrap();
        assert_eq!(
            String::from_utf8(bytes).unwrap().trim(),
            format!("{}  {}", u.sha, u.asset.name)
        );
        println!(
            "GitHub {} verified, newer than installed: {}",
            u.version,
            select(r, env!("CARGO_PKG_VERSION")).unwrap().is_some()
        );
    }
    fn release() -> Release {
        Release {
            draft: false,
            prerelease: false,
            tag_name: "v0.6.10".into(),
            assets: vec![Asset {
                name: "flower-0.6.10-windows-x64-setup.exe".into(),
                id: 42,
                size: 3,
                digest: Some(format!("sha256:{:x}", Sha256::digest(b"abc"))),
                state: "uploaded".into(),
            }],
        }
    }
    #[test]
    fn updates_are_stable_newer_and_content_bound() {
        let u = select(release(), "0.6.9").unwrap().unwrap();
        assert!(verify(&b"abc"[..], &u));
        assert!(!verify(&b"abd"[..], &u));
        assert!(!verify(&b"ab"[..], &u));
        for v in ["0.6.10", "1.0.0"] {
            assert!(select(release(), v).unwrap().is_none())
        }
        for bad in ["0.6.11-beta", "../1.2.3", "1.2.3.4", "01.2.3"] {
            assert!(version(bad).is_none())
        }
        for i in 0..6 {
            let mut r = release();
            match i {
                0 => r.draft = true,
                1 => r.prerelease = true,
                2 => r.assets[0].digest = None,
                3 => r.assets[0].name.push('x'),
                4 => r.assets[0].size = u64::MAX,
                _ => r.assets.extend(release().assets),
            }
            assert!(select(r, "0.6.1").is_err());
        }
    }
}
