//! Structural checks and explicit preparation of machine installation paths.
//!
//! 0.5.22 removed the owner/DACL/app-package admission policy: the user picks
//! the machine installation root and Windows itself enforces access control.
//! Everything here is read-only and never requests READ_CONTROL, never reads an
//! owner or DACL, and never changes the security of an existing directory.
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, GetDriveTypeW, GetFileInformationByHandle, QueryDosDeviceW,
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_READ_ATTRIBUTES, FILE_WRITE_DATA,
};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;

const REPARSE_POINT: u32 = 0x400;
/// Descriptor used only when creating a missing Flower directory: the system,
/// administrators, users and app containers get read/execute. It is never used
/// to judge or repair an object that already exists.
const INSTALL_DIRECTORY_SDDL: &str =
    "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;GRGX;;;BU)(A;OICI;GRGX;;;AC)(A;OICI;GRGX;;;S-1-15-2-2)";

fn validate_spelling(text: &str) -> Result<(), String> {
    let b = text.as_bytes();
    if b.len() < 4 || !b[0].is_ascii_alphabetic() || &b[1..3] != b":\\" {
        return Err("只接受本地盘符绝对目录（例如 D:\\Software\\Flower），不能为卷根。".into());
    }
    if text.len() > 220 {
        return Err("安装根目录过长（最多 220 UTF-8 字节）。".into());
    }
    for part in text[3..].split('\\') {
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem.strip_prefix("COM").is_some_and(reserved_number)
            || stem.strip_prefix("LPT").is_some_and(reserved_number);
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with([' ', '.'])
            || part.chars().any(|c| c < ' ' || r#"/:*?"<>|"#.contains(c))
            || reserved
        {
            return Err("目录含空段、保留名称、点路径或 Windows 不允许的字符。".into());
        }
    }
    Ok(())
}

/// Adapt runtime module-directory spelling only, without filesystem access.
/// This is not a safety proof: callers must still use `check_install_path`
/// before checking their fixed helper and model paths. Never canonicalize here,
/// since that could hide reparse points from the existing tree inspection.
pub(crate) fn normalize_runtime_directory(path: &Path) -> Result<PathBuf, String> {
    let text = path.to_str().ok_or("目录必须为有效 Unicode")?;
    let normalized = match text.strip_prefix(r"\\?\") {
        Some(local)
            if local
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
                && local.as_bytes().get(1..3) == Some(b":\\") =>
        {
            local
        }
        _ => text,
    };
    validate_spelling(normalized)?;
    Ok(PathBuf::from(normalized))
}

fn reserved_number(s: &str) -> bool {
    matches!(
        s,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
    )
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

struct LocalAllocation(*mut std::ffi::c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(HLOCAL(self.0));
        }
    }
}

fn inspect(path: &Path) -> Result<(bool, File), String> {
    inspect_entry(path, 0)
}

fn inspect_entry(path: &Path, extra_access: u32) -> Result<(bool, File), String> {
    // Do not follow the final component; every ancestor is independently inspected.
    // Keep a no-delete-share handle open throughout the structural inspection.
    // Extra access only probes sharing and permissions during cleanup.
    // Never write or mark a file for deletion while inspecting the tree.
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0 | extra_access)
        .share_mode(3)
        .custom_flags(0x0220_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
        .open(path)
        .map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if metadata.file_attributes() & REPARSE_POINT != 0 {
        return Err("不允许重解析点、符号链接或目录联接".into());
    }
    if !metadata.is_dir() && !metadata.is_file() {
        return Err("不允许未知文件类型".into());
    }
    if extra_access != 0 && metadata.is_file() && metadata.permissions().readonly() {
        return Err("旧版目录含只读文件，已跳过清理。".into());
    }
    unsafe {
        let handle = HANDLE(file.as_raw_handle());
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        GetFileInformationByHandle(handle, &mut info).map_err(|e| e.to_string())?;
        if !metadata.is_dir() && info.nNumberOfLinks != 1 {
            return Err("不允许多硬链接文件".into());
        }
    }
    Ok((metadata.is_dir(), file))
}

/// Require the input-method image to be a plain file at its fixed location.
/// Whether a host may load it is decided by Windows when loading, not by a
/// Windows app-container ACE gate, and the image descriptor is never touched.
pub(super) fn check_input_method_image(path: &Path) -> Result<(), String> {
    let (is_directory, _) = inspect(path)?;
    if is_directory {
        return Err("输入法 DLL 路径不能是目录".into());
    }
    Ok(())
}

