//! Exact, current-installation ownership of the current user's Run value.
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Value {
    kind: u32,
    bytes: Vec<u8>,
}

trait RegistryStore {
    fn read(&self) -> Result<Option<Value>, String>;
    fn write(&self, value: &Value) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;
}

fn expected(path: &Path) -> Result<Value, String> {
    let path = path.to_str().ok_or("启动路径不是有效 Unicode。")?;
    if !Path::new(path).is_absolute() || path.contains(['"', '\0']) {
        return Err("启动路径必须是无引号的绝对路径。".into());
    }
    Ok(Value {
        kind: 1, // REG_SZ, including exactly one UTF-16 terminator.
        bytes: format!("\"{path}\" --startup-input-method")
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect(),
    })
}

/// Decodes the program a stored entry starts. Anything that is not exactly
/// `"<absolute path>" --startup-input-method` stored as REG_SZ is foreign and
/// stays untouched.
fn stored_path(value: &Value) -> Option<std::path::PathBuf> {
    if value.kind != 1 || value.bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = value
        .bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let (terminator, text) = units.split_last()?;
    if *terminator != 0 {
        return None;
    }
    let text = String::from_utf16(text).ok()?;
    let path = text
        .strip_suffix(" --startup-input-method")?
        .strip_prefix('"')?
        .strip_suffix('"')?;
    let path = std::path::PathBuf::from(path);
    path.is_absolute().then_some(path)
}

fn update(
    store: &impl RegistryStore,
    path: &Path,
    enable: bool,
    present: impl Fn(&Path) -> bool,
) -> Result<(), String> {
    let expected = expected(path)?;
    match store.read()? {
        Some(value) if value != expected => {
            // An entry whose program is gone belongs to an installation that no
            // longer exists (an uninstalled copy or a deleted version folder),
            // so it is not another owner: taking it over is what lets a fresh
            // install start with its own entry enabled. A live other
            // installation keeps its entry.
            if enable && stored_path(&value).is_some_and(|old| !present(&old)) {
                return store.write(&expected);
            }
            Err("Flower 自启动项不属于本次安装，已保留原值。".into())
        }
        Some(_) if !enable => store.delete(),
        None if enable => store.write(&expected),
        _ => Ok(()),
    }
}

fn migrate(store: &impl RegistryStore, previous: &Path, current: &Path) -> Result<(), String> {
    let versions = current
        .parent()
        .and_then(Path::parent)
        .ok_or("缺少安装目录")?;
    if versions.file_name() != Some("versions".as_ref())
        || previous.parent().and_then(Path::parent) != Some(versions)
        || previous.file_name() != Some("flower-settings.exe".as_ref())
        || previous == current
    {
        return Err("旧启动项与当前安装不匹配。".into());
    }
    let old = expected(previous)?;
    if store.read()?.as_ref() == Some(&old) {
        store.write(&expected(current)?)?;
    }
    Ok(())
}

#[cfg(windows)]
mod registry {
    use super::*;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::*;

    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    struct Store(HKEY);
    impl Drop for Store {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
    fn check(code: windows::Win32::Foundation::WIN32_ERROR) -> Result<(), String> {
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err("无法访问当前用户自启动项。".into())
        }
    }
    impl RegistryStore for Store {
        fn read(&self) -> Result<Option<Value>, String> {
            let mut kind = REG_VALUE_TYPE::default();
            let mut size = 0;
            unsafe {
                let result = RegQueryValueExW(
                    self.0,
                    w!("Flower"),
                    None,
                    Some(&mut kind),
                    None,
                    Some(&mut size),
                );
                if result == ERROR_FILE_NOT_FOUND {
                    return Ok(None);
                }
                check(result)?;
                if size > 65536 {
                    return Err("自启动项过长，已保留原值。".into());
                }
                let mut bytes = vec![0; size as usize];
                check(RegQueryValueExW(
                    self.0,
                    w!("Flower"),
                    None,
                    Some(&mut kind),
                    Some(bytes.as_mut_ptr()),
                    Some(&mut size),
                ))?;
                bytes.truncate(size as usize);
                Ok(Some(Value {
                    kind: kind.0,
                    bytes,
                }))
            }
        }
        fn write(&self, value: &Value) -> Result<(), String> {
            unsafe {
                check(RegSetValueExW(
                    self.0,
                    w!("Flower"),
                    0,
                    REG_VALUE_TYPE(value.kind),
                    Some(&value.bytes),
                ))
            }
        }
        fn delete(&self) -> Result<(), String> {
            unsafe { check(RegDeleteValueW(self.0, w!("Flower"))) }
        }
    }
    pub(super) fn set(path: &Path, enable: bool, previous: Option<&Path>) -> Result<(), String> {
        let mut key = HKEY::default();
        unsafe {
            let result = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                RUN,
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut key,
            );
            if result == ERROR_FILE_NOT_FOUND {
                if !enable {
                    return Ok(());
                }
                check(RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    RUN,
                    0,
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    None,
                    &mut key,
                    None,
                ))?;
            } else {
                check(result)?;
            }
        }
        let store = Store(key);
        if let Some(old) = previous {
            return migrate(&store, old, path);
        }
        update(&store, path, enable, Path::exists)
    }
}

