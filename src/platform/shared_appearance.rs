//! SearchHost runs the TIP in an AppContainer. Keep its read-only appearance
//! projection separate from private settings, credentials and dictionary data.
use crate::settings::{Settings, Skin, Theme};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_REG_DWORD,
};

const KEY: PCWSTR = w!("Software\\Flower\\CandidateAppearanceV1");
const VALUE: PCWSTR = w!("Palette");

// Stable wire values independent of the display order in the settings window.
fn encode(theme: Theme, skin: Skin) -> u32 {
    let brightness = match theme {
        Theme::System => 0,
        Theme::Light => 1,
        Theme::Dark => 2,
    };
    let artwork = match skin {
        Skin::FirstLight => 0,
        Skin::BerryBunny => 1,
        Skin::BambooRain => 2,
        Skin::StarFerry => 3,
        Skin::ApricotLetter => 4,
        Skin::WavingCat => 5,
        Skin::SilverCat => 6,
    };
    brightness * 256 + artwork
}

fn decode(value: u32) -> Option<(Theme, Skin)> {
    let theme = [Theme::System, Theme::Light, Theme::Dark].get((value >> 8) as usize)?;
    let skin = [
        Skin::FirstLight,
        Skin::BerryBunny,
        Skin::BambooRain,
        Skin::StarFerry,
        Skin::ApricotLetter,
        Skin::WavingCat,
        Skin::SilverCat,
    ]
    .get((value & 255) as usize)?;
    Some((*theme, *skin))
}

pub(super) fn read() -> Option<(Theme, Skin)> {
    read_at(KEY)
}

fn read_at(path: PCWSTR) -> Option<(Theme, Skin)> {
    let mut value = 0u32;
    let mut size = 4;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            VALUE,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    if size != 4 {
        return None;
    }
    decode(value)
}

pub(super) fn publish(settings: &Settings) -> windows::core::Result<()> {
    write_at(KEY, encode(settings.theme, settings.skin))
}

fn write_at(path: PCWSTR, value: u32) -> windows::core::Result<()> {
    // Only the new leaf key gets this ACL. The owner and system can update it,
    // application packages can read. Never change an existing object's ACL.
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut key = HKEY::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;;KA;;;OW)(A;;KA;;;SY)(A;;KR;;;AC)"),
            1,
            &mut descriptor,
            None,
        )?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let result = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path,
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            Some(&attributes),
            &mut key,
            None,
        );
        let _ = LocalFree(HLOCAL(descriptor.0));
        result.ok()?;
        let written = RegSetValueExW(key, VALUE, 0, REG_DWORD, Some(&value.to_le_bytes()));
        let _ = RegCloseKey(key);
        written.ok()
    }
}

#[test]
fn appearance_projection_roundtrips_and_rejects_invalid_settings() {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::RegDeleteKeyW;
    let name = HSTRING::from(format!("Software\\FlowerAppearanceTest-{:?}", unsafe {
        windows::Win32::System::Com::CoCreateGuid().unwrap()
    }));
    let path = PCWSTR(name.as_ptr());
    assert_eq!(read_at(path), None);
    let result = std::panic::catch_unwind(|| {
        for (skin, _) in Skin::CHOICES {
            for theme in [Theme::System, Theme::Dark, Theme::Light] {
                write_at(path, encode(theme, skin)).unwrap();
                assert_eq!(read_at(path), Some((theme, skin)));
            }
        }
        assert_eq!(encode(Theme::System, Skin::WavingCat), 5);
        assert_eq!(encode(Theme::System, Skin::SilverCat), 6);
        for invalid in [7, 0x300, u32::MAX] {
            write_at(path, invalid).unwrap();
            assert_eq!(read_at(path), None);
        }
    });
    unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, path) }
        .ok()
        .unwrap();
    result.unwrap();
}