/// Validate a prospective root or an existing installation tree, without writes.
/// Structural only: see the module note on the removed ACL admission policy.
pub fn check_install_path(path: &Path) -> Result<(), String> {
    check_path(path, false).map(|_| ())
}

/// Create only missing directories with their creation descriptor. Existing
/// objects are never repaired, re-owned, re-ACLed or removed.
pub fn prepare_install_path(path: &Path) -> Result<(), String> {
    let (mut guards, components) = check_path(path, false)?;
    for component in components {
        create_protected_directory(&component)?;
        let (directory, guard) = inspect(&component)?;
        if !directory {
            return Err("新建组件不是目录。".into());
        }
        guards.push(guard);
    }
    // Keep every earlier no-delete handle alive until the recheck ends.
    let final_guards = check_path(path, true)?;
    drop(final_guards);
    drop(guards);
    Ok(())
}

fn create_protected_directory(path: &Path) -> Result<(), String> {
    unsafe {
        let input = wide(OsStr::new(INSTALL_DIRECTORY_SDDL));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(input.as_ptr()),
            1,
            &mut descriptor,
            None,
        )
        .map_err(|e| e.to_string())?;
        let _memory = LocalAllocation(descriptor.0);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let name = wide(path.as_os_str());
        // Unlike create_dir_all, ERROR_ALREADY_EXISTS is a failure, not adoption.
        CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&attributes))
            .map_err(|e| format!("无法安全创建 {}：{e}", path.display()))
    }
}

fn validate_local_path(path: &Path) -> Result<(), String> {
    let text = path.to_str().ok_or("目录必须为有效 Unicode")?;
    validate_spelling(text)?;
    unsafe {
        let root = wide(OsStr::new(&text[..3]));
        if GetDriveTypeW(PCWSTR(root.as_ptr())) != 3 {
            return Err("只接受本地固定磁盘。".into());
        }
        let drive = wide(OsStr::new(&text[..2]));
        let mut device = [0u16; 1024];
        let count = QueryDosDeviceW(PCWSTR(drive.as_ptr()), Some(&mut device));
        if count == 0 {
            return Err("无法确认磁盘设备。".into());
        }
        let device = String::from_utf16_lossy(&device[..count as usize]);
        if !device.starts_with("\\Device\\HarddiskVolume") {
            return Err("不允许 SUBST、网络映射或未知磁盘设备。".into());
        }
        let mut windows = [0u16; 32768];
        let count = GetWindowsDirectoryW(Some(&mut windows));
        if count == 0 || count as usize >= windows.len() {
            return Err("无法确定 Windows 系统目录。".into());
        }
        let system = String::from_utf16_lossy(&windows[..count as usize]).to_lowercase();
        let candidate = text.to_lowercase();
        if candidate == system || candidate.starts_with(&(system + "\\")) {
            return Err("不能安装到 Windows 系统目录树。".into());
        }
    }
    Ok(())
}

fn check_path(path: &Path, require_existing: bool) -> Result<(Vec<File>, Vec<PathBuf>), String> {
    inspect_tree(path, require_existing, false)
}

/// Probe a previously installed payload before any file is removed. A
/// sharing violation, read-only file or unsafe tree leaves it for a retry.
/// This check is best effort: Windows can still open new handles afterwards.
pub fn check_payload_for_cleanup(path: &Path) -> Result<(), String> {
    inspect_tree(path, true, true).map(|_| ())
}