/// Caller must reject elevation and obtain this path from the read-only installation gate.
#[cfg(windows)]
pub fn set(path: &Path, enable: bool) -> Result<(), String> {
    registry::set(path, enable, None)
}

#[cfg(windows)]
pub fn migrate_previous(previous: &Path, current: &Path) -> Result<(), String> {
    registry::set(current, false, Some(previous))
}

// The startup entry is a Windows Run value addressed by Windows absolute
// paths; the expectations below only hold on that platform.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    #[derive(Default)]
    struct Store {
        value: RefCell<Option<Value>>,
        writes: Cell<usize>,
    }
    impl RegistryStore for Store {
        fn read(&self) -> Result<Option<Value>, String> {
            Ok(self.value.borrow().clone())
        }
        fn write(&self, value: &Value) -> Result<(), String> {
            self.writes.set(self.writes.get() + 1);
            *self.value.borrow_mut() = Some(value.clone());
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            *self.value.borrow_mut() = None;
            Ok(())
        }
    }
    #[test]
    fn upgrade_migrates_only_the_exact_enabled_sibling() {
        let store = Store::default();
        let old = Path::new(r"D:\Flower\versions\0.6.0-123456789abc\flower-settings.exe");
        let new = Path::new(r"D:\Flower\versions\0.6.1-abc123456789\flower-settings.exe");
        let other = Path::new(r"D:\Elsewhere\versions\old\flower-settings.exe");
        migrate(&store, old, new).unwrap();
        assert!(store.read().unwrap().is_none());
        store.write(&expected(other).unwrap()).unwrap();
        assert!(migrate(&store, other, new).is_err());
        migrate(&store, old, new).unwrap();
        assert_eq!(store.read().unwrap(), Some(expected(other).unwrap()));
        store.write(&expected(old).unwrap()).unwrap();
        migrate(&store, old, new).unwrap();
        assert_eq!(store.read().unwrap(), Some(expected(new).unwrap()));
    }
    #[test]
    fn exact_ownership_and_idempotence() {
        let path = Path::new(r"C:\Program Files\Flower\versions\dynamic\flower-settings.exe");
        let value = expected(path).unwrap();
        assert_eq!(value.kind, 1);
        assert_eq!(value.bytes, "\"C:\\Program Files\\Flower\\versions\\dynamic\\flower-settings.exe\" --startup-input-method\0"
            .encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let store = Store::default();
        update(&store, path, false, |_| true).unwrap();
        update(&store, path, true, |_| true).unwrap();
        update(&store, path, true, |_| true).unwrap();
        assert_eq!(store.writes.get(), 1);
        update(&store, path, false, |_| true).unwrap();
        update(&store, path, false, |_| true).unwrap();
        assert!(store.read().unwrap().is_none());
        for conflict in [
            Value {
                kind: 2,
                ..value.clone()
            },
            Value {
                kind: 1,
                bytes: vec![0],
            },
            expected(Path::new(r"C:\Other\flower-settings.exe")).unwrap(),
            Value {
                kind: 1,
                bytes: value.bytes[..value.bytes.len() - 2].to_vec(),
            },
        ] {
            *store.value.borrow_mut() = Some(conflict.clone());
            assert!(update(&store, path, true, |_| true).is_err());
            assert!(update(&store, path, false, |_| true).is_err());
            assert_eq!(store.read().unwrap(), Some(conflict));
        }
    }

    #[test]
    fn a_dead_installation_entry_is_taken_over_but_a_live_one_is_kept() {
        let store = Store::default();
        let current = Path::new(r"D:\Software\新建文件夹\versions\0.6.14-abc\flower-settings.exe");
        let dead =
            Path::new(r"D:\Software\Flower\versions\0.6.14-e0be427da2cd\flower-settings.exe");
        let live = Path::new(r"D:\Other\versions\live\flower-settings.exe");
        let present = |candidate: &Path| candidate != dead;
        // A leftover entry whose program is gone is taken over when enabling.
        store.write(&expected(dead).unwrap()).unwrap();
        update(&store, current, true, present).unwrap();
        assert_eq!(store.read().unwrap(), Some(expected(current).unwrap()));
        // Another installation that still exists keeps its own entry.
        store.write(&expected(live).unwrap()).unwrap();
        assert!(update(&store, current, true, present).is_err());
        assert_eq!(store.read().unwrap(), Some(expected(live).unwrap()));
        // Switching off never deletes an entry this installation does not own.
        assert!(update(&store, current, false, present).is_err());
        assert_eq!(store.read().unwrap(), Some(expected(live).unwrap()));
        // A malformed value is foreign even when enabling.
        let malformed = Value {
            kind: 1,
            bytes: "not a startup entry\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
        };
        store.write(&malformed).unwrap();
        assert!(update(&store, current, true, |_| false).is_err());
        assert_eq!(store.read().unwrap(), Some(malformed));
    }
}
