//! Platform-specific host integration.

// windows-rs maps the LongPtr aliases to LONG on Win32.
#[cfg(all(windows, target_pointer_width = "32"))]
type WindowLong = i32;
#[cfg(all(windows, target_pointer_width = "64"))]
type WindowLong = isize;

mod candidate;
mod composition;
#[cfg(target_os = "windows")]
mod diagnostics;
mod popup;
#[cfg(windows)]
mod shared_appearance;
pub mod windows;

#[cfg(target_os = "windows")]
pub mod settings_ui;

#[cfg(target_os = "windows")]
pub mod writing_ui;

#[cfg(target_os = "windows")]
mod send_confirmation;

#[cfg(target_os = "windows")]
pub mod model_api_ui;
#[cfg(target_os = "windows")]
pub mod online_settings_ui;
#[cfg(target_os = "windows")]
pub mod polish_ui;

/// Special symbol table, grid layout and (on Windows) its picker panel.
pub mod symbol_ui;

#[cfg(target_os = "windows")]
pub mod registration;

#[cfg(target_os = "windows")]
pub mod install_path;

pub use candidate::{
    clamp_candidate_popup, position_candidate_popup, AcceptedCandidateAction, CandidatePopupAction,
    CandidatePopupError, CandidatePopupLayout, CandidatePopupModel, CandidatePopupSnapshot,
    PopupPoint, PopupRect, PopupSize,
};
pub use composition::{CompositionController, CompositionHost};
pub use windows::TEXT_SERVICE_DESCRIPTION;

/// Reports whether a native frontend was enabled at build time.
pub fn is_supported_platform() -> bool {
    cfg!(any(
        target_os = "windows",
        all(target_os = "linux", feature = "linux-ibus")
    ))
}

#[cfg(target_os = "windows")]
pub use windows::{DllCanUnloadNow, DllGetClassObject, FLOWER_TEXT_SERVICE_CLSID};

#[cfg(target_os = "windows")]
pub use popup::{CandidatePopupWindow, PopupError};

#[cfg(test)]
mod tests {
    #[test]
    fn reports_the_current_host_platform() {
        assert_eq!(
            super::is_supported_platform(),
            cfg!(target_os = "windows") || cfg!(all(target_os = "linux", feature = "linux-ibus"))
        );
    }
}