fn inspect_tree(
    path: &Path,
    require_existing: bool,
    cleanup: bool,
) -> Result<(Vec<File>, Vec<PathBuf>), String> {
    validate_local_path(path)?;
    let mut ancestors: Vec<_> = path.ancestors().collect();
    ancestors.reverse();
    let mut existing = Vec::new();
    let mut missing = false;
    let mut missing_components = Vec::new();
    for ancestor in ancestors {
        match fs::symlink_metadata(ancestor) {
            Ok(_) if !missing => existing.push(ancestor),
            Ok(_) => return Err("目录结构在检查期间发生变化。".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                missing = true;
                missing_components.push(ancestor.to_path_buf());
            }
            Err(e) => return Err(format!("{}：{e}", ancestor.display())),
        }
    }
    if require_existing && missing {
        return Err("准备后的安装目录不存在。".into());
    }
    let mut guards = Vec::new();
    for (index, ancestor) in existing.iter().enumerate() {
        let target = !missing && index + 1 == existing.len();
        let access = if cleanup && target { DELETE.0 } else { 0 };
        let (directory, guard) = inspect_entry(ancestor, access).map_err(|e| {
            format!(
                "{} {}：{e}",
                if target {
                    "现有安装目标"
                } else {
                    "安装路径祖先"
                },
                ancestor.display()
            )
        })?;
        guards.push(guard);
        if !directory {
            return Err(format!("{} 不是目录", ancestor.display()));
        }
    }
    if !missing {
        let mut pending = vec![PathBuf::from(path)];
        let mut count = 0usize;
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                count += 1;
                if count > 4096 {
                    return Err("安装树过大，拒绝检查未知目录。".into());
                }
                let access = if !cleanup {
                    0
                } else if entry.file_type().map_err(|e| e.to_string())?.is_file() {
                    // A loaded DLL can grant DELETE while denying writes.
                    DELETE.0 | FILE_WRITE_DATA.0
                } else {
                    DELETE.0
                };
                let (directory, guard) = inspect_entry(&entry.path(), access)
                    .map_err(|e| format!("{}：{e}", entry.path().display()))?;
                guards.push(guard);
                if directory {
                    pending.push(entry.path());
                }
            }
        }
    }
    Ok((guards, missing_components))
}

const USER_FILES: [&str; 4] = [
    "flower-settings.exe",
    "README.md",
    "LICENSE-MIT",
    "LICENSE-APACHE",
];

fn user_directory_guard(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .access_mode(0x80) // FILE_READ_ATTRIBUTES, no ACL/owner requirement
        .share_mode(1) // deny write and delete, including reparse mutation
        .custom_flags(0x0220_0000)
        .open(path)
        .map_err(|e| format!("{}：{e}", path.display()))?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !ordinary_user_directory(metadata.is_dir(), metadata.file_attributes()) {
        return Err(format!("{} 不是普通目录（不允许重解析点）", path.display()));
    }
    Ok(file)
}

fn ordinary_user_directory(is_directory: bool, attributes: u32) -> bool {
    is_directory && attributes & REPARSE_POINT == 0
}

fn user_path_guards(path: &Path, create: bool) -> Result<Vec<File>, String> {
    validate_local_path(path)?;
    let mut ancestors: Vec<_> = path.ancestors().collect();
    ancestors.reverse();
    let mut guards = Vec::new();
    let mut missing = false;
    for directory in ancestors {
        match fs::symlink_metadata(directory) {
            Ok(_) if missing => return Err("用户目录在检查期间发生变化。".into()),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !create {
                    missing = true;
                    continue;
                }
                // No create_dir_all and no adoption of ERROR_ALREADY_EXISTS.
                fs::create_dir(directory)
                    .map_err(|e| format!("无法以普通用户创建 {}：{e}", directory.display()))?;
            }
            Err(e) => return Err(e.to_string()),
        }
        guards.push(user_directory_guard(directory)?);
    }
    if !missing {
        for name in USER_FILES {
            match fs::symlink_metadata(path.join(name)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => return Err(format!("目标文件 {name} 已存在，拒绝覆盖。")),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
    Ok(guards)
}

/// Read-only syntax/volume/reparse checks, intentionally without machine ACL rules.
pub fn check_user_install_path(path: &Path) -> Result<(), String> {
    user_path_guards(path, false).map(|_| ())
}

fn require_non_elevated() -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| e.to_string())?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0;
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);
        result.map_err(|e| e.to_string())?;
        if elevation.TokenIsElevated != 0 {
            return Err(
                "用户文件部署拒绝提升令牌；请由原始普通用户运行，不会回退管理员写入。".into(),
            );
        }
    }
    Ok(())
}

/// Copy only fixed names beside this executable. Never overwrite or traverse
/// arbitrary payload entries. Cleanup uses owned handles, never a replaceable name.
pub fn install_user_files(path: &Path) -> Result<(), String> {
    require_non_elevated()?;
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    // current_exe may return the Win32 extended-length spelling. Normalize only
    // this OS-provided source; user-supplied extended/device paths stay rejected.
    let executable = match executable.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(dos_path) => PathBuf::from(dos_path),
        None => executable,
    };
    let source = executable.parent().ok_or("无法确定工具目录")?;
    // Also pin the trusted source tree for the duration of all reads.
    let (source_guards, _) = check_path(source, true)?;
    let target_guards = user_path_guards(path, true)?;
    let result = copy_fixed_user_files(source, path);
    drop(target_guards);
    drop(source_guards);
    result
}

// Private implementation, not a trust-bypassing CLI. The caller holds source
// and destination guards; production must first pass token and source checks.
fn copy_fixed_user_files(source: &Path, path: &Path) -> Result<(), String> {
    use windows::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let mut created: Vec<File> = Vec::new();
    let result = (|| {
        for name in USER_FILES {
            let mut input = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .custom_flags(0x0020_0000)
                .open(source.join(name))
                .map_err(|e| format!("无法读取系统副本 {name}：{e}"))?;
            let metadata = input.metadata().map_err(|e| e.to_string())?;
            if !metadata.is_file() || metadata.file_attributes() & REPARSE_POINT != 0 {
                return Err(format!("系统副本 {name} 不是普通文件"));
            }
            let output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .access_mode(0x4001_0000) // GENERIC_WRITE | DELETE for handle-only rollback
                .share_mode(0)
                .custom_flags(0x0020_0000)
                .open(path.join(name))
                .map_err(|e| format!("无法新建 {name}（拒绝覆盖/竞争）：{e}"))?;
            created.push(output);
            let output = created.last_mut().unwrap();
            std::io::copy(&mut input, output).map_err(|e| e.to_string())?;
            output.sync_all().map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() {
        for file in &created {
            let disposition = FILE_DISPOSITION_INFO {
                DeleteFile: true.into(),
            };
            // Owned exclusive handles remain open: cannot delete a competitor's file.
            let cleanup = unsafe {
                SetFileInformationByHandle(
                    HANDLE(file.as_raw_handle()),
                    FileDispositionInfo,
                    (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                    std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            };
            if let Err(error) = cleanup {
                eprintln!("本次创建文件清理失败，保留供用户检查：{error}");
            }
        }
    }
    drop(created);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Explicit opt-in keeps ordinary test runs from writing to a global temp
    /// directory. The runner must supply this Thread's scratch, never another
    /// session's directory. Each fixture exclusively owns one newly created child.
    struct UserCopyFixture {
        root: PathBuf,
        source: PathBuf,
        target: PathBuf,
    }

    impl UserCopyFixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            require_non_elevated()
                .expect("隔离复制测试必须非提升运行；提升令牌已被拒绝，未执行文件 I/O");
            let scratch = PathBuf::from(
                std::env::var_os("FLOWER_INSTALL_PATH_TEST_SCRATCH")
                    .expect("请显式指定本 Thread 的 scratch；没有全局临时目录回退"),
            );
            assert!(scratch.is_absolute(), "scratch 必须为绝对路径");
            assert_eq!(scratch.file_name(), Some(OsStr::new("scratch")));
            let root = scratch.join(format!(
                "user-copy-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            // No adoption, overwrite, or cleanup of a pre-existing test root.
            fs::create_dir(&root).expect("无法独占创建测试目录");
            let fixture = Self {
                source: root.join("source"),
                target: root.join("deep").join("nested").join("target"),
                root,
            };
            fs::create_dir(&fixture.source).unwrap();
            for (index, name) in USER_FILES.iter().enumerate() {
                // The .exe is inert data; nothing in these tests launches it.
                fs::write(
                    fixture.source.join(name),
                    format!("inert fixture {index}: {name}\r\n\0payload"),
                )
                .unwrap();
            }
            fixture
        }
    }

    impl Drop for UserCopyFixture {
        fn drop(&mut self) {
            // This newly created fixture contains only our regular directories
            // and inert files. Tests never create live junctions or symlinks.
            if let Err(error) = fs::remove_dir_all(&self.root) {
                eprintln!("保留本次测试目录 {}：{error}", self.root.display());
            }
        }
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_user_copy_creates_deep_target_with_matching_content_hashes() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let fixture = UserCopyFixture::new();
        let source_guard = user_directory_guard(&fixture.source).unwrap();
        let guards = user_path_guards(&fixture.target, true).unwrap();
        copy_fixed_user_files(&fixture.source, &fixture.target).unwrap();
        for name in USER_FILES {
            let original = fs::read(fixture.source.join(name)).unwrap();
            let copied = fs::read(fixture.target.join(name)).unwrap();
            // Hash equality is supplemented with exact bytes, not used as a
            // substitute for the production cryptographic payload verification.
            let hash = |bytes: &[u8]| {
                let mut hasher = DefaultHasher::new();
                bytes.hash(&mut hasher);
                hasher.finish()
            };
            assert_eq!(hash(&original), hash(&copied), "{name}");
            assert_eq!(original, copied, "{name}");
        }
        assert_eq!(fs::read_dir(&fixture.target).unwrap().count(), 4);
        drop(guards);
        drop(source_guard);
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_user_copy_existing_target_is_never_overwritten() {
        let fixture = UserCopyFixture::new();
        fs::create_dir_all(&fixture.target).unwrap();
        fs::write(fixture.target.join("README.md"), b"existing owner").unwrap();
        assert!(user_path_guards(&fixture.target, true).is_err());
        assert_eq!(
            fs::read(fixture.target.join("README.md")).unwrap(),
            b"existing owner"
        );
        assert!(!fixture.target.join(USER_FILES[0]).exists());
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_user_copy_later_missing_source_rolls_back_only_owned_files() {
        let fixture = UserCopyFixture::new();
        fs::remove_file(fixture.source.join(USER_FILES[2])).unwrap();
        fs::create_dir_all(fixture.target.join("unrelated")).unwrap();
        let unknown = fixture.target.join("unrelated").join("keep.txt");
        fs::write(&unknown, b"unknown data").unwrap();
        let source_guard = user_directory_guard(&fixture.source).unwrap();
        let guards = user_path_guards(&fixture.target, true).unwrap();
        let error = copy_fixed_user_files(&fixture.source, &fixture.target).unwrap_err();
        assert!(error.contains(USER_FILES[2]), "{error}");
        // The first two files were really created, copied and then removed via
        // their exclusive handles when opening the third source failed.
        for name in USER_FILES {
            assert!(!fixture.target.join(name).exists(), "{name}");
        }
        assert_eq!(fs::read(unknown).unwrap(), b"unknown data");
        drop(guards);
        drop(source_guard);
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_user_copy_create_new_rejects_file_racing_after_precheck() {
        let fixture = UserCopyFixture::new();
        let source_guard = user_directory_guard(&fixture.source).unwrap();
        let guards = user_path_guards(&fixture.target, true).unwrap();
        // Deterministic competitor between the real target precheck and copy.
        let raced = fixture.target.join(USER_FILES[1]);
        fs::write(&raced, b"competitor").unwrap();
        let error = copy_fixed_user_files(&fixture.source, &fixture.target).unwrap_err();
        assert!(error.contains("拒绝覆盖/竞争"), "{error}");
        assert!(!fixture.target.join(USER_FILES[0]).exists());
        assert_eq!(fs::read(raced).unwrap(), b"competitor");
        assert!(!fixture.target.join(USER_FILES[2]).exists());
        drop(guards);
        drop(source_guard);
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_user_copy_create_new_rejects_directory_racing_after_precheck() {
        let fixture = UserCopyFixture::new();
        let source_guard = user_directory_guard(&fixture.source).unwrap();
        let guards = user_path_guards(&fixture.target, true).unwrap();
        let raced = fixture.target.join(USER_FILES[1]);
        fs::create_dir(&raced).unwrap();
        fs::write(raced.join("keep.txt"), b"competitor directory").unwrap();
        assert!(copy_fixed_user_files(&fixture.source, &fixture.target).is_err());
        assert!(!fixture.target.join(USER_FILES[0]).exists());
        assert_eq!(
            fs::read(raced.join("keep.txt")).unwrap(),
            b"competitor directory"
        );
        drop(guards);
        drop(source_guard);
    }

    #[test]
    fn user_directory_reparse_attributes_are_rejected_without_creating_links() {
        assert!(ordinary_user_directory(true, 0x10));
        assert!(!ordinary_user_directory(true, 0x10 | REPARSE_POINT));
        assert!(!ordinary_user_directory(false, 0x20));
        assert!(!ordinary_user_directory(false, 0x20 | REPARSE_POINT));
    }

    #[test]
    fn user_files_are_fixed_and_never_include_machine_components() {
        assert_eq!(
            USER_FILES,
            [
                "flower-settings.exe",
                "README.md",
                "LICENSE-MIT",
                "LICENSE-APACHE",
            ]
        );
        assert!(!USER_FILES.contains(&"flower.dll"));
        assert!(!USER_FILES.contains(&"flower-register.exe"));
    }

    #[test]
    fn user_path_spelling_accepts_deep_paths_without_acl_assumptions() {
        assert!(validate_spelling(r"D:\software\Flower").is_ok());
        for invalid in [
            r"D:\",
            r"D:\software\..\Flower",
            r"D:\software\Flower.",
            r"\\server\Flower",
            r"D:\software\NUL",
            r"D:\software\file:stream",
        ] {
            assert!(validate_spelling(invalid).is_err(), "{invalid}");
        }
    }

    /// Owner SID plus every DACL ACE of one object, read through its own handle.
    /// Tests may request READ_CONTROL; the product never does after 0.5.22.
    fn sd_text(path: &Path) -> String {
        use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
        use windows::Win32::Security::{
            GetAce, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID,
        };
        unsafe {
            let file = OpenOptions::new()
                .access_mode(0x0002_0000) // READ_CONTROL, test-only
                .share_mode(3)
                .custom_flags(0x0220_0000)
                .open(path)
                .unwrap();
            let mut owner = PSID::default();
            let mut acl: *mut ACL = std::ptr::null_mut();
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            GetSecurityInfo(
                HANDLE(file.as_raw_handle()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                Some(&mut acl),
                None,
                Some(&mut descriptor),
            )
            .ok()
            .unwrap();
            let _allocation = LocalAllocation(descriptor.0);
            let mut text = format!("owner={}", sid_text(owner));
            if acl.is_null() {
                return text + " dacl=null";
            }
            for index in 0..(*acl).AceCount {
                let mut ace = std::ptr::null_mut();
                GetAce(acl, u32::from(index), &mut ace).unwrap();
                let header = std::slice::from_raw_parts(ace.cast::<u8>(), 4);
                let mask = u32::from_ne_bytes(
                    std::slice::from_raw_parts(ace.cast::<u8>().add(4), 4)
                        .try_into()
                        .unwrap(),
                );
                let sid = sid_text(PSID(ace.cast::<u8>().add(8).cast()));
                text.push_str(&format!(
                    " | ace{index} type={} flags={} mask={mask:#010x} {sid}",
                    header[0], header[1]
                ));
            }
            text
        }
    }

    fn sid_text(sid: windows::Win32::Security::PSID) -> String {
        use windows::core::PWSTR;
        use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
        use windows::Win32::Security::IsValidSid;
        unsafe {
            assert!(IsValidSid(sid).as_bool());
            let mut encoded = PWSTR::null();
            ConvertSidToStringSidW(sid, &mut encoded).unwrap();
            let _allocation = LocalAllocation(encoded.0.cast());
            encoded.to_string().unwrap()
        }
    }

    /// Explicit opt-in real filesystem fixtures for the 0.5.22 free-path
    /// contract. The runner supplies this Thread's scratch; there is no global
    /// temporary directory fallback. Each fixture owns one newly created child.
    struct InstallPathFixture {
        root: PathBuf,
    }

    impl InstallPathFixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            require_non_elevated()
                .expect("隔离安装路径测试必须非提升运行；提升令牌已在 I/O 前拒绝");
            let scratch = PathBuf::from(
                std::env::var_os("FLOWER_INSTALL_PATH_TEST_SCRATCH")
                    .expect("请显式指定本 Thread 的 scratch；没有全局临时目录回退"),
            );
            assert!(scratch.is_absolute(), "scratch 必须为绝对路径");
            assert_eq!(scratch.file_name(), Some(OsStr::new("scratch")));
            let root = scratch.join(format!(
                "install-path-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).expect("无法独占创建测试目录");
            Self { root }
        }

        fn target(&self) -> PathBuf {
            self.root.join("Flower")
        }
    }

    impl Drop for InstallPathFixture {
        fn drop(&mut self) {
            // Only this test's own tree: plain directories and inert files.
            if let Err(error) = fs::remove_dir_all(&self.root) {
                eprintln!("保留本次测试目录 {}：{error}", self.root.display());
            }
        }
    }

    #[test]
    fn install_directory_creation_descriptor_is_protected_and_inheritable() {
        use windows::Win32::Foundation::BOOL;
        use windows::Win32::Security::{
            GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
            GetSecurityDescriptorOwner, ACL, PSID, SE_DACL_PROTECTED,
        };
        unsafe {
            let input = wide(OsStr::new(INSTALL_DIRECTORY_SDDL));
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(input.as_ptr()),
                1,
                &mut descriptor,
                None,
            )
            .unwrap();
            let _memory = LocalAllocation(descriptor.0);
            let mut owner = PSID::default();
            let mut defaulted = BOOL::default();
            let mut present = BOOL::default();
            let mut acl: *mut ACL = std::ptr::null_mut();
            GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted).unwrap();
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted).unwrap();
            let mut control = 0u16;
            let mut revision = 0u32;
            GetSecurityDescriptorControl(descriptor, &mut control, &mut revision).unwrap();
            assert!(present.as_bool());
            assert_ne!(control & SE_DACL_PROTECTED.0, 0, "创建描述符必须禁止继承");
            assert_eq!(sid_text(owner), "S-1-5-32-544");
            assert_eq!((*acl).AceCount, 5);
            let mut packages = 0;
            for index in 0..5 {
                let mut ace = std::ptr::null_mut();
                GetAce(acl, index, &mut ace).unwrap();
                let header = std::slice::from_raw_parts(ace.cast::<u8>(), 4);
                assert_eq!(header[0], 0, "allow ACE");
                assert_eq!(header[1], 3, "object + container inheritance");
                let sid = sid_text(PSID(ace.cast::<u8>().add(8).cast()));
                if sid == "S-1-15-2-1" || sid == "S-1-15-2-2" {
                    packages += 1;
                }
            }
            // "AC" expands to S-1-15-2-1, and S-1-15-2-2 is granted explicitly.
            assert_eq!(packages, 2, "新建目录仍授予应用容器读/执行");
        }
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_check_accepts_user_owned_writable_root_without_app_package_ace() {
        let fixture = InstallPathFixture::new();
        let target = fixture.target();
        fs::create_dir(&target).unwrap();
        let before = sd_text(&target);
        let parent_before = sd_text(&fixture.root);
        // Created by this ordinary user: not SYSTEM/Administrators owned and
        // without any Windows app-container grant.
        assert!(!before.starts_with("owner=S-1-5-32-544"), "{before}");
        assert!(!before.starts_with("owner=S-1-5-18"), "{before}");
        assert!(!before.contains("S-1-15-2-1"), "{before}");
        assert!(!before.contains("S-1-15-2-2"), "{before}");
        check_install_path(&target).expect("用户自有、可修改、无应用包 ACE 的目录必须通过");
        assert_eq!(sd_text(&target), before, "check 不得改目标 ACL");
        assert_eq!(
            sd_text(&fixture.root),
            parent_before,
            "check 不得改祖先 ACL"
        );
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_check_rejects_existing_regular_file_and_still_allows_missing_root() {
        let fixture = InstallPathFixture::new();
        let target = fixture.target();
        fs::create_dir(&target).unwrap();
        let file = target.join("not-a-directory.txt");
        fs::write(&file, b"inert fixture").unwrap();
        let error = check_install_path(&file).unwrap_err();
        assert!(error.contains("不是目录"), "{error}");
        // A missing root is still inspected only up to its existing ancestors.
        assert!(check_install_path(&target.join("new").join("deeper")).is_ok());
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_prepare_leaves_existing_directory_security_untouched() {
        let fixture = InstallPathFixture::new();
        let target = fixture.target();
        fs::create_dir(&target).unwrap();
        let before = sd_text(&target);
        let parent_before = sd_text(&fixture.root);
        prepare_install_path(&target).expect("已存在的完整目录无需创建");
        assert_eq!(sd_text(&target), before, "prepare 不得改已有目录 ACL");
        assert_eq!(
            sd_text(&fixture.root),
            parent_before,
            "prepare 不得改祖先 ACL"
        );
    }

    #[test]
    #[ignore = "requires non-elevated token and explicit Thread scratch"]
    fn isolated_prepare_missing_component_fails_loudly_without_leftovers() {
        let fixture = InstallPathFixture::new();
        let target = fixture.target();
        // The creation descriptor names an Administrators owner, which an
        // ordinary token cannot set: the real failure must surface.
        let error = prepare_install_path(&target)
            .expect_err("非提升令牌不能把新目录 owner 设为管理员，必须如实失败");
        assert!(!error.is_empty());
        assert!(!target.exists(), "失败时不得留下半成品目录：{error}");
    }

    #[test]
    fn normalize_runtime_directory_accepts_normal_and_verbatim_native_paths() {
        for normal in [
            r"C:\Program Files\Flower",
            r"d:\软件 和 空格\Flower",
            r"D:\Flower",
        ] {
            let verbatim = format!(r"\\?\{normal}");
            for input in [normal, verbatim.as_str()] {
                let normalized = normalize_runtime_directory(Path::new(input)).unwrap();
                assert_eq!(normalized.as_os_str(), OsStr::new(normal));
            }
            // Runtime adaptation must not widen the installation CLI grammar.
            assert!(validate_spelling(&verbatim).is_err());
        }
        let boundary = format!("C:\\{}", "a".repeat(217));
        assert_eq!(boundary.len(), 220);
        assert!(normalize_runtime_directory(Path::new(&boundary)).is_ok());
        assert!(normalize_runtime_directory(Path::new(&format!(r"\\?\{boundary}"))).is_ok());
    }

    #[test]
    fn normalize_runtime_directory_rejects_unsupported_spellings() {
        for invalid in [
            r"\\server\share\Flower",
            r"\\?\UNC\server\share\Flower",
            r"\\.\C:\Flower",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\Flower",
            r"\\?\Volume{00112233-4455-6677-8899-aabbccddeeff}\Flower",
            r"C:\",
            r"C:Flower",
            r"Flower",
            r"\Flower",
            r"C:/Flower",
            r"\\?\1:\Flower",
            r"\\?\é:\Flower",
            r"\\?\C:/Flower",
            r"\\?\",
            r"\??\C:\Flower",
        ] {
            assert!(
                normalize_runtime_directory(Path::new(invalid)).is_err(),
                "{invalid}"
            );
        }
        for invalid in [
            r"C:\",
            r"C:Flower",
            r"C:\a\.\Flower",
            r"C:\a\..\Flower",
            r"C:\a.\Flower",
            r"C:\a \Flower",
            r"C:\a:stream",
            r"C:\CON.txt",
            r"C:\COM1",
            r"C:\LPT²",
            r"C:\\Flower",
            r"C:\Flower\",
            r"C:\a/b",
            r"C:\a*b",
            r#"C:\a"b"#,
            r"C:\a?b",
            r"C:\a<b",
            r"C:\a>b",
            r"C:\a|b",
            "C:\\a\0b",
            "C:\\a\nb",
            &format!("C:\\{}", "a".repeat(218)),
            &format!("C:\\{}", "字".repeat(73)),
        ] {
            for input in [invalid.to_owned(), format!(r"\\?\{invalid}")] {
                assert!(
                    normalize_runtime_directory(Path::new(&input)).is_err(),
                    "{input}"
                );
            }
        }
        use std::os::windows::ffi::OsStringExt;
        let non_unicode =
            std::ffi::OsString::from_wide(&[b'C' as u16, b':' as u16, b'\\' as u16, 0xd800]);
        assert!(normalize_runtime_directory(Path::new(&non_unicode)).is_err());
    }

    #[test]
    fn accepts_drive_paths_not_unsafe_windows_spellings() {
        for p in [
            r"C:\Program Files\Flower",
            r"D:\Software\Flower",
            r"D:\软件\Flower",
        ] {
            assert!(validate_spelling(p).is_ok(), "{p}");
        }
        for p in [
            r"D:\",
            r"D:Flower",
            r"\\server\share\Flower",
            r"\\?\D:\Flower",
            r"D:\a\..\Flower",
            r"D:\a.\Flower",
            r"D:\a \Flower",
            r"D:\a:ads",
            r"D:\CON.txt",
            r"D:\COM1",
            r"D:\LPT²",
            r"D:\\Flower",
            "D:\\a\0b",
            r"D:/Flower",
        ] {
            assert!(validate_spelling(p).is_err(), "{p}");
        }
    }
}
