//! 非激活式 Win32 候选弹窗外壳。
//!
//! Windows 实现使用与平台无关的 `CandidatePopupLayout` 同时绘制和命中候选。
//! 鼠标动作先排队，再由自定义窗口消息延迟派发；窗口本身不持有
//! `TextService`，也不运行自己的消息循环。

#[cfg(any(target_os = "windows", test))]
use crate::settings::Theme;

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PopupPalette {
    background: u32,
    text: u32,
    highlight: u32,
    highlight_text: u32,
}

#[cfg(any(target_os = "windows", test))]
const LIGHT_PALETTE: PopupPalette = PopupPalette {
    background: 0x00ff_ffff,
    text: 0x0018_1818,
    highlight: 0x00d7_7800,
    highlight_text: 0x00ff_ffff,
};

#[cfg(any(target_os = "windows", test))]
const DARK_PALETTE: PopupPalette = PopupPalette {
    background: 0x0020_2020,
    text: 0x00f2_f2f2,
    highlight: 0x0000_78d7,
    highlight_text: 0x00ff_ffff,
};

#[cfg(any(target_os = "windows", test))]
pub(crate) fn popup_palette(theme: Theme, system: PopupPalette) -> PopupPalette {
    match theme {
        Theme::System => system,
        Theme::Light => LIGHT_PALETTE,
        Theme::Dark => DARK_PALETTE,
    }
}

/// Convert a validated target-monitor measurement, never an old popup DPI.
#[cfg(any(target_os = "windows", test))]
fn target_candidate_width_budget(work_width: i32, target_dpi: u32) -> u32 {
    if work_width <= 0 || target_dpi == 0 {
        return 512;
    }
    let logical = (work_width as u64 * 96 / u64::from(target_dpi)).min(560);
    logical.saturating_sub(48).clamp(1, 512) as u32
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::rc::Rc;
    use std::sync::{Mutex, MutexGuard};

    use thiserror::Error;
    use windows::core::{Error as WindowsError, HRESULT, PCWSTR};
    use windows::Win32::Foundation::{
        GetLastError, SetLastError, COLORREF, ERROR_CLASS_ALREADY_EXISTS,
        ERROR_CLASS_DOES_NOT_EXIST, ERROR_SUCCESS, E_UNEXPECTED, HINSTANCE, HMODULE, HWND, LPARAM,
        LRESULT, RECT, SIZE, TRUE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CombineRgn, CreateFontW, CreateRectRgn, CreateRoundRectRgn, CreateSolidBrush,
        DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, GetMonitorInfoW, GetSysColor,
        GetTextExtentPoint32W, IntersectClipRect, InvalidateRect, MonitorFromRect,
        MonitorFromWindow, ReleaseDC, RestoreDC, SaveDC, SelectObject, SetBkMode,
        SetDIBitsToDevice, SetRectRgn, SetTextColor, SetViewportOrgEx, SetWindowRgn, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_HIGHLIGHT,
        COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, DEFAULT_CHARSET, DEFAULT_PITCH,
        DIB_RGB_COLORS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL,
        HBRUSH, HDC, HFONT, HGDIOBJ, HRGN, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        OUT_DEFAULT_PRECIS, PAINTSTRUCT, RGN_ERROR, RGN_OR, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::{
        GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    use windows::Win32::UI::Accessibility::NotifyWinEvent;
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, GetDpiForWindow, GetWindowDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindow,
        GetWindowLongPtrW, IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassExW,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, UnregisterClassW, CREATESTRUCTW, CS_HREDRAW,
        CS_VREDRAW, EVENT_OBJECT_IME_CHANGE, EVENT_OBJECT_IME_HIDE, EVENT_OBJECT_IME_SHOW,
        GWLP_HWNDPARENT, GWLP_USERDATA, GW_OWNER, HCURSOR, HMENU, HWND_NOTOPMOST, HWND_TOPMOST,
        IDC_ARROW, MA_NOACTIVATE, OBJID_CLIENT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
        SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_DPICHANGED, WM_ERASEBKGND,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
        WM_SYSCOLORCHANGE, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    use crate::ai::AiStatus;
    use crate::platform::candidate::{
        clamp_candidate_popup, position_candidate_popup, CandidatePopupAction,
        CandidatePopupLayout, PopupPoint, PopupRect, PopupSize,
    };
    use crate::platform::CandidatePopupSnapshot;
    use crate::settings::{Skin, Theme};

    use super::{popup_palette, target_candidate_width_budget, PopupPalette};

    const WAVING_CAT_BGRA: &[u8] = include_bytes!("../../assets/waving-cat.bgra");
    const SILVER_CAT_BGRA: &[u8] = include_bytes!("../../assets/silver-cat.bgra");
    /// Source pixel size of each embedded artwork. The waving cat's original
    /// 192x160 bitmap keeps every painted pixel; its two empty bottom rows are
    /// trimmed, so it is stored as 192x158 and its paw band reaches the
    /// asset's bottom edge. The silver cat is rendered from its vector original
    /// at twice the logical artwork it is drawn as, 384x192 for 192x96 logical.
    const WAVING_CAT_ART_SIZE: (i32, i32) = (192, 158);
    const SILVER_CAT_ART_SIZE: (i32, i32) = (384, 192);
    /// Row of each cat asset where the cat's body bottom edge sits. The rows
    /// below it are the paw band that presses into the candidate bar, so the
    /// body edge itself lands on the bar's top edge. The waving cat's band is
    /// the 14 rows 144..157 of its cropped asset, the silver cat's the 12 rows
    /// 180..191.
    const WAVING_CAT_BODY_BOTTOM: i32 = 144;
    const SILVER_CAT_BODY_BOTTOM: i32 = 180;
    /// Artwork coverage at which a pixel joins the window region. The region is
    /// a one bit mask, so a faint alpha edge would otherwise be cut off or shown
    /// as an opaque smudge; half coverage keeps the cat's shape and drops the
    /// fringe that is invisible against the desktop anyway.
    const CAT_REGION_ALPHA: u32 = 128;

    #[derive(Clone, Copy, Default)]
    struct Appearance {
        theme: Theme,
        skin: Skin,
    }

    impl Appearance {
        fn resolve(self) -> (Skin, PopupPalette) {
            use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
            use windows::Win32::UI::WindowsAndMessaging::{
                SystemParametersInfoW, SPI_GETHIGHCONTRAST,
            };
            let system = system_popup_palette();
            if self.skin == Skin::FirstLight {
                return (self.skin, popup_palette(self.theme, system));
            }
            let mut contrast = HIGHCONTRASTW {
                cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
                ..Default::default()
            };
            // SAFETY: Windows writes to this sized local structure only during the call.
            let result = unsafe {
                SystemParametersInfoW(
                    SPI_GETHIGHCONTRAST,
                    contrast.cbSize,
                    Some(std::ptr::addr_of_mut!(contrast).cast()),
                    Default::default(),
                )
            };
            if result.is_err() || contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
                return (Skin::FirstLight, system);
            }
            let dark = match self.theme {
                Theme::System => {
                    let bg = system.background;
                    (bg & 255) * 299 + ((bg >> 8) & 255) * 587 + ((bg >> 16) & 255) * 114 < 128000
                }
                Theme::Light => false,
                Theme::Dark => true,
            };
            (self.skin, skin_palette(self.skin, dark))
        }
    }

    // Keep the source colors in RGB order. Win32 COLORREF uses BGR.
    fn skin_palette(skin: Skin, dark: bool) -> PopupPalette {
        let [background, text, highlight, highlight_text]: [u32; 4] = match (skin, dark) {
            (Skin::FirstLight, _) => {
                return popup_palette(
                    if dark { Theme::Dark } else { Theme::Light },
                    system_popup_palette(),
                )
            }
            (Skin::BerryBunny, false) => [0xfff2f5, 0x542437, 0xba285b, 0xffffff],
            (Skin::BerryBunny, true) => [0x321e30, 0xffe2ed, 0xffa1c2, 0x46132c],
            (Skin::BambooRain, false) => [0xedf8f0, 0x153d35, 0x116557, 0xffffff],
            (Skin::BambooRain, true) => [0x102e2b, 0xe2f7ea, 0x85dfb6, 0x0b352d],
            (Skin::StarFerry, false) => [0xeff2ff, 0x222956, 0x494bb0, 0xffffff],
            (Skin::StarFerry, true) => [0x191e3d, 0xe3ebff, 0xb4bfff, 0x131d4d],
            (Skin::ApricotLetter, false) => [0xfff5df, 0x492c20, 0x9c4319, 0xfffbef],
            (Skin::ApricotLetter, true) => [0x38251e, 0xffebd4, 0xffbb79, 0x462418],
            (Skin::WavingCat, false) => [0xf7fbff, 0x294259, 0x396f95, 0xffffff],
            (Skin::WavingCat, true) => [0x18293b, 0xe2f1ff, 0xa3d6f5, 0x123452],
            // 银绒花影: pale lavender. The highlight is darker than the other
            // skins' so its white label keeps the 4.5 contrast ratio.
            (Skin::SilverCat, false) => [0xf4eefc, 0x3c2f5a, 0x7d5ed0, 0xffffff],
            (Skin::SilverCat, true) => [0x2b2440, 0xece7f6, 0xab8ce8, 0x221b33],
        }
        .map(|rgb: u32| rgb.swap_bytes() >> 8);
        PopupPalette {
            background,
            text,
            highlight,
            highlight_text,
        }
    }

    const POPUP_CLASS_NAME: PCWSTR = windows::core::w!("Flower.CandidatePopupWindow");
    const POPUP_WINDOW_NAME: PCWSTR = windows::core::w!("Flower candidates");
    const FONT_FACE: PCWSTR = windows::core::w!("Microsoft YaHei UI");

    const BASE_DPI: u32 = 96;
    const CORNER_DIAMETER: i32 = 10;
    const BOTTOM_MARGIN: i32 = 4;
    const WM_FLOWER_DISPATCH_ACTION: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
    #[cfg(test)]
    const WM_FLOWER_SETTINGS: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;
    const AI_IDLE_TIMER: usize = 0x4641;

    #[cfg(test)]
    std::thread_local! {
        // Only the HWND explicitly enrolled by this thread's test is observed.
        static MESSAGE_COUNTS: RefCell<(HWND, usize, usize, usize, usize)> =
            RefCell::new((HWND::default(), 0, 0, 0, 0));
    }

    /// Candidate viewport and a fixed, independently owned settings column.
    struct PopupLayout {
        cat_rise: i32,
        candidates: CandidatePopupLayout,
        size: PopupSize,
        lines: Vec<Vec<String>>,
        full_rows: Vec<PopupRect>,
        viewport: PopupRect,
        line_height: i32,
        scroll: i32,
        max_scroll: i32,
    }

    // UI-only annotations must not enter TSF strings, commits or learning.
    fn popup_label(index: usize, candidate: &crate::Candidate) -> String {
        let mut label = if index < 9 {
            format!("{}. {}", index + 1, candidate.display_text())
        } else {
            candidate.display_text().into_owned()
        };
        if candidate.is_completion() {
            label.push_str(" 〔补〕");
        }
        label
    }

    /// Height of the candidate bar itself, in device pixels: the top inset that
    /// also holds the artwork, one candidate line and the bottom margin.
    fn bar_height(dpi: u32) -> i32 {
        scaled(8, dpi) + scaled(30, dpi) + scaled(BOTTOM_MARGIN, dpi)
    }

    /// Rows reserved above the candidate bar for the skin artwork. The popup
    /// and the settings preview take this decision from the same place, so a
    /// preview can never reserve a band the popup would not paint: the artwork
    /// needs a popup wide enough for it and at least 32 logical pixels of rise,
    /// and never takes more than 60.
    fn popup_cat_rise(width: i32, height: i32, dpi: u32, skin: Skin) -> i32 {
        if !matches!(skin, Skin::WavingCat | Skin::SilverCat) || width < scaled(100, dpi) {
            return 0;
        }
        let rise = (height.max(1) - bar_height(dpi)).min(scaled(60, dpi));
        if rise >= scaled(32, dpi) {
            rise
        } else {
            0
        }
    }

    impl PopupLayout {
        fn settings_rect(size: PopupSize, dpi: u32, cat_rise: i32) -> Option<PopupRect> {
            let column = scaled(32, dpi);
            let edge = scaled(28, dpi);
            if size.width <= column || size.height - cat_rise < edge {
                return None;
            }
            let top = cat_rise + (size.height - cat_rise - edge) / 2;
            Some(PopupRect::new(
                size.width - edge,
                top,
                size.width,
                top + edge,
            ))
        }

        #[cfg(test)]
        fn new(
            snapshot: &CandidatePopupSnapshot,
            dpi: u32,
            bounds: PopupSize,
            status: Option<AiStatus>,
        ) -> Self {
            Self::for_paint_dc(snapshot, dpi, bounds, status, None, Skin::FirstLight)
        }

        fn new_with_skin(
            snapshot: &CandidatePopupSnapshot,
            dpi: u32,
            bounds: PopupSize,
            status: Option<AiStatus>,
            skin: Skin,
        ) -> Self {
            Self::for_paint_dc(snapshot, dpi, bounds, status, None, skin)
        }

        /// The layout the popup is sized *and* drawn with. Painting measures the
        /// real client rectangle, so the window has to be sized to a fixed point
        /// of this function: only then do the width gates (skin artwork, page
        /// column) take the same decision when the window is placed and when its
        /// pixels are composed. A single pass would decide them from the work
        /// area at show time and from the much narrower client area at paint
        /// time, which leaves a full-width blank band above a narrow candidate
        /// bar and drops the page column. Each pass can only switch a gate off
        /// or keep it, so this settles in a few rounds; the loop is bounded so a
        /// pathological input can never spin here.
        fn settled_with_skin(
            snapshot: &CandidatePopupSnapshot,
            dpi: u32,
            bounds: PopupSize,
            status: Option<AiStatus>,
            skin: Skin,
        ) -> Self {
            let mut bounds = PopupSize::new(bounds.width.max(1), bounds.height.max(1));
            let mut layout = Self::new_with_skin(snapshot, dpi, bounds, status, skin);
            for _ in 0..8 {
                if layout.size == bounds {
                    return layout;
                }
                bounds = PopupSize::new(layout.size.width.max(1), layout.size.height.max(1));
                layout = Self::new_with_skin(snapshot, dpi, bounds, status, skin);
            }
            layout
        }

        fn for_paint_dc(
            snapshot: &CandidatePopupSnapshot,
            dpi: u32,
            bounds: PopupSize,
            _status: Option<AiStatus>,
            paint_dc: Option<HDC>,
            skin: Skin,
        ) -> Self {
            let total_width = bounds.width.max(1);
            let cat_rise = popup_cat_rise(total_width, bounds.height, dpi, skin);
            let height = bounds.height.max(1).saturating_sub(cat_rise).max(1);
            let settings_width = scaled(32, dpi).min((total_width - 1).max(0));
            let page_width = if snapshot.page > 0
                && snapshot.page_count > 1
                && total_width >= scaled(240, dpi)
            {
                scaled(72, dpi)
            } else {
                0
            };
            let content_width = (total_width - settings_width - page_width).max(1);
            let mut candidates =
                CandidatePopupLayout::new(snapshot, dpi, PopupSize::new(content_width, height));
            let line_height = scaled(30, dpi).max(1);
            let padding = scaled(8, dpi); // Top margin also holds skin artwork.
            let bottom_margin = scaled(BOTTOM_MARGIN, dpi);
            let mut lines = Vec::new();
            // This DC is owned only for measurement, never used to capture pixels.
            let dc = MeasureDc::new();
            let font = dc.as_ref().and_then(|dc| PaintFont::new(dc.0, dpi));
            let measure = |text: &str| {
                if let Some(hdc) = paint_dc {
                    measured_width(hdc, text)
                } else {
                    font.as_ref()
                        .and_then(|_| measured_width(dc.as_ref()?.0, text))
                }
            };
            let labels: Vec<String> = snapshot
                .candidates
                .iter()
                .enumerate()
                .map(|(i, c)| popup_label(i, c))
                .collect();
            if paint_dc.is_some() || font.is_some() {
                let tail_padding = scaled(6, dpi);
                let gap = scaled(12, dpi);
                let natural = labels.iter().try_fold(padding * 2, |sum, text| {
                    measure(text).map(|w| {
                        sum.saturating_add(w)
                            .saturating_add(tail_padding)
                            .saturating_add(gap)
                    })
                });
                let width = natural
                    .map(|width| width.saturating_sub(if labels.is_empty() { 0 } else { gap }))
                    .unwrap_or(content_width)
                    .min(content_width)
                    .max(1);
                let available = (width - padding * 2 - scaled(6, dpi)).max(0);
                candidates.candidates.clear();
                let mut top = padding;
                let mut x = padding;
                let mut row_height = line_height;
                for label in &labels {
                    let wrapped = wrap_candidate_text(label, available, &measure);
                    let cell_width =
                        measure(label).unwrap_or(available).min(available) + tail_padding;
                    if x > padding && x.saturating_add(cell_width) > width - padding {
                        top = top.saturating_add(row_height);
                        x = padding;
                        row_height = line_height;
                    }
                    let bottom =
                        top.saturating_add(line_height.saturating_mul(wrapped.len() as i32));
                    candidates.candidates.push(PopupRect::new(
                        x,
                        top,
                        x.saturating_add(cell_width).min(width - padding).max(x),
                        bottom,
                    ));
                    row_height = row_height.max(bottom - top);
                    // The horizontal gap belongs to neither the highlight nor hit testing.
                    x = x.saturating_add(cell_width).saturating_add(gap);
                    lines.push(wrapped);
                }
                candidates.size = PopupSize::new(
                    width,
                    top.saturating_add(row_height)
                        .saturating_add(bottom_margin)
                        .min(height),
                );
            } else {
                // Font/measurement failure must not leave selectable unseen text.
                candidates.candidates.clear();
            }
            if lines.iter().any(Vec::is_empty) {
                // A font/width failure cannot authorize a partially rendered page.
                candidates.candidates.clear();
                lines.clear();
            }
            if candidates.size.height < padding + bottom_margin + line_height {
                candidates.candidates.clear();
                lines.clear();
            }
            let content_height = candidates.size.height.min(height);
            let size = PopupSize::new(
                candidates.size.width + settings_width + page_width,
                content_height.saturating_add(cat_rise),
            );
            // Never inherit the base layout's button on an undersized work area.
            candidates.settings_button = None;
            if settings_width >= scaled(32, dpi) {
                candidates.settings_button = Self::settings_rect(size, dpi, cat_rise);
            }
            let mut full_rows = candidates.candidates.clone();
            if cat_rise > 0 {
                for row in &mut full_rows {
                    row.top += cat_rise;
                    row.bottom += cat_rise;
                }
                candidates.candidates = full_rows.clone();
            }
            let viewport = PopupRect::new(
                0,
                (padding + cat_rise).min(size.height),
                candidates.size.width,
                (size.height - bottom_margin).max((padding + cat_rise).min(size.height)),
            );
            let max_scroll = full_rows
                .last()
                .map_or(0, |r| (r.bottom - viewport.bottom).max(0));
            let mut result = Self {
                cat_rise,
                candidates,
                size,
                lines,
                full_rows,
                viewport,
                line_height,
                scroll: 0,
                max_scroll,
            };
            let offset = snapshot
                .highlighted
                .and_then(|i| result.full_rows.get(i))
                .map_or(0, |r| {
                    if r.height() > viewport.height() {
                        r.top - viewport.top
                    } else {
                        (r.bottom - viewport.bottom).max(0)
                    }
                });
            result.set_scroll(offset);
            result
        }

        fn set_scroll(&mut self, offset: i32) {
            self.scroll = offset.clamp(0, self.max_scroll);
            self.candidates.candidates = self
                .full_rows
                .iter()
                .map(|r| {
                    PopupRect::new(
                        r.left,
                        (r.top - self.scroll).max(self.viewport.top),
                        r.right,
                        (r.bottom - self.scroll).min(self.viewport.bottom),
                    )
                })
                .collect();
        }
    }

    struct MeasureDc(HDC);
    impl MeasureDc {
        fn new() -> Option<Self> {
            // SAFETY: Screen DC is acquired without reading its contents.
            let dc = unsafe { GetDC(HWND::default()) };
            (!dc.is_invalid()).then_some(Self(dc))
        }
    }
    impl Drop for MeasureDc {
        fn drop(&mut self) {
            // SAFETY: Release exactly the DC acquired by GetDC.
            unsafe {
                ReleaseDC(HWND::default(), self.0);
            }
        }
    }

    fn wrap_candidate_text(
        text: &str,
        available: i32,
        measure: &impl Fn(&str) -> Option<i32>,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        for ch in text.chars() {
            if measure(&ch.to_string()).map_or(true, |w| w > available || w < 0) {
                return Vec::new();
            }
            let mut next = line.clone();
            next.push(ch);
            if !line.is_empty() && measure(&next).map_or(true, |w| w > available) {
                lines.push(std::mem::take(&mut line));
            }
            line.push(ch);
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines
    }

    /// Owns only the temporary built-in hidden window, never the real popup.
    struct HiddenDpiProbe(Option<HWND>);

    impl HiddenDpiProbe {
        fn destroy(&mut self) -> bool {
            match self.0.take() {
                // SAFETY: This guard exclusively owns the window on its creating thread.
                Some(hwnd) => unsafe { DestroyWindow(hwnd) }.is_ok(),
                None => true,
            }
        }
    }

    impl Drop for HiddenDpiProbe {
        fn drop(&mut self) {
            let _ = self.destroy();
        }
    }

    /// A failure while creating, updating, or destroying the candidate popup.
    #[derive(Debug, Error)]
    pub enum PopupError {
        /// No snapshot has been supplied for display.
        #[error("the candidate popup has no snapshot to display")]
        NoSnapshot,

        /// The window has already been destroyed.
        #[error("the candidate popup window has been destroyed")]
        Destroyed,

        /// A Win32 operation failed.
        #[error("candidate popup {operation} failed: {source}")]
        Win32 {
            /// The operation that failed.
            operation: &'static str,
            /// The Win32 or HRESULT error.
            #[source]
            source: WindowsError,
        },
    }

    impl PopupError {
        fn win32(operation: &'static str, source: WindowsError) -> Self {
            Self::Win32 { operation, source }
        }
    }

    fn state_busy_error() -> PopupError {
        PopupError::win32("state borrow", WindowsError::from_hresult(E_UNEXPECTED))
    }

    pub(crate) type PopupActionSink = Rc<dyn Fn(CandidatePopupAction) + 'static>;

    struct PresentedCandidates {
        snapshot: CandidatePopupSnapshot,
        dpi: u32,
        offset: Option<i32>,
        client: PopupRect,
        window: PopupRect,
        /// First client row of the opaque candidate bar. The window region keeps
        /// only the artwork above it, so every other row there belongs to the
        /// window below.
        #[allow(dead_code)]
        bar_top: i32,
        candidates: CandidatePopupLayout,
    }

    type AppearanceSource = fn() -> Option<(Theme, Skin)>;

    struct PopupState {
        presented: Option<PresentedCandidates>,
        /// Client size and painted composition of the frame whose shape is
        /// currently installed as this window's region, so an unchanged shape is
        /// never submitted to `SetWindowRgn` again.
        region_shape: Option<(i32, i32, FrameComposition)>,
        scroll_offset: Option<i32>,
        snapshot: Option<CandidatePopupSnapshot>,
        ai_status: Option<AiStatus>,
        last_caret: Option<PopupRect>,
        dpi: u32,
        appearance: Appearance,
        appearance_source: Option<AppearanceSource>,
        appearance_ticks: u8,
        pending_actions: VecDeque<CandidatePopupAction>,
        action_sink: Option<PopupActionSink>,
        settings_sink: Option<Rc<dyn Fn()>>,
        idle_sink: Option<Rc<dyn Fn()>>,
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum DetachOutcome {
        NotOwned,
        AlreadyDetached,
        Detached,
        Failed,
    }

    struct ClassRegistration {
        references: usize,
    }

    static CLASS_REGISTRATION: Mutex<ClassRegistration> =
        Mutex::new(ClassRegistration { references: 0 });

    struct ClassLease {
        instance: HINSTANCE,
        released: bool,
    }

    impl ClassLease {
        fn acquire(instance: HINSTANCE, cursor: HCURSOR) -> Result<Self, PopupError> {
            let mut registration = lock_class_registration();
            if registration.references == 0 {
                let window_class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(popup_window_proc),
                    hInstance: instance,
                    hCursor: cursor,
                    lpszClassName: POPUP_CLASS_NAME,
                    ..Default::default()
                };

                // SAFETY: `window_class` is fully initialized with the DLL
                // instance that owns `popup_window_proc`, and it remains alive
                // for the registration call. This is a class-only operation;
                // no window creation or destruction happens under the lock.
                let atom = unsafe { RegisterClassExW(&window_class) };
                if atom == 0 {
                    let error = WindowsError::from_win32();
                    let already_exists =
                        error.code() == HRESULT::from_win32(ERROR_CLASS_ALREADY_EXISTS.0);
                    if !already_exists {
                        return Err(PopupError::win32("class registration", error));
                    }
                }
            }

            registration.references = registration.references.saturating_add(1);
            Ok(Self {
                instance,
                released: false,
            })
        }

        fn release(&mut self) -> Result<(), WindowsError> {
            if self.released {
                return Ok(());
            }
            self.released = true;

            let mut registration = lock_class_registration();
            registration.references = registration.references.saturating_sub(1);
            if registration.references != 0 {
                return Ok(());
            }

            // SAFETY: The class name and module instance identify the class
            // registered by `acquire`. This call does not create or destroy a
            // window, so it cannot re-enter popup window creation/destruction.
            match unsafe { UnregisterClassW(POPUP_CLASS_NAME, self.instance) } {
                Ok(()) => Ok(()),
                Err(error) => {
                    let code = error.code();
                    if code == HRESULT::from_win32(ERROR_CLASS_DOES_NOT_EXIST.0) {
                        Ok(())
                    } else {
                        // The class (and its function pointer into this DLL)
                        // cannot be confirmed unloaded. Pin this module until
                        // process exit rather than letting DllCanUnloadNow
                        // unload code that may still be referenced.
                        pin_popup_module()?;
                        Err(error)
                    }
                }
            }
        }
    }

    impl Drop for ClassLease {
        fn drop(&mut self) {
            let _ = self.release();
        }
    }

    fn lock_class_registration() -> MutexGuard<'static, ClassRegistration> {
        match CLASS_REGISTRATION.lock() {
            Ok(registration) => registration,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn module_handle(flags: u32) -> Result<HMODULE, WindowsError> {
        let window_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            popup_window_proc;
        let function_address = (window_proc as *const ()).cast::<u16>();
        let mut module = HMODULE::default();

        // SAFETY: `function_address` points into this DLL, and the caller
        // chooses whether the returned module handle is reference-counted,
        // unchanged, or permanently pinned.
        unsafe { GetModuleHandleExW(flags, PCWSTR::from_raw(function_address), &mut module) }?;

        Ok(module)
    }

    fn popup_module_instance() -> Result<HINSTANCE, PopupError> {
        module_handle(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        )
        .map(HINSTANCE::from)
        .map_err(|error| PopupError::win32("module lookup", error))
    }

    fn pin_popup_module() -> Result<(), WindowsError> {
        module_handle(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN)
            .map(|_| ())
    }

    /// A hidden, non-activating Win32 popup that renders candidate snapshots.
    ///
    /// The window belongs to the thread that creates it. Callers must keep
    /// dispatching messages on that thread for the window to repaint and react
    /// to DPI changes.
    pub struct CandidatePopupWindow {
        hwnd: HWND,
        state: Option<Box<RefCell<PopupState>>>,
        class_lease: Option<ClassLease>,
        fallback_topmost: Cell<bool>,
        fallback_owner: Cell<HWND>,
    }

    impl CandidatePopupWindow {
        /// Registers the popup class and creates a hidden popup window.
        pub fn new() -> Result<Self, PopupError> {
            let instance = popup_module_instance()?;

            // SAFETY: A null instance requests the shared system arrow cursor,
            // and IDC_ARROW is a valid system cursor identifier.
            let cursor = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }
                .map_err(|error| PopupError::win32("cursor load", error))?;

            let class_lease = ClassLease::acquire(instance, cursor)?;

            let state = Box::new(RefCell::new(PopupState {
                presented: None,
                region_shape: None,
                scroll_offset: None,
                snapshot: None,
                ai_status: None,
                last_caret: None,
                dpi: BASE_DPI,
                appearance: Appearance::default(),
                appearance_source: None,
                appearance_ticks: 0,
                pending_actions: VecDeque::new(),
                action_sink: None,
                settings_sink: None,
                idle_sink: None,
            }));
            let hwnd = Self::create_hwnd(instance, &state, HWND::default())?;
            Ok(Self {
                hwnd,
                state: Some(state),
                class_lease: Some(class_lease),
                fallback_topmost: Cell::new(false),
                fallback_owner: Cell::new(HWND::default()),
            })
        }

        fn create_hwnd(
            instance: HINSTANCE,
            state: &RefCell<PopupState>,
            owner: HWND,
        ) -> Result<HWND, PopupError> {
            let state_pointer = (state as *const RefCell<PopupState>).cast::<c_void>();

            // SAFETY: The class is registered, the optional create parameter is
            // a live pointer to `state`, and the window remains hidden until
            // `show_at` is called. `state` is retained by this struct for the
            // window's entire lifetime.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    POPUP_CLASS_NAME,
                    POPUP_WINDOW_NAME,
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    owner,
                    HMENU::default(),
                    instance,
                    Some(state_pointer),
                )
            }
            .map_err(|error| PopupError::win32("window creation", error))?;
            // An ordinary, non-layered window: its frame is painted with GDI
            // into the window DC and cut to shape by a window region, so nothing
            // depends on a desktop honouring per-pixel alpha.
            Ok(hwnd)
        }

        /// Selects the candidate colors used by subsequent repaints.
        ///
        /// `Theme::System` samples current system window, text, and highlight
        /// colors at paint time. It follows system color settings, including
        /// high-contrast values, rather than inferring an app dark mode from
        /// registry settings.
        pub fn set_theme(&mut self, theme: Theme) -> Result<(), PopupError> {
            self.set_appearance(theme, Skin::FirstLight)
        }

        pub(crate) fn follow_appearance(&self, source: fn() -> Option<(Theme, Skin)>) {
            if let Some(state) = self.state.as_deref() {
                state.borrow_mut().appearance_source = Some(source);
            }
        }

        pub fn set_appearance(&mut self, theme: Theme, skin: Skin) -> Result<(), PopupError> {
            self.ensure_alive()?;
            {
                let mut state = self
                    .state
                    .as_deref()
                    .ok_or(PopupError::Destroyed)?
                    .try_borrow_mut()
                    .map_err(|_| state_busy_error())?;
                state.appearance = Appearance { theme, skin };
            }

            // SAFETY: The window is live and the null rectangle invalidates the
            // complete client area for the new colors.
            if !unsafe { InvalidateRect(self.hwnd, None, TRUE) }.as_bool() {
                return Err(PopupError::win32(
                    "theme redraw invalidation",
                    WindowsError::from_win32(),
                ));
            }
            Ok(())
        }

        /// Compatibility notification only: AI diagnostics have no popup UI.
        pub(crate) fn set_ai_status(&mut self, status: AiStatus) -> Result<(), PopupError> {
            self.ensure_alive()?;
            {
                let mut state = self
                    .state
                    .as_deref()
                    .ok_or(PopupError::Destroyed)?
                    .try_borrow_mut()
                    .map_err(|_| state_busy_error())?;
                state.ai_status = Some(status);
            }
            Ok(())
        }

        /// 设置入口独立于候选选择，回调不得强持有窗口。
        pub(crate) fn set_settings_action_sink(
            &mut self,
            sink: Option<Rc<dyn Fn()>>,
        ) -> Result<(), PopupError> {
            self.ensure_alive()?;
            let mut state = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow_mut()
                .map_err(|_| state_busy_error())?;
            state.settings_sink = sink;
            Ok(())
        }

        /// 注册或解除鼠标动作回调。
        ///
        /// 回调只接收纯数据动作。窗口销毁、隐藏和失焦都会清除尚未派发的动作；
        /// 回调对象不得反向强持有窗口或其线程局部存储。
        pub(crate) fn set_action_sink(
            &mut self,
            sink: Option<PopupActionSink>,
        ) -> Result<(), PopupError> {
            self.ensure_alive()?;
            let mut state = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow_mut()
                .map_err(|_| state_busy_error())?;
            state.action_sink = sink;
            if state.action_sink.is_none() {
                state.pending_actions.clear();
            }
            Ok(())
        }

        /// 取消已经排队但尚未派发的鼠标动作。
        pub(crate) fn cancel_pending_actions(&mut self) {
            let Some(state) = self.state.as_deref() else {
                return;
            };
            if let Ok(mut state) = state.try_borrow_mut() {
                state.pending_actions.clear();
            }
        }

        /// Owner-thread polling hook. The callback may request asynchronous TSF
        /// reads, but must never edit a host document from the window procedure.
        pub(crate) fn set_idle_sink(
            &mut self,
            sink: Option<Rc<dyn Fn()>>,
        ) -> Result<(), PopupError> {
            self.ensure_alive()?;
            let enabled = sink.is_some();
            let state = self.state.as_deref().ok_or(PopupError::Destroyed)?;
            state
                .try_borrow_mut()
                .map_err(|_| state_busy_error())?
                .idle_sink = sink;
            unsafe {
                if enabled {
                    if windows::Win32::UI::WindowsAndMessaging::SetTimer(
                        self.hwnd,
                        AI_IDLE_TIMER,
                        50,
                        None,
                    ) == 0
                    {
                        state
                            .try_borrow_mut()
                            .map_err(|_| state_busy_error())?
                            .idle_sink = None;
                        return Err(PopupError::win32("AI timer", WindowsError::from_win32()));
                    }
                } else {
                    let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(
                        self.hwnd,
                        AI_IDLE_TIMER,
                    );
                }
            }
            Ok(())
        }

        /// 替换绘制快照，并按当前 DPI 设置自然尺寸。
        pub fn update(&mut self, snapshot: &CandidatePopupSnapshot) -> Result<(), PopupError> {
            self.update_snapshot(snapshot)?;
            self.ensure_alive()?;

            // SAFETY: `self.hwnd` is a live popup window owned by this struct,
            // and the call has no pointer arguments.
            let dpi = unsafe { GetDpiForWindow(self.hwnd) };
            let dpi = if dpi == 0 { BASE_DPI } else { dpi };
            let status = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow()
                .map_err(|_| state_busy_error())?
                .ai_status;
            let skin = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow()
                .map_err(|_| state_busy_error())?
                .appearance
                .skin;
            // SAFETY: The window is live. Resizing does not activate it, and a
            // null insert-after handle is ignored because SWP_NOZORDER is set.
            if !self.is_visible() {
                // The hidden window already gets the size it will be shown at:
                // the settled fixed point, so a narrow popup is not briefly
                // sized for a rise it will never reserve.
                let natural = PopupLayout::settled_with_skin(
                    snapshot,
                    dpi,
                    PopupSize::new(i32::MAX, i32::MAX),
                    status,
                    skin,
                )
                .size;
                // Hidden creation can use the natural size. A visible refresh is
                // resized only by show_at's work-area-bounded placement below.
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        HWND::default(),
                        0,
                        0,
                        natural.width,
                        natural.height,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                }
                .map_err(|error| PopupError::win32("resize", error))?;
            }

            {
                let mut state = self
                    .state
                    .as_deref()
                    .ok_or(PopupError::Destroyed)?
                    .try_borrow_mut()
                    .map_err(|_| state_busy_error())?;
                state.dpi = dpi;
            }

            // A visible refresh must retain its caret anchor and screen clamp.
            let caret = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow()
                .map_err(|_| state_busy_error())?
                .last_caret;
            if self.is_visible() {
                if let Some(caret) = caret {
                    return self.show_at(caret);
                }
            }

            // SAFETY: The window is live and the null rectangle invalidates the
            // complete client area.
            let invalidated = unsafe { InvalidateRect(self.hwnd, None, TRUE) };
            if !invalidated.as_bool() {
                return Err(PopupError::win32(
                    "redraw invalidation",
                    WindowsError::from_win32(),
                ));
            }

            Ok(())
        }

        /// Replaces model state without changing visibility or native geometry.
        pub fn update_snapshot(
            &mut self,
            snapshot: &CandidatePopupSnapshot,
        ) -> Result<(), PopupError> {
            if !self.window_is_owned() {
                // Windows destroys owned popups when their owner is destroyed.
                // The Rust state remains ours; rebuild only the native HWND.
                let state = self.state.as_deref().ok_or(PopupError::Destroyed)?;
                let idle = {
                    let mut state = state.try_borrow_mut().map_err(|_| state_busy_error())?;
                    state.last_caret = None;
                    // A new HWND starts with no region at all.
                    state.region_shape = None;
                    state.idle_sink.clone()
                };
                self.hwnd = Self::create_hwnd(popup_module_instance()?, state, HWND::default())?;
                if idle.is_some() {
                    self.set_idle_sink(idle)?;
                }
            }
            let mut state = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow_mut()
                .map_err(|_| state_busy_error())?;
            if state.snapshot.as_ref() != Some(snapshot) {
                state.scroll_offset = None;
            }
            state.snapshot = Some(snapshot.clone());
            state.presented = None;
            state.pending_actions.clear();
            Ok(())
        }

        /// 查询插入符目标显示器的逻辑内容宽预算。
        /// 跨屏时短暂创建独立隐藏探针；不移动弹窗、不更改宿主或线程 DPI。
        /// 仅供成功编辑后的发布路径使用，不用于按键试探。失败保留默认预算。
        pub fn candidate_width_budget(&self, caret: PopupRect) -> Result<u32, PopupError> {
            self.ensure_alive()?;
            let native = windows_rect(caret);
            // SAFETY: The rectangle is valid storage and neither query mutates windows.
            let target = unsafe { MonitorFromRect(&native, MONITOR_DEFAULTTONEAREST) };
            if target.is_invalid() {
                return Ok(544);
            }
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: The monitor is valid and the output structure has its required size.
            if !unsafe { GetMonitorInfoW(target, &mut info) }.as_bool() {
                return Ok(544);
            }
            // SAFETY: `self.hwnd` is live. Only a same-monitor popup supplies target DPI.
            let dpi = if unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) } == target
            {
                unsafe { GetDpiForWindow(self.hwnd) }
            } else {
                // Built-in STATIC needs no custom class or callback. No WS_VISIBLE,
                // owner, parent, focus API, or awareness mutation is involved.
                let probe = unsafe {
                    CreateWindowExW(
                        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                        windows::core::w!("STATIC"),
                        PCWSTR::null(),
                        WS_POPUP,
                        caret.left,
                        caret.top,
                        1,
                        1,
                        HWND::default(),
                        HMENU::default(),
                        HINSTANCE::default(),
                        None,
                    )
                };
                let Ok(probe) = probe else {
                    return Ok(544);
                };
                let mut guard = HiddenDpiProbe(Some(probe));
                // SAFETY: Both windows are live. The guard destroys the probe on
                // every return path, including monitor/context validation failure.
                let valid = unsafe {
                    let probe_context = GetWindowDpiAwarenessContext(probe);
                    let popup_context = GetWindowDpiAwarenessContext(self.hwnd);
                    MonitorFromWindow(probe, MONITOR_DEFAULTTONEAREST) == target
                        && !probe_context.0.is_null()
                        && !popup_context.0.is_null()
                        && AreDpiAwarenessContextsEqual(probe_context, popup_context).as_bool()
                };
                if !valid {
                    return Ok(544);
                }
                let dpi = unsafe { GetDpiForWindow(probe) };
                if !guard.destroy() {
                    return Ok(544);
                }
                dpi
            };
            Ok(target_candidate_width_budget(
                rect_from_windows(info.rcWork).width(),
                dpi,
            ))
        }

        /// 根据插入符位置选择显示器，重算目标 DPI 布局后再显示。
        ///
        /// 弹窗不调用前台或焦点 API。跨显示器时先把隐藏窗口移动到目标显示器，
        /// 让 `GetDpiForWindow` 返回目标 DPI，再按工作区限制尺寸。
        pub fn show_at(&self, caret: PopupRect) -> Result<(), PopupError> {
            let result = self.show_at_inner(caret);
            use crate::platform::diagnostics::{record, Stage};
            record(
                Stage::PopupShow,
                match &result {
                    Ok(()) => windows::Win32::Foundation::S_OK,
                    Err(PopupError::Win32 { source, .. }) => source.code(),
                    Err(_) => E_UNEXPECTED,
                },
            );
            record(
                Stage::PopupVisible,
                if self.is_visible() {
                    windows::Win32::Foundation::S_OK
                } else {
                    windows::Win32::Foundation::S_FALSE
                },
            );
            if result.is_err() {
                self.hide();
            }
            result
        }

        /// Associate the non-activating top-level popup with the text host.
        /// GWLP_HWNDPARENT sets an owner here; the popup never becomes a child.
        pub(crate) fn show_at_owned(
            &mut self,
            caret: PopupRect,
            owner: HWND,
        ) -> Result<(), PopupError> {
            if !self.is_visible() {
                if let Some(state) = self.state.as_deref() {
                    refresh_appearance(state, true);
                }
            }
            self.show_at_owned_with(caret, owner, bind_popup_owner, Self::recreate_owned)
        }

        fn show_at_owned_with(
            &mut self,
            caret: PopupRect,
            owner: HWND,
            bind: impl FnOnce(HWND, HWND) -> Result<(), PopupError>,
            recreate: impl FnOnce(&mut Self, HWND) -> Result<(), PopupError>,
        ) -> Result<(), PopupError> {
            use windows::Win32::System::Threading::GetCurrentThreadId;
            use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
            self.ensure_alive()?;
            unsafe {
                crate::platform::diagnostics::record(
                    crate::platform::diagnostics::Stage::PopupOwner,
                    if owner.0.is_null() {
                        windows::Win32::Foundation::S_FALSE
                    } else {
                        windows::Win32::Foundation::S_OK
                    },
                );
                if !owner.0.is_null()
                    && (owner == self.hwnd
                        || GetWindowThreadProcessId(owner, None) != GetCurrentThreadId())
                {
                    self.hide();
                    return Err(PopupError::win32(
                        "invalid text window owner",
                        WindowsError::from_hresult(E_UNEXPECTED),
                    ));
                }
                if (self.fallback_topmost.get() && self.fallback_owner.get() != owner)
                    || (!self.fallback_topmost.get()
                        && GetWindow(self.hwnd, GW_OWNER).unwrap_or_default() != owner)
                {
                    self.hide();
                    let bound = bind(self.hwnd, owner);
                    crate::platform::diagnostics::record(
                        crate::platform::diagnostics::Stage::PopupBind,
                        match &bound {
                            Ok(()) => windows::Win32::Foundation::S_OK,
                            Err(PopupError::Win32 { source, .. }) => source.code(),
                            Err(_) => E_UNEXPECTED,
                        },
                    );
                    let recreated = if bound.is_err() && !owner.0.is_null() {
                        let result = recreate(self, owner);
                        crate::platform::diagnostics::record(
                            crate::platform::diagnostics::Stage::PopupOwnedCreate,
                            match &result {
                                Ok(()) => windows::Win32::Foundation::S_OK,
                                Err(PopupError::Win32 { source, .. }) => source.code(),
                                Err(_) => E_UNEXPECTED,
                            },
                        );
                        result.is_ok()
                    } else {
                        false
                    };
                    if bound.is_err() && !recreated {
                        // Some system surfaces reject classic owned windows.
                        // Detach before temporarily raising only our own popup.
                        bind_popup_owner(self.hwnd, HWND::default())?;
                        self.fallback_topmost.set(true);
                        self.fallback_owner.set(owner);
                        crate::platform::diagnostics::record(
                            crate::platform::diagnostics::Stage::PopupFallback,
                            windows::Win32::Foundation::S_OK,
                        );
                    } else {
                        self.fallback_topmost.set(false);
                        self.fallback_owner.set(HWND::default());
                    }
                }
            }
            self.show_at(caret)
        }

        fn recreate_owned(&mut self, owner: HWND) -> Result<(), PopupError> {
            self.ensure_alive()?;
            self.hide();
            let instance = popup_module_instance()?;
            let state = self.state.as_deref().ok_or(PopupError::Destroyed)?;
            let idle = {
                let mut state = state.try_borrow_mut().map_err(|_| state_busy_error())?;
                state.last_caret = None;
                // A new HWND starts with no region at all.
                state.region_shape = None;
                state.idle_sink.clone()
            };
            unsafe { DestroyWindow(self.hwnd) }
                .map_err(|e| PopupError::win32("replace window", e))?;
            self.hwnd = HWND::default();
            let created = Self::create_hwnd(instance, state, owner);
            let original_error = match created {
                Ok(hwnd) => {
                    self.hwnd = hwnd;
                    None
                }
                Err(error) => {
                    self.hwnd = Self::create_hwnd(instance, state, HWND::default())?;
                    Some(error)
                }
            };
            if idle.is_some() {
                self.set_idle_sink(idle)?;
            }
            if let Some(error) = original_error {
                return Err(error);
            }
            if unsafe { GetWindow(self.hwnd, GW_OWNER) }.unwrap_or_default() != owner {
                return Err(PopupError::win32(
                    "verify created window owner",
                    WindowsError::from_hresult(E_UNEXPECTED),
                ));
            }
            Ok(())
        }

        fn show_at_inner(&self, caret: PopupRect) -> Result<(), PopupError> {
            self.ensure_alive()?;
            let snapshot = self.snapshot().ok_or(PopupError::NoSnapshot)?;
            if snapshot.candidates.is_empty() {
                self.hide();
                return Ok(());
            }
            let status = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow()
                .map_err(|_| state_busy_error())?
                .ai_status;
            let skin = self
                .state
                .as_deref()
                .ok_or(PopupError::Destroyed)?
                .try_borrow()
                .map_err(|_| state_busy_error())?
                .appearance
                .skin;
            {
                let mut state = self
                    .state
                    .as_deref()
                    .ok_or(PopupError::Destroyed)?
                    .try_borrow_mut()
                    .map_err(|_| state_busy_error())?;
                state.pending_actions.clear();
                state.presented = None;
            }
            let native_caret = RECT {
                left: caret.left,
                top: caret.top,
                right: caret.right,
                bottom: caret.bottom,
            };

            // SAFETY: `native_caret` is live for the query. The nearest monitor
            // fallback covers caret rectangles outside a particular monitor.
            let monitor = unsafe { MonitorFromRect(&native_caret, MONITOR_DEFAULTTONEAREST) };
            if monitor.is_invalid() {
                return Err(PopupError::win32(
                    "monitor lookup",
                    WindowsError::from_win32(),
                ));
            }
            let mut monitor_info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: The monitor handle came from `MonitorFromRect`, and
            // `monitor_info` is a valid output structure with `cbSize` set.
            if !unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool() {
                return Err(PopupError::win32(
                    "monitor work area",
                    WindowsError::from_win32(),
                ));
            }
            let work_area = rect_from_windows(monitor_info.rcWork);
            let same_monitor =
                unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) == monitor };

            // Move while hidden with a temporary size that fits the selected
            // monitor. This guarantees that `GetDpiForWindow` observes the
            // target monitor rather than an adjacent monitor at the caret edge.
            if !same_monitor {
                self.hide();
                let temporary_layout = PopupLayout::settled_with_skin(
                    &snapshot,
                    BASE_DPI,
                    PopupSize::new(work_area.width(), work_area.height()),
                    status,
                    skin,
                );
                let temporary = position_candidate_popup(caret, temporary_layout.size, work_area)
                    .ok_or_else(|| {
                    PopupError::win32(
                        "temporary placement",
                        WindowsError::from_hresult(E_UNEXPECTED),
                    )
                })?;
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        HWND::default(),
                        temporary.left,
                        temporary.top,
                        temporary.width(),
                        temporary.height(),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                }
                .map_err(|error| PopupError::win32("target monitor move", error))?;
            }
            let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(BASE_DPI);
            // The window is sized to the fixed point of the paint measurement,
            // so the rows it reserves and the rows paint decides on are one and
            // the same decision for narrow and wide popups alike.
            let layout = PopupLayout::settled_with_skin(
                &snapshot,
                dpi,
                PopupSize::new(work_area.width(), work_area.height()),
                status,
                skin,
            );
            let placement =
                position_candidate_popup(caret, layout.size, work_area).ok_or_else(|| {
                    PopupError::win32("empty work area", WindowsError::from_hresult(E_UNEXPECTED))
                })?;

            {
                let state = self
                    .state
                    .as_deref()
                    .ok_or(PopupError::Destroyed)?
                    .try_borrow()
                    .map_err(|_| state_busy_error())?;
                if state.snapshot.as_ref() != Some(&snapshot) {
                    return Err(PopupError::NoSnapshot);
                }
            }
            {
                let mut state = self
                    .state
                    .as_deref()
                    .ok_or(PopupError::Destroyed)?
                    .try_borrow_mut()
                    .map_err(|_| state_busy_error())?;
                state.dpi = dpi;
                state.last_caret = Some(caret);
            }

            // SAFETY: The window is live. SWP_SHOWWINDOW shows it without
            // activation, and the placement is already clipped to the monitor
            // work area. No foreground or focus API is called.
            let mut current = RECT::default();
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut current)
            }
            .map_err(|error| PopupError::win32("window geometry", error))?;
            let was_visible = self.is_visible();
            let moved = rect_from_windows(current) != placement;
            // Give the window its shape before it appears, so it is never shown
            // as a full rectangle with a blank band above the candidate bar.
            let client = RECT {
                left: 0,
                top: 0,
                right: layout.size.width,
                bottom: layout.size.height,
            };
            if !apply_frame_region(self.hwnd, client, layout_composition(skin, dpi, &layout)) {
                return Err(PopupError::win32(
                    "window region",
                    WindowsError::from_hresult(E_UNEXPECTED),
                ));
            }
            if !was_visible || moved {
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        if self.fallback_topmost.get() {
                            HWND_TOPMOST
                        } else {
                            HWND::default()
                        },
                        placement.left,
                        placement.top,
                        layout.size.width,
                        layout.size.height,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    )
                }
                .map_err(|error| PopupError::win32("show", error))?;
                unsafe {
                    NotifyWinEvent(
                        if was_visible {
                            EVENT_OBJECT_IME_CHANGE
                        } else {
                            EVENT_OBJECT_IME_SHOW
                        },
                        self.hwnd,
                        OBJID_CLIENT.0,
                        0,
                    );
                }
            }

            // SAFETY: The window is live and the null rectangle invalidates the
            // complete client area after any cross-monitor DPI change.
            if !unsafe { InvalidateRect(self.hwnd, None, TRUE) }.as_bool() {
                return Err(PopupError::win32(
                    "show invalidation",
                    WindowsError::from_win32(),
                ));
            }

            // The TSF host may defer WM_PAINT for the duration of a key burst.
            // Update only our HWND, without pumping arbitrary host messages or
            // retaining a state borrow while the window procedure is reentered.
            if !unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(self.hwnd) }.as_bool() {
                return Err(PopupError::win32(
                    "first candidate paint",
                    WindowsError::from_win32(),
                ));
            }
            Ok(())
        }

        fn snapshot(&self) -> Option<CandidatePopupSnapshot> {
            let state = self.state.as_deref()?;
            let state = state.try_borrow().ok()?;
            state.snapshot.clone()
        }

        /// 隐藏窗口并取消仍在排队的点击。
        pub fn hide(&self) {
            let Some(state) = self.state.as_deref() else {
                return;
            };
            if let Ok(mut state) = state.try_borrow_mut() {
                state.pending_actions.clear();
                state.presented = None;
            }
            if self.window_is_owned() {
                let was_visible = self.is_visible();
                // Hide before notifying the shell; never demote an owned host.
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                if self.fallback_topmost.get() {
                    let _ = unsafe {
                        SetWindowPos(
                            self.hwnd,
                            HWND_NOTOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                        )
                    };
                }
                if was_visible {
                    unsafe {
                        NotifyWinEvent(EVENT_OBJECT_IME_HIDE, self.hwnd, OBJID_CLIENT.0, 0);
                    }
                }
            }
        }

        #[cfg(test)]
        pub(crate) fn has_rendered_candidates(&self) -> bool {
            self.state.as_ref().is_some_and(|state| {
                let state = state.borrow();
                state.presented.as_ref().is_some_and(|frame| {
                    state.snapshot.as_ref() == Some(&frame.snapshot)
                        && !frame.candidates.candidates.is_empty()
                })
            })
        }

        /// Reports whether the popup is currently visible.
        pub fn is_visible(&self) -> bool {
            if self.ensure_alive().is_err() {
                return false;
            }

            // SAFETY: The handle belongs to this popup; the query has no
            // pointer arguments and does not change window state.
            unsafe { IsWindowVisible(self.hwnd).as_bool() }
        }

        /// Destroys the native window while retaining the Rust-owned state.
        pub fn destroy(&mut self) -> Result<(), PopupError> {
            if self.hwnd.is_invalid() {
                self.state = None;
                return self.release_class_lease();
            }

            let hwnd = self.hwnd;
            let state_pointer = self.state_pointer();
            match unsafe { detach_popup_state(hwnd, state_pointer) } {
                DetachOutcome::NotOwned | DetachOutcome::AlreadyDetached => {
                    // The handle was already destroyed, detached, or recycled
                    // by an unrelated window. Never call destructive window
                    // APIs for it.
                    self.hwnd = HWND::default();
                    self.state = None;
                    self.release_class_lease()
                }
                DetachOutcome::Failed => Err(PopupError::win32(
                    "user data detach",
                    WindowsError::from_win32(),
                )),
                DetachOutcome::Detached => {
                    // SAFETY: Ownership was confirmed by `detach_popup_state`,
                    // which also cleared GWLP_USERDATA before this call.
                    let destroy_result = unsafe { DestroyWindow(hwnd) };
                    self.hwnd = HWND::default();
                    self.state = None;
                    let class_result = self.release_class_lease();
                    match destroy_result {
                        Ok(()) => class_result,
                        Err(error) => Err(PopupError::win32("destroy", error)),
                    }
                }
            }
        }

        fn ensure_alive(&self) -> Result<(), PopupError> {
            if self.window_is_owned() {
                Ok(())
            } else {
                Err(PopupError::Destroyed)
            }
        }

        fn window_is_owned(&self) -> bool {
            if self.hwnd.is_invalid() {
                return false;
            }
            let Some(state) = self.state.as_deref() else {
                return false;
            };
            let expected = state as *const RefCell<PopupState>;

            // SAFETY: This is a read-only identity check against the window's
            // user data. It avoids any destructive operation on a recycled
            // handle that no longer belongs to this object.
            let current = unsafe { popup_state_pointer(self.hwnd) } as *const RefCell<PopupState>;
            std::ptr::eq(current, expected)
        }

        fn state_pointer(&self) -> *const RefCell<PopupState> {
            self.state.as_deref().map_or(std::ptr::null(), |state| {
                state as *const RefCell<PopupState>
            })
        }

        fn release_class_lease(&mut self) -> Result<(), PopupError> {
            let Some(mut class_lease) = self.class_lease.take() else {
                return Ok(());
            };
            class_lease
                .release()
                .map_err(|error| PopupError::win32("class unregister", error))
        }
    }

    impl Drop for CandidatePopupWindow {
        fn drop(&mut self) {
            if !self.hwnd.is_invalid() {
                let hwnd = self.hwnd;
                let state_pointer = self.state_pointer();
                match unsafe { detach_popup_state(hwnd, state_pointer) } {
                    DetachOutcome::NotOwned | DetachOutcome::AlreadyDetached => {
                        self.state = None;
                    }
                    DetachOutcome::Failed => {
                        if let Some(state) = self.state.take() {
                            // The window may still reference this state, and
                            // the association could not be cleared. Leaking it
                            // is the only safe fallback.
                            std::mem::forget(state);
                        }
                    }
                    DetachOutcome::Detached => {
                        // SAFETY: Ownership was confirmed and the state pointer
                        // was cleared, so destroying the confirmed window
                        // cannot race a stale WndProc state pointer.
                        let _ = unsafe { DestroyWindow(hwnd) };
                        self.state = None;
                    }
                }
                self.hwnd = HWND::default();
            } else {
                self.state = None;
            }

            let _ = self.release_class_lease();
        }
    }

    fn bind_popup_owner(hwnd: HWND, owner: HWND) -> Result<(), PopupError> {
        unsafe {
            if GetWindow(hwnd, GW_OWNER).unwrap_or_default() == owner {
                return Ok(());
            }
            SetLastError(ERROR_SUCCESS);
            let previous = SetWindowLongPtrW(
                hwnd,
                GWLP_HWNDPARENT,
                owner.0 as crate::platform::WindowLong,
            );
            if previous == 0 && GetLastError() != ERROR_SUCCESS {
                return Err(PopupError::win32(
                    "bind text window owner",
                    WindowsError::from_win32(),
                ));
            }
            if GetWindow(hwnd, GW_OWNER).unwrap_or_default() != owner {
                return Err(PopupError::win32(
                    "verify text window owner",
                    WindowsError::from_hresult(E_UNEXPECTED),
                ));
            }
        }
        Ok(())
    }

    unsafe extern "system" fn popup_window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        #[cfg(test)]
        MESSAGE_COUNTS.with(|counts| {
            let mut counts = counts.borrow_mut();
            if counts.0 == hwnd {
                use windows::Win32::UI::WindowsAndMessaging::{
                    WM_SHOWWINDOW, WM_WINDOWPOSCHANGING,
                };
                match message {
                    WM_SHOWWINDOW => counts.1 += 1,
                    WM_WINDOWPOSCHANGING => {
                        // SetWindowRgn sends a separate notification with both
                        // NOMOVE and NOSIZE. Count it independently of placement.
                        use windows::Win32::UI::WindowsAndMessaging::WINDOWPOS;
                        let pos = unsafe { (lparam.0 as *const WINDOWPOS).as_ref() };
                        if pos.is_some_and(|p| p.flags.contains(SWP_NOMOVE | SWP_NOSIZE)) {
                            counts.4 += 1;
                        } else {
                            counts.2 += 1;
                        }
                    }
                    WM_PAINT => counts.3 += 1,
                    _ => {}
                }
            }
        });
        match catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: Windows invokes this procedure only for live windows of
            // the registered popup class. The raw state pointer is non-owning
            // and remains valid until the owning struct is dropped.
            unsafe { handle_popup_message(hwnd, message, wparam, lparam) }
        })) {
            Ok(result) => result,
            Err(_) => {
                // SAFETY: This fallback uses the same live window arguments.
                // Letting DefWindowProcW handle the message keeps panics from
                // unwinding across the Windows ABI.
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
    }

    unsafe fn handle_popup_message(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_NCCREATE => {
                if lparam.0 != 0 {
                    let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
                    // SAFETY: The creation parameter is the non-owning state
                    // pointer supplied by `CandidatePopupWindow::new`.
                    unsafe {
                        SetWindowLongPtrW(
                            hwnd,
                            GWLP_USERDATA,
                            create.lpCreateParams as crate::platform::WindowLong,
                        );
                    }
                }
                // SAFETY: Forward the live creation message to the default
                // procedure so window creation can complete normally.
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
            WM_LBUTTONDOWN => LRESULT(0),
            windows::Win32::UI::WindowsAndMessaging::WM_WINDOWPOSCHANGED => {
                // SetWindowRgn sends this notification too, and changing the
                // region changes neither rectangle, so the frame this window
                // painted may only be dropped when its geometry no longer holds.
                drop_stale_presented_frame(hwnd);
                // SAFETY: Forward our live window's position change.
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
            windows::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL => {
                let mut client = RECT::default();
                // SAFETY: Live window and writable rectangle.
                if unsafe { GetClientRect(hwnd, &mut client) }.is_ok() {
                    let data = unsafe { popup_state_pointer(hwnd).as_ref() }
                        .and_then(|s| s.try_borrow().ok())
                        .and_then(|s| {
                            s.snapshot.clone().map(|snapshot| {
                                (
                                    snapshot,
                                    s.dpi,
                                    s.ai_status,
                                    s.scroll_offset,
                                    s.appearance.skin,
                                )
                            })
                        });
                    if let Some((snapshot, dpi, status, offset, skin)) = data {
                        let mut layout = PopupLayout::new_with_skin(
                            &snapshot,
                            dpi,
                            PopupSize::new(client.right, client.bottom),
                            status,
                            skin,
                        );
                        if let Some(offset) = offset {
                            layout.set_scroll(offset);
                        }
                        let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
                        layout.set_scroll(
                            layout
                                .scroll
                                .saturating_sub(delta * layout.line_height / 120),
                        );
                        if let Some(state) = unsafe { popup_state_pointer(hwnd).as_ref() } {
                            if let Ok(mut state) = state.try_borrow_mut() {
                                state.scroll_offset = Some(layout.scroll);
                                state.presented = None;
                            }
                        }
                        // SAFETY: Invalidating our own nonactivating window only.
                        let _ = unsafe { InvalidateRect(hwnd, None, TRUE) };
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let point = point_from_lparam(lparam);
                if settings_at(hwnd, point) {
                    // The painted hit is authoritative. A TSF refresh can discard
                    // the frame before a posted message is delivered by WPS.
                    let sink = unsafe { popup_state_pointer(hwnd).as_ref() }
                        .and_then(|s| s.try_borrow().ok())
                        .and_then(|s| s.settings_sink.clone());
                    if let Some(sink) = sink {
                        sink(); // No popup borrow across reentrant host calls.
                    }
                } else if let Some(action) = popup_action_at(hwnd, point) {
                    let _ = queue_popup_action(hwnd, action);
                }
                LRESULT(0)
            }
            WM_FLOWER_DISPATCH_ACTION => {
                dispatch_one_popup_action(hwnd);
                LRESULT(0)
            }
            windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == AI_IDLE_TIMER => {
                if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                    if let Some(state) = unsafe { popup_state_pointer(hwnd).as_ref() } {
                        if refresh_appearance(state, false) {
                            let _ = unsafe { InvalidateRect(hwnd, None, false) };
                        }
                    }
                }
                let callback = unsafe { popup_state_pointer(hwnd).as_ref() }
                    .and_then(|state| state.try_borrow().ok())
                    .and_then(|state| state.idle_sink.clone());
                if let Some(callback) = callback {
                    callback();
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let render_data = popup_render_data(hwnd);
                paint_popup(hwnd, render_data.as_ref());
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            // Hit testing needs no special case: the window region is the
            // window's shape for the system as well, so a point outside the bar
            // and the cat silhouette belongs to the window underneath, in this
            // process or any other. Inside the region the default procedure
            // answers, and the painted frame decides what a click selects.
            WM_SYSCOLORCHANGE => {
                // System palettes are sampled during painting, so a system
                // color change only needs a repaint.
                // SAFETY: The window is live and the null rectangle invalidates
                // the complete client area.
                let _ = unsafe { InvalidateRect(hwnd, None, TRUE) };
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam.0 & 0xffff) as u32;
                let snapshot = {
                    // SAFETY: The user data slot is either null or points to
                    // the live RefCell retained by the owning Rust struct.
                    unsafe { popup_state_pointer(hwnd).as_ref() }.and_then(|state| {
                        if let Ok(mut state) = state.try_borrow_mut() {
                            state.dpi = new_dpi.max(1);
                            state.scroll_offset = None;
                            state.presented = None;
                            state
                                .snapshot
                                .clone()
                                .map(|snapshot| (snapshot, state.ai_status, state.appearance.skin))
                        } else {
                            None
                        }
                    })
                };

                if lparam.0 != 0 {
                    // SAFETY: WM_DPICHANGED supplies a pointer to a RECT that is
                    // valid for the duration of this message.
                    let suggested = unsafe { *(lparam.0 as *const RECT) };
                    if let Some((snapshot, status, skin)) = snapshot.as_ref() {
                        let work_area = monitor_work_area(rect_from_windows(suggested));
                        if let Some(work_area) = work_area {
                            let layout = PopupLayout::settled_with_skin(
                                snapshot,
                                new_dpi,
                                PopupSize::new(work_area.width(), work_area.height()),
                                *status,
                                *skin,
                            );
                            let requested = PopupRect::new(
                                suggested.left,
                                suggested.top,
                                suggested.left.saturating_add(layout.size.width),
                                suggested.top.saturating_add(layout.size.height),
                            );
                            if let Some(placement) = clamp_candidate_popup(requested, work_area) {
                                // SAFETY: The window is live. The suggested
                                // rectangle is applied without activation.
                                let _ = unsafe {
                                    SetWindowPos(
                                        hwnd,
                                        HWND::default(),
                                        placement.left,
                                        placement.top,
                                        placement.width(),
                                        placement.height(),
                                        SWP_NOZORDER | SWP_NOACTIVATE,
                                    )
                                };
                                // Corners and artwork scale with the new DPI, so
                                // the region is rebuilt from this layout.
                                let client = RECT {
                                    left: 0,
                                    top: 0,
                                    right: layout.size.width,
                                    bottom: layout.size.height,
                                };
                                let _ = apply_frame_region(
                                    hwnd,
                                    client,
                                    layout_composition(*skin, new_dpi, &layout),
                                );
                            }
                        }
                    }
                }

                // SAFETY: The window is live and the null rectangle invalidates
                // the complete client area after the DPI change.
                let _ = unsafe { InvalidateRect(hwnd, None, TRUE) };
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, AI_IDLE_TIMER)
                };
                // SAFETY: The user data slot is either null or points to the
                // live RefCell retained by the owning Rust struct.
                if let Some(state) = unsafe { popup_state_pointer(hwnd).as_ref() } {
                    if let Ok(mut state) = state.try_borrow_mut() {
                        state.pending_actions.clear();
                        state.presented = None;
                        // Callback ownership follows the Rust popup, not this
                        // HWND. A host closing its owned windows may destroy
                        // the HWND while the TSF activation is still live.
                    }
                }
                // SAFETY: The window is being destroyed. Clear the non-owning
                // state pointer before forwarding destruction to the default
                // procedure; the Box remains owned by CandidatePopupWindow.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                // SAFETY: Forward the live destruction message and its original
                // arguments to the default procedure.
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
            _ => {
                // SAFETY: Forward unhandled live messages to the default
                // procedure.
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
    }

    unsafe fn popup_state_pointer(hwnd: HWND) -> *mut RefCell<PopupState> {
        // SAFETY: This reads the window's user data slot for a live window.
        let value = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
        value as *mut RefCell<PopupState>
    }

    /// Drops the presented frame when the client or window rectangle no longer
    /// matches the one it was painted for. A region update sends the same
    /// notification and changes neither rectangle, so it must not cost the
    /// frame the shape was computed from.
    fn drop_stale_presented_frame(hwnd: HWND) {
        let mut client = RECT::default();
        let mut window = RECT::default();
        // SAFETY: `hwnd` is live and both rectangles are writable storage.
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err()
            || unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut window) }
                .is_err()
        {
            return;
        }
        // SAFETY: The user data slot is either null or points to the live
        // RefCell retained by the owning Rust struct.
        let Some(state) = (unsafe { popup_state_pointer(hwnd).as_ref() }) else {
            return;
        };
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        let stale = state.presented.as_ref().is_some_and(|frame| {
            rect_from_windows(client) != frame.client || rect_from_windows(window) != frame.window
        });
        if stale {
            state.presented = None;
        }
    }

    fn point_from_lparam(lparam: LPARAM) -> PopupPoint {
        let packed = lparam.0 as u32;
        PopupPoint {
            x: i32::from((packed as u16) as i16),
            y: i32::from(((packed >> 16) as u16) as i16),
        }
    }

    fn rect_from_windows(rect: RECT) -> PopupRect {
        PopupRect::new(rect.left, rect.top, rect.right, rect.bottom)
    }

    fn monitor_work_area(rect: PopupRect) -> Option<PopupRect> {
        let native = RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        // SAFETY: `native` is valid for the duration of the query.
        let monitor = unsafe { MonitorFromRect(&native, MONITOR_DEFAULTTONEAREST) };
        if monitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: The monitor handle is live, and `info` is writable with its
        // required size initialized.
        if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return None;
        }
        Some(rect_from_windows(info.rcWork))
    }

    fn popup_action_at(hwnd: HWND, point: PopupPoint) -> Option<CandidatePopupAction> {
        validated_frame_at(hwnd, |frame| {
            frame.candidates.hit_test(&frame.snapshot, point)
        })
    }

    fn settings_at(hwnd: HWND, point: PopupPoint) -> bool {
        if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) }.as_bool() {
            return false;
        }
        validated_frame_at(hwnd, |frame| {
            frame
                .candidates
                .settings_button
                .filter(|r| r.contains(point))
        })
        .is_some()
    }

    fn validated_frame_at<T>(
        hwnd: HWND,
        hit: impl FnOnce(&PresentedCandidates) -> Option<T>,
    ) -> Option<T> {
        let mut client = RECT::default();
        let mut window = RECT::default();
        // SAFETY: `hwnd` is live and `client` is valid writable storage.
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            return None;
        }
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut window) }
            .is_err()
        {
            return None;
        }

        // SAFETY: The user data slot is either null or points to the live
        // RefCell retained by the owning Rust struct.
        let state = unsafe { popup_state_pointer(hwnd).as_ref()? };
        let state = state.try_borrow().ok()?;
        let frame = state.presented.as_ref()?;
        if state.snapshot.as_ref() != Some(&frame.snapshot)
            || state.dpi != frame.dpi
            || state.scroll_offset != frame.offset
            || rect_from_windows(client) != frame.client
            || rect_from_windows(window) != frame.window
        {
            return None;
        }
        // Only geometry from an actually presented frame authorizes mouse input.
        hit(frame)
    }

    fn queue_popup_action(hwnd: HWND, action: CandidatePopupAction) -> bool {
        let queued = {
            // SAFETY: The user data slot is either null or points to the live
            // RefCell retained by the owning Rust struct.
            let Some(state) = (unsafe { popup_state_pointer(hwnd).as_ref() }) else {
                return false;
            };
            let Ok(mut state) = state.try_borrow_mut() else {
                return false;
            };
            if state.action_sink.is_none() {
                false
            } else {
                state.pending_actions.push_back(action);
                true
            }
        };
        if !queued {
            return false;
        }

        // SAFETY: The window is live. A custom message defers the callback until
        // WM_LBUTTONUP handling has completely returned.
        unsafe {
            PostMessageW(
                hwnd,
                WM_FLOWER_DISPATCH_ACTION,
                WPARAM::default(),
                LPARAM::default(),
            )
        }
        .is_ok()
    }

    fn dispatch_one_popup_action(hwnd: HWND) {
        let (action, sink, has_more) = {
            // SAFETY: The user data slot is either null or points to the live
            // RefCell retained by the owning Rust struct.
            let Some(state) = (unsafe { popup_state_pointer(hwnd).as_ref() }) else {
                return;
            };
            let Ok(mut state) = state.try_borrow_mut() else {
                return;
            };
            let action = state.pending_actions.pop_front();
            let sink = state.action_sink.clone();
            let has_more = !state.pending_actions.is_empty();
            (action, sink, has_more)
        };

        if let (Some(action), Some(sink)) = (action, sink) {
            // The RefCell borrow has ended. The sink only starts asynchronous
            // TSF work and must not perform an edit while inside WndProc.
            sink(action);
        }
        if has_more {
            // SAFETY: The window is live; defer the next queued action.
            let _ = unsafe {
                PostMessageW(
                    hwnd,
                    WM_FLOWER_DISPATCH_ACTION,
                    WPARAM::default(),
                    LPARAM::default(),
                )
            };
        }
    }

    unsafe fn detach_popup_state(
        hwnd: HWND,
        expected: *const RefCell<PopupState>,
    ) -> DetachOutcome {
        if expected.is_null() || hwnd.is_invalid() {
            return DetachOutcome::NotOwned;
        }

        // SAFETY: This reads the live window's user data slot. The expected
        // pointer comparison avoids writing to a recycled, unrelated HWND.
        let current = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
        if current != expected as crate::platform::WindowLong {
            return if current == 0 {
                DetachOutcome::AlreadyDetached
            } else {
                DetachOutcome::NotOwned
            };
        }

        // SAFETY: The slot still contains exactly the state pointer owned by
        // this object. Clearing it prevents a later WndProc from observing the
        // state after the Box is released.
        if unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) == expected as crate::platform::WindowLong
        } {
            DetachOutcome::Detached
        } else {
            DetachOutcome::Failed
        }
    }

    fn popup_render_data(
        hwnd: HWND,
    ) -> Option<(CandidatePopupSnapshot, u32, Appearance, Option<AiStatus>)> {
        // SAFETY: The user data slot is either null or points to the live
        // RefCell retained by the owning Rust struct.
        let state = unsafe { popup_state_pointer(hwnd).as_ref()? };
        let state = state.try_borrow().ok()?;
        let snapshot = state.snapshot.clone()?;
        let dpi = state.dpi.max(1);
        let appearance = state.appearance;

        // The borrow ends here, before any paint or other Win32 call.
        Some((snapshot, dpi, appearance, state.ai_status))
    }

    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, GdiFlush, HBITMAP, SRCCOPY,
    };

    /// Skin artwork drawn above the candidate bar, in client pixels.
    #[derive(Clone, Copy)]
    struct CatArt {
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        source: &'static [u8],
        source_width: i32,
        source_height: i32,
        /// Measured per asset: the waving cat bytes are premultiplied, the
        /// silver cat bytes are straight alpha.
        premultiplied: bool,
    }

    impl PartialEq for CatArt {
        /// Both cats are `'static` assets, so the address of the artwork
        /// identifies it without comparing a hundred kilobytes of bytes.
        fn eq(&self, other: &Self) -> bool {
            (
                self.left,
                self.top,
                self.width,
                self.height,
                self.source_width,
                self.source_height,
                self.premultiplied,
            ) == (
                other.left,
                other.top,
                other.width,
                other.height,
                other.source_width,
                other.source_height,
                other.premultiplied,
            ) && std::ptr::eq(self.source.as_ptr(), other.source.as_ptr())
        }
    }

    /// What a paint produced: the first row of the candidate bar and the
    /// artwork above it. The window region and the frame compositor are both
    /// derived from this one value, so they cannot disagree about the shape.
    #[derive(Clone, Copy, PartialEq)]
    struct FrameComposition {
        dpi: u32,
        bar_top: i32,
        art: Option<CatArt>,
    }

    impl FrameComposition {
        const EMPTY: Self = Self {
            dpi: BASE_DPI,
            bar_top: 0,
            art: None,
        };
    }

    /// One top-down 32-bit surface. All drawing is local to this popup.
    struct FrameSurface {
        dc: HDC,
        bitmap: HBITMAP,
        previous: HGDIOBJ,
        client: RECT,
        bits: *mut c_void,
    }

    impl FrameSurface {
        fn try_new(client: RECT) -> Option<Self> {
            let (w, h) = (client.right, client.bottom);
            if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 8 * 1024 * 1024 {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            // SAFETY: dc is private; the DIB remains selected until Drop restores it.
            unsafe {
                let dc = CreateCompatibleDC(None);
                if dc.is_invalid() {
                    return None;
                }
                let Ok(bitmap) = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0)
                else {
                    let _ = DeleteDC(dc);
                    return None;
                };
                let previous = SelectObject(dc, bitmap);
                if previous.is_invalid() || bits.is_null() {
                    let _ = DeleteDC(dc);
                    let _ = DeleteObject(bitmap);
                    return None;
                }
                Some(Self {
                    dc,
                    bitmap,
                    previous,
                    client,
                    bits,
                })
            }
        }

        /// Turns the painted preview pixels into the frame the settings preview
        /// shows: the candidate bar and the artwork silhouette composited onto
        /// `backdrop`. The popup window itself never goes through this; its
        /// region does the cutting instead.
        fn finish(&mut self, composition: FrameComposition, backdrop: Option<u32>) -> bool {
            // Flush queued GDI writes before touching the owned DIB memory.
            let w = self.client.right as usize;
            let h = self.client.bottom as usize;
            if !unsafe { GdiFlush() }.as_bool() {
                return false;
            }
            let pixels = unsafe { std::slice::from_raw_parts_mut(self.bits.cast::<u32>(), w * h) };
            compose_frame(
                pixels,
                w,
                h,
                composition.dpi,
                composition.bar_top,
                composition.art,
                backdrop,
            );
            true
        }

        fn copy_to_at(&self, target: HDC, x: i32, y: i32) -> bool {
            // SAFETY: Both DCs live for this call. The source is the full,
            // initialized client bitmap, never a capture of the desktop.
            unsafe {
                BitBlt(
                    target,
                    x,
                    y,
                    self.client.right,
                    self.client.bottom,
                    self.dc,
                    0,
                    0,
                    SRCCOPY,
                )
                .is_ok()
            }
        }
    }

    impl Drop for FrameSurface {
        fn drop(&mut self) {
            unsafe {
                let _ = SelectObject(self.dc, self.previous);
                let _ = DeleteObject(self.bitmap);
                let _ = DeleteDC(self.dc);
            }
        }
    }

    // The settings preview composes the frame its control painted: the candidate
    // bar and the same artwork silhouette the popup's window region keeps, here
    // blended onto the preview's solid backdrop.
    fn compose_frame(
        pixels: &mut [u32],
        w: usize,
        h: usize,
        dpi: u32,
        bar_top: i32,
        art: Option<CatArt>,
        backdrop: Option<u32>,
    ) {
        if w == 0 || h == 0 || pixels.len() < w * h {
            return;
        }
        let bar_top = bar_top.clamp(0, h as i32) as usize;
        // The corners belong to the candidate bar itself, never to the area
        // above it, and they may not overlap each other.
        let radius = bar_corner_radius(w as i32, h as i32, dpi, bar_top as i32) as usize;
        // Above the bar only the artwork silhouette survives: the window region
        // is a one bit mask, so a pixel there is either shown or invisible.
        for y in 0..bar_top {
            for x in 0..w {
                let pixel = &mut pixels[y * w + x];
                if art.is_some_and(|art| art_covers(&art, x as i32, y as i32)) {
                    *pixel |= 0xff00_0000;
                } else {
                    *pixel = 0;
                }
            }
        }
        // The candidate bar is solid everywhere below its first row, including
        // where the artwork's paws cover it.
        for y in bar_top..h {
            for pixel in pixels[y * w..(y + 1) * w].iter_mut() {
                *pixel |= 0xff00_0000;
            }
        }
        // The region cuts the corners as a one bit mask; the preview blends the
        // identical corner as antialiased, premultiplied coverage.
        for y in 0..radius {
            for x in 0..radius {
                let coverage = corner_coverage(radius as f64, x as i32, y as i32);
                let alpha = (coverage * 255 + 32) / 64;
                for (cx, cy) in [
                    (x, bar_top + y),
                    (w - 1 - x, bar_top + y),
                    (x, h - 1 - y),
                    (w - 1 - x, h - 1 - y),
                ] {
                    let i = cy * w + cx;
                    pixels[i] = premultiply(pixels[i] & 0x00ff_ffff, alpha);
                }
            }
        }
        if let Some(backdrop) = backdrop {
            for pixel in pixels.iter_mut().take(w * h) {
                *pixel = blend_over_backdrop(*pixel, backdrop);
            }
        }
    }

    /// Scales one opaque colour into premultiplied coverage.
    fn premultiply(rgb: u32, alpha: u32) -> u32 {
        let channel = |shift: u32| (((rgb >> shift) & 255) * alpha + 127) / 255;
        (alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
    }

    /// Composites one premultiplied frame pixel onto a solid backdrop.
    fn blend_over_backdrop(pixel: u32, backdrop: u32) -> u32 {
        let inverse = 255 - (pixel >> 24);
        let channel = |shift: u32| {
            let foreground = (pixel >> shift) & 255;
            let background = (((backdrop >> shift) & 255) * inverse + 127) / 255;
            (foreground + background).min(255)
        };
        0xff00_0000 | (channel(16) << 16) | (channel(8) << 8) | channel(0)
    }

    /// Source colour and coverage of one artwork pixel. Both the painter and
    /// the window region scale the asset through this one function. The asset
    /// is several times the size it is drawn at, so a drawn pixel is the area
    /// average of every source pixel it covers: point sampling a 384x192
    /// artwork onto 128x64 rows would drop most strokes and saw the outline.
    fn cat_pixel(art: &CatArt, column: i32, row: i32) -> (u32, u32) {
        if column < 0
            || row < 0
            || column >= art.width
            || row >= art.height
            || art.source_width <= 0
            || art.source_height <= 0
        {
            return (0, 0);
        }
        let (sw, sh) = (art.source_width, art.source_height);
        let x0 = (column * sw / art.width).min(sw - 1);
        let x1 = ((column + 1) * sw / art.width).clamp(x0 + 1, sw);
        let y0 = (row * sh / art.height).min(sh - 1);
        let y1 = ((row + 1) * sh / art.height).clamp(y0 + 1, sh);
        let (mut alpha_sum, mut count) = (0u64, 0u64);
        let mut sums = [0u64; 3];
        for sy in y0..y1 {
            for sx in x0..x1 {
                let i = ((sy * sw + sx) * 4) as usize;
                let alpha = u64::from(art.source[i + 3]);
                alpha_sum += alpha;
                // Straight alpha averages the colour over the coverage it was
                // stored with; premultiplied alpha already carries it.
                let weight = if art.premultiplied { 1 } else { alpha };
                sums[0] += u64::from(art.source[i]) * weight;
                sums[1] += u64::from(art.source[i + 1]) * weight;
                sums[2] += u64::from(art.source[i + 2]) * weight;
                count += 1;
            }
        }
        if count == 0 {
            return (0, 0);
        }
        let alpha = ((alpha_sum + count / 2) / count).min(255) as u32;
        let channel = |sum: u64| -> u32 {
            let value = if art.premultiplied {
                (sum + count / 2) / count
            } else {
                (sum + alpha_sum / 2).checked_div(alpha_sum).unwrap_or(0)
            };
            value.min(255) as u32
        };
        let rgb = channel(sums[0]) | (channel(sums[1]) << 8) | (channel(sums[2]) << 16);
        (rgb, alpha)
    }

    /// Whether the artwork shows at one client pixel. The window region, the
    /// painted artwork and the composited preview frame all use this threshold,
    /// so the three can never disagree about where the cat is.
    fn art_covers(art: &CatArt, x: i32, y: i32) -> bool {
        if art.width <= 0 || art.height <= 0 || art.source_width <= 0 || art.source_height <= 0 {
            return false;
        }
        let column = x - art.left;
        let row = y - art.top;
        if column < 0 || column >= art.width || row < 0 || row >= art.height {
            return false;
        }
        cat_pixel(art, column, row).1 >= CAT_REGION_ALPHA
    }

    /// Paints the artwork straight onto a device context, the same way for the
    /// popup window and for the settings preview. Above the bar the artwork
    /// keeps its own colour, because the window region - not a blend colour -
    /// decides which of those pixels reach the screen; the rows that reach into
    /// the bar blend over the bar colour the paws rest on. Each asset keeps its
    /// own alpha convention; mixing them up would darken the soft edges.
    fn paint_cat_art(hdc: HDC, art: &CatArt, bar_top: i32, background: u32) -> bool {
        if art.width <= 0
            || art.height <= 0
            || art.source_width <= 0
            || art.source_height <= 0
            || hdc.is_invalid()
        {
            return false;
        }
        let (width, height) = (art.width, art.height);
        let Some(count) = (width as usize).checked_mul(height as usize) else {
            return false;
        };
        let mut pixels = Vec::<u32>::new();
        if pixels.try_reserve_exact(count).is_err() {
            return false;
        }
        let background = background & 0x00ff_ffff;
        let opaque_background = 0xff00_0000 | background;
        for row in 0..height {
            let in_bar = art.top + row >= bar_top;
            for column in 0..width {
                let (rgb, alpha) = cat_pixel(art, column, row);
                let color = if !in_bar && alpha < CAT_REGION_ALPHA {
                    // Outside the window region: this pixel never shows.
                    background
                } else if in_bar {
                    over_cat_art(opaque_background, rgb, alpha, art.premultiplied) & 0x00ff_ffff
                } else {
                    crisp_cat_color(rgb, alpha, art.premultiplied)
                };
                pixels.push(color);
            }
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: pixels contains every scanline of the top-down 32-bit DIB.
        (unsafe {
            SetDIBitsToDevice(
                hdc,
                art.left,
                art.top,
                width as u32,
                height as u32,
                0,
                0,
                0,
                height as u32,
                pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
            )
        }) == height
    }

    /// The artwork's own colour at the pixels the region keeps, instead of a
    /// blend towards the bar colour that would outline the silhouette.
    fn crisp_cat_color(rgb: u32, alpha: u32, premultiplied: bool) -> u32 {
        if !premultiplied || alpha == 0 {
            return rgb & 0x00ff_ffff;
        }
        let channel = |shift: u32| ((((rgb >> shift) & 255) * 255 + alpha / 2) / alpha).min(255);
        (channel(16) << 16) | (channel(8) << 8) | channel(0)
    }

    /// Source-over of one artwork pixel onto a premultiplied frame pixel.
    fn over_cat_art(dst: u32, rgb: u32, alpha: u32, premultiplied: bool) -> u32 {
        let inverse = 255 - alpha;
        let channel = |shift: u32| {
            // Both branches scale the source to `channel * 255` so the shared
            // division below rounds exactly once.
            let source = if premultiplied {
                ((rgb >> shift) & 255) * 255
            } else {
                ((rgb >> shift) & 255) * alpha
            };
            let target = ((dst >> shift) & 255) * inverse;
            (source + target + 127) / 255
        };
        let combined = alpha + ((dst >> 24) * inverse + 127) / 255;
        (combined << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
    }

    fn corner_coverage(radius: f64, cx: i32, cy: i32) -> u32 {
        let mut coverage = 0;
        for sy in 0..8 {
            for sx in 0..8 {
                let dx = radius - (f64::from(cx) + (f64::from(sx) + 0.5) / 8.0);
                let dy = radius - (f64::from(cy) + (f64::from(sy) + 0.5) / 8.0);
                if dx * dx + dy * dy <= radius * radius {
                    coverage += 1;
                }
            }
        }
        coverage
    }

    /// Radius of the candidate bar's rounded corners, shared by the preview
    /// compositor and the window region so both cut the same shape.
    fn bar_corner_radius(width: i32, height: i32, dpi: u32, bar_top: i32) -> i32 {
        let bar_top = bar_top.clamp(0, height);
        (scaled(CORNER_DIAMETER, dpi) / 2)
            .min(width / 2)
            .min(height / 2)
            .min((height - bar_top) / 2)
            .max(0)
    }

    /// Builds the window region of one painted frame: the rounded candidate bar,
    /// plus the artwork's visible pixels above it, merged row by row into runs.
    /// The region is a one bit mask, so its edge has no antialiasing - the
    /// corners are cut by `CreateRoundRectRgn` and the cat by its own coverage.
    fn build_frame_region(width: i32, height: i32, composition: FrameComposition) -> Option<HRGN> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let bar_top = composition.bar_top.clamp(0, height);
        let radius = bar_corner_radius(width, height, composition.dpi, bar_top);
        // SAFETY: Both rectangles are plain client coordinates of this frame.
        // `CreateRoundRectRgn` treats its bottom and right edges as exclusive,
        // so they are one pixel past the last client row and column.
        let region = unsafe {
            CreateRoundRectRgn(0, bar_top, width + 1, height + 1, radius * 2, radius * 2)
        };
        if region.is_invalid() {
            return None;
        }
        // SAFETY: The scratch region is created, reused and released here.
        let scratch = unsafe { CreateRectRgn(0, 0, 0, 0) };
        if scratch.is_invalid() {
            let _ = unsafe { DeleteObject(HGDIOBJ::from(region)) };
            return None;
        }
        let mut merged = true;
        if let Some(art) = composition.art {
            for y in 0..bar_top {
                let mut x = 0;
                while x < width {
                    if !art_covers(&art, x, y) {
                        x += 1;
                        continue;
                    }
                    let start = x;
                    while x < width && art_covers(&art, x, y) {
                        x += 1;
                    }
                    // SAFETY: The scratch region holds one run at a time and the
                    // destination is the bar's region built above.
                    let run = unsafe {
                        SetRectRgn(scratch, start, y, x, y + 1).as_bool()
                            && CombineRgn(region, region, scratch, RGN_OR) != RGN_ERROR
                    };
                    if !run {
                        merged = false;
                        break;
                    }
                }
                if !merged {
                    break;
                }
            }
        }
        let _ = unsafe { DeleteObject(HGDIOBJ::from(scratch)) };
        if !merged {
            let _ = unsafe { DeleteObject(HGDIOBJ::from(region)) };
            return None;
        }
        Some(region)
    }

    /// Installs the frame's shape as this window's region. The system owns the
    /// region `SetWindowRgn` accepts and frees the one it replaces, so only a
    /// rejected region is deleted here. An unchanged shape is never resubmitted.
    fn apply_frame_region(hwnd: HWND, client: RECT, composition: FrameComposition) -> bool {
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        let shape = (width, height, composition);
        {
            // SAFETY: The user data slot is either null or points to the live
            // RefCell retained by the owning Rust struct.
            let Some(state) = (unsafe { popup_state_pointer(hwnd).as_ref() }) else {
                return false;
            };
            let Ok(state) = state.try_borrow() else {
                return false;
            };
            if state.region_shape == Some(shape) {
                return true;
            }
        }
        let Some(region) = build_frame_region(width, height, composition) else {
            return false;
        };
        // SAFETY: `hwnd` is this popup's live window and `region` is a fresh
        // region owned by this call alone.
        if unsafe { SetWindowRgn(hwnd, region, false) } == 0 {
            let _ = unsafe { DeleteObject(HGDIOBJ::from(region)) };
            return false;
        }
        if let Some(state) = unsafe { popup_state_pointer(hwnd).as_ref() } {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.region_shape = Some(shape);
            }
        }
        true
    }

    /// The composition a paint of this layout produces, so a window that is
    /// about to be resized or shown gets its region before it shows.
    fn layout_composition(skin: Skin, dpi: u32, layout: &PopupLayout) -> FrameComposition {
        FrameComposition {
            dpi,
            bar_top: layout.cat_rise,
            art: cat_art(skin, dpi, layout),
        }
    }

    fn refresh_appearance(state: &RefCell<PopupState>, first_frame: bool) -> bool {
        let Ok(mut state) = state.try_borrow_mut() else {
            return false;
        };
        let Some(read) = state.appearance_source else {
            return false;
        };
        state.appearance_ticks += 1;
        if !first_frame && state.appearance_ticks < 10 {
            return false;
        }
        state.appearance_ticks = 0;
        let Some((theme, skin)) = read() else {
            return false;
        };
        if (state.appearance.theme, state.appearance.skin) == (theme, skin) {
            return false;
        }
        state.appearance = Appearance { theme, skin };
        true
    }

    fn paint_popup(
        hwnd: HWND,
        render_data: Option<&(CandidatePopupSnapshot, u32, Appearance, Option<AiStatus>)>,
    ) {
        clear_presented_candidates(hwnd);
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: `hwnd` is live and `paint` is valid writable storage.
        let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
        if hdc.is_invalid() {
            return;
        }

        let _paint_guard = PaintGuard { hwnd, paint };

        let mut client = RECT::default();
        // SAFETY: `hwnd` is live and `client` is valid writable storage.
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() || render_data.is_none() {
            // Nothing to show: never leave an unpainted window on screen.
            hide_unpainted_popup(hwnd);
            return;
        }
        // An ordinary window paints straight into its own device context; the
        // window region then cuts away everything the frame does not show. A
        // frame that could not be painted or clipped authorizes nothing.
        let composition = paint_popup_contents(hwnd, hdc, client, render_data);
        if !apply_frame_region(hwnd, client, composition) || !frame_presented(hwnd) {
            hide_unpainted_popup(hwnd);
        }
    }

    /// Whether the last paint recorded a frame that may take pointer input.
    fn frame_presented(hwnd: HWND) -> bool {
        unsafe { popup_state_pointer(hwnd).as_ref() }
            .and_then(|state| {
                state
                    .try_borrow()
                    .ok()
                    .map(|state| state.presented.is_some())
            })
            .unwrap_or(false)
    }

    /// A frame that could not be painted authorizes nothing: hits fail closed,
    /// pending actions are dropped, and a popup with nothing on screen hides
    /// instead of staying clickable over an empty window.
    fn hide_unpainted_popup(hwnd: HWND) {
        if let Some(state) = unsafe { popup_state_pointer(hwnd).as_ref() } {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.presented = None;
                state.pending_actions.clear();
            }
        }
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return;
        }
        // SAFETY: this is our own live non-activating popup.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            NotifyWinEvent(EVENT_OBJECT_IME_HIDE, hwnd, OBJID_CLIENT.0, 0);
        }
    }

    fn clear_presented_candidates(hwnd: HWND) {
        if let Some(state) = unsafe { popup_state_pointer(hwnd).as_ref() } {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.presented = None;
            }
        }
    }

    /// Test hook: one paint reports a failure without a real GDI fault.
    fn take_paint_fault() -> bool {
        #[cfg(test)]
        {
            FAIL_NEXT_PAINT.with(|fail| fail.replace(false))
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Supersampled eight-tooth silhouette, preblended into an opaque DIB.
    fn paint_settings_gear(hdc: HDC, rect: PopupRect, dpi: u32, palette: PopupPalette) -> bool {
        let size = scaled(18, dpi);
        if hdc.is_invalid()
            || !(8..=512).contains(&size)
            || rect.width() < size + 2
            || rect.height() < size + 2
        {
            return false;
        }
        let left = rect.left + (rect.width() - size) / 2;
        let top = rect.top + (rect.height() - size) / 2;
        let radius = f64::from(size) / 2.0;
        let mut pixels = Vec::<u32>::new();
        if pixels.try_reserve_exact((size * size) as usize).is_err() {
            return false;
        }
        for y in 0..size {
            for x in 0..size {
                let mut coverage = 0u32;
                for sy in 0..8 {
                    for sx in 0..8 {
                        let dx = (f64::from(x) + (f64::from(sx) + 0.5) / 8.0 - radius) / radius;
                        let dy = (f64::from(y) + (f64::from(sy) + 0.5) / 8.0 - radius) / radius;
                        let distance = dx.hypot(dy);
                        // Smooth shoulders avoid angular polygon joins at small sizes.
                        let tooth = ((dx.atan2(dy) * 8.0).cos() * 1.8).tanh();
                        let outer = 0.85 + 0.12 * tooth;
                        if distance <= outer && distance >= 0.35 {
                            coverage += 1;
                        }
                    }
                }
                let channel = |shift: u32| -> u32 {
                    let fg = (palette.text >> shift) & 255;
                    let bg = (palette.background >> shift) & 255;
                    (fg * coverage + bg * (64 - coverage) + 32) / 64
                };
                pixels.push((channel(0) << 16) | (channel(8) << 8) | channel(16));
            }
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: Complete top-down opaque 32-bit scanlines; no selected resources.
        unsafe {
            SetDIBitsToDevice(
                hdc,
                left,
                top,
                size as u32,
                size as u32,
                0,
                0,
                0,
                size as u32,
                pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
            ) == size
        }
    }

    // Shared by WM_PAINT and offscreen failure tests with a real popup state.
    fn paint_popup_contents(
        hwnd: HWND,
        hdc: HDC,
        client: RECT,
        render_data: Option<&(CandidatePopupSnapshot, u32, Appearance, Option<AiStatus>)>,
    ) -> FrameComposition {
        clear_presented_candidates(hwnd);
        let mut window = RECT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut window) }
            .is_err()
        {
            return FrameComposition::EMPTY;
        }
        let Some((snapshot, dpi, appearance, status)) = render_data else {
            fill_rect(hdc, &client, COLORREF(system_popup_palette().background));
            return FrameComposition::EMPTY;
        };
        let (skin, palette) = appearance.resolve();
        fill_rect(hdc, &client, COLORREF(palette.background));
        let dpi = *dpi;
        let font = PaintFont::new(hdc, dpi);

        // SAFETY: The paint device context is live for the duration of this
        // function, and the font, colors, and text buffers stay alive for each
        // corresponding call.
        unsafe {
            SetBkMode(hdc, TRANSPARENT);
        }

        let mut layout = PopupLayout::for_paint_dc(
            snapshot,
            dpi,
            PopupSize::new(client.right - client.left, client.bottom - client.top),
            *status,
            font.as_ref().map(|_| hdc),
            skin,
        );
        let offset = unsafe { popup_state_pointer(hwnd).as_ref() }
            .and_then(|s| s.try_borrow().ok())
            .and_then(|s| s.scroll_offset);
        // The actual HWND client is authoritative, including externally resized
        // owned test windows. The column never follows the content's scroll.
        layout.candidates.settings_button = PopupLayout::settings_rect(
            PopupSize::new(client.right - client.left, client.bottom - client.top),
            dpi,
            layout.cat_rise,
        );
        if let Some(offset) = offset {
            layout.set_scroll(offset);
        }
        // The artwork lives outside the opaque bar, so it is placed here and
        // composited once the frame's own coverage is known.
        let composition = FrameComposition {
            dpi,
            bar_top: layout.cat_rise,
            art: cat_art(skin, dpi, &layout),
        };
        let presented = font.is_some()
            && paint_candidate_body(hdc, snapshot, dpi, palette, &layout)
            && !take_paint_fault();
        if presented {
            paint_ornament(hdc, skin, palette, dpi, &layout, snapshot.highlighted);
        }
        if presented && snapshot.page > 0 && snapshot.page_count > 1 {
            if let Some(button) = layout.candidates.settings_button {
                let mut page = RECT {
                    left: layout.viewport.right,
                    right: button.left,
                    top: button.top,
                    bottom: button.bottom,
                };
                if page.right - page.left >= scaled(72, dpi) {
                    if let Some(_font) = PaintFont::with_height(hdc, dpi, 13) {
                        let label = format!("{}/{}", snapshot.page + 1, snapshot.page_count);
                        if measured_width(hdc, &label).is_some_and(|w| w <= page.right - page.left)
                        {
                            set_text_color(hdc, COLORREF(palette.text));
                            draw_text(
                                hdc,
                                &label,
                                &mut page,
                                windows::Win32::Graphics::Gdi::DT_CENTER
                                    | DT_SINGLELINE
                                    | DT_VCENTER
                                    | DT_NOPREFIX,
                            );
                        }
                    }
                }
            }
        }
        let settings_painted = presented
            && layout
                .candidates
                .settings_button
                .map_or(true, |rect| paint_settings_gear(hdc, rect, dpi, palette));
        // The artwork goes onto the same device context, so the popup window
        // and the settings preview paint one identical frame.
        let artwork_painted = composition.art.map_or(true, |art| {
            paint_cat_art(
                hdc,
                &art,
                composition.bar_top,
                dib_color(palette.background),
            )
        });

        if presented && settings_painted && artwork_painted {
            if let Some(state) = unsafe { popup_state_pointer(hwnd).as_ref() } {
                if let Ok(mut state) = state.try_borrow_mut() {
                    if state.snapshot.as_ref() == Some(snapshot)
                        && state.dpi == dpi
                        && state.scroll_offset == offset
                    {
                        state.presented = Some(PresentedCandidates {
                            snapshot: snapshot.clone(),
                            dpi,
                            offset,
                            client: rect_from_windows(client),
                            window: rect_from_windows(window),
                            bar_top: composition.bar_top,
                            candidates: layout.candidates,
                        });
                    }
                }
            }
        }
        drop(font);
        composition
    }

    // The drawing stays entirely in the existing top margin. It can never hide
    // a glyph, move a hit target or displace the settings button.
    fn paint_ornament(
        hdc: HDC,
        skin: Skin,
        palette: PopupPalette,
        dpi: u32,
        layout: &PopupLayout,
        highlighted: Option<usize>,
    ) {
        let Some(cell) = highlighted.and_then(|i| layout.candidates.candidates.get(i)) else {
            return;
        };
        if matches!(skin, Skin::WavingCat | Skin::SilverCat) {
            return;
        }
        if cell.top != layout.viewport.top
            || cell.width() < scaled(18, dpi)
            || layout.viewport.top < scaled(8, dpi)
        {
            return;
        }
        let pixels = match skin {
            Skin::FirstLight => return,
            Skin::BerryBunny => [
                "...##......##...",
                "..#++#....#++#..",
                "..#++#....#++#..",
                "...##########...",
                "..#..........#..",
                ".#...#....#...#.",
                ".#.++..##..++.#.",
                ".##############.",
            ],
            Skin::BambooRain => [
                ".............###",
                ".........######.",
                "..###...####....",
                "...###.#.....++.",
                ".....##...++....",
                "......#..####...",
                "......######....",
                "......##........",
            ],
            Skin::StarFerry => [
                ".....#..........",
                ".....#......+...",
                "....###....+++..",
                ".#########..+...",
                "....###.........",
                ".....#....++++..",
                ".....#.++++.....",
                "..#####.........",
            ],
            Skin::ApricotLetter => [
                "......##........",
                ".....####....++.",
                "..##.####.##....",
                "..####++####....",
                "...###++###.+++.",
                "....######+++...",
                "...###..###.....",
                "....##..##......",
            ],
            Skin::WavingCat | Skin::SilverCat => unreachable!(),
        };
        let ink = COLORREF(palette.highlight);
        let accent = COLORREF(match skin {
            Skin::BerryBunny => 0x00937aff,
            Skin::BambooRain => 0x0094b369,
            Skin::StarFerry => 0x004eb7ef,
            _ => 0x004a96ea,
        });
        let left = cell.left + (cell.width() - scaled(16, dpi)) / 2;
        for (y, line) in pixels.iter().enumerate() {
            let mut x = 0;
            while x < line.len() {
                let start = x;
                let color = line.as_bytes()[x];
                while x < line.len() && line.as_bytes()[x] == color {
                    x += 1;
                }
                if color == b'.' {
                    continue;
                }
                let rect = RECT {
                    left: left + scaled(start as i32, dpi),
                    right: left + scaled(x as i32, dpi),
                    top: scaled(y as i32, dpi),
                    bottom: scaled(y as i32 + 1, dpi),
                };
                fill_rect(hdc, &rect, if color == b'#' { ink } else { accent });
            }
        }
    }

    /// Places the skin artwork above the candidate bar. Both cats scale by
    /// their own asset aspect, and a popup too narrow for the full artwork
    /// shrinks it in both directions instead of squashing it. Both assets carry
    /// their paw band below the body bottom edge (`*_CAT_BODY_BOTTOM`), so the
    /// artwork is placed with that edge exactly on the bar's top edge and only
    /// the paw band reaches into the bar.
    fn cat_art(skin: Skin, dpi: u32, layout: &PopupLayout) -> Option<CatArt> {
        if layout.cat_rise <= 0 || !matches!(skin, Skin::WavingCat | Skin::SilverCat) {
            return None;
        }
        let (source, (source_width, source_height), body_bottom, premultiplied) = match skin {
            // Measured: the waving cat bytes are premultiplied alpha, the
            // silver cat bytes are straight alpha.
            Skin::WavingCat => (
                WAVING_CAT_BGRA,
                WAVING_CAT_ART_SIZE,
                WAVING_CAT_BODY_BOTTOM,
                true,
            ),
            Skin::SilverCat => (
                SILVER_CAT_BGRA,
                SILVER_CAT_ART_SIZE,
                SILVER_CAT_BODY_BOTTOM,
                false,
            ),
            _ => return None,
        };
        // Scaling the rounded 96-DPI overlap a second time is not equivalent
        // to scaling the artwork (e.g. 8 vs 7 pixels at 125%). The band must
        // remain inside the top inset at the actual rise.
        debug_assert!(paw_overlap(source_height, body_bottom, layout.cat_rise) < scaled(8, dpi));
        if source.len() != (source_width * source_height * 4) as usize {
            return None;
        }
        let right = layout.viewport.right - scaled(8, dpi);
        let available = right.saturating_sub(layout.viewport.left);
        if available <= 0 {
            return None;
        }
        // At full size the artwork draws its paw band below the body bottom
        // edge into the bar; a narrower viewport shrinks the artwork with its
        // aspect ratio, which narrows that band in proportion.
        let paw_rows = source_height - body_bottom;
        let overlap = if paw_rows > 0 {
            paw_overlap(source_height, body_bottom, layout.cat_rise)
        } else {
            0
        };
        let full_height = layout.cat_rise.saturating_add(overlap);
        let mut height = full_height;
        let mut width = (height * source_width / source_height).max(1);
        if width > available {
            height = (available * source_height / source_width).max(1);
            width = (height * source_width / source_height).max(1);
        }
        // Where the asset's body bottom row lands in the drawn artwork, so the
        // edge stays on the bar's top edge at every size.
        let top = layout.cat_rise - ((height * body_bottom + source_height / 2) / source_height);
        let left = right.saturating_sub(width);
        if width <= 0 || height <= 0 || top < 0 || left < layout.viewport.left {
            return None;
        }
        Some(CatArt {
            left,
            top,
            width,
            height,
            source,
            source_width,
            source_height,
            premultiplied,
        })
    }

    /// Rows a cat's paw band reaches into the candidate bar. Each asset keeps
    /// its body bottom edge at row `body_bottom` and the paw band below it out
    /// of `source_height` rows, so the band is the same fraction of the
    /// artwork however tall the rise is: scaling it onto the bar keeps the
    /// body's bottom edge on the bar's top edge at any DPI and any rise. At
    /// every rise the popup reserves (≤ 60 logical pixels) the band stays
    /// inside the 8 logical pixel top inset and never reaches candidate text.
    fn paw_overlap(source_height: i32, body_bottom: i32, cat_rise: i32) -> i32 {
        if cat_rise <= 0 || body_bottom <= 0 || body_bottom >= source_height {
            return 0;
        }
        let paw_rows = source_height - body_bottom;
        ((cat_rise * paw_rows + body_bottom / 2) / body_bottom).max(1)
    }

    /// Backdrop of the settings preview control: the dialog's white content
    /// panel, never a skin's own background.
    const PREVIEW_BACKDROP: u32 = 0x00ff_ffff;

    /// The candidate window a preview control shows: the artwork rise plus the
    /// candidate bar, centred in the control. The control is taller than the
    /// window it previews, and its unused rows keep the dialog backdrop instead
    /// of a band of skin background.
    fn preview_window(client: RECT, dpi: u32, skin: Skin) -> Option<RECT> {
        let (width, height) = (client.right - client.left, client.bottom - client.top);
        if width <= 0 || height <= 0 {
            return None;
        }
        // The rise the popup itself would reserve at this size.
        let rise = popup_cat_rise(width, height, dpi, skin);
        let window = (rise + bar_height(dpi)).min(height);
        let top = client.top + (height - window) / 2;
        Some(RECT {
            left: client.left,
            top,
            right: client.right,
            bottom: top + window,
        })
    }

    pub(crate) fn paint_skin_preview(hdc: HDC, client: RECT, dpi: u32, theme: Theme, skin: Skin) {
        if let Some(mut frame) = FrameSurface::try_new(client) {
            if let Some(composition) = paint_sample(frame.dc, client, dpi, theme, skin) {
                // The composited frame turns everything the candidate window
                // does not cover into the dialog backdrop, so the control never
                // paints a band of skin background below its bar.
                if frame.finish(composition, Some(PREVIEW_BACKDROP))
                    && frame.copy_to_at(hdc, client.left, client.top)
                {
                    return;
                }
            }
        }
        // Failure path: paint the preview straight onto the control's DC.
        fill_rect(hdc, &client, COLORREF(PREVIEW_BACKDROP));
        let _ = paint_sample(hdc, client, dpi, theme, skin);
    }

    fn preview_sample() -> CandidatePopupSnapshot {
        CandidatePopupSnapshot {
            revision: 0,
            preedit: "huakai".into(),
            candidates: ["花开", "划开", "化开", "花", "画", "华", "话"]
                .into_iter()
                .map(|word| crate::Candidate::new(word, ""))
                .collect(),
            highlighted: Some(0),
            page: 0,
            page_count: 1,
        }
    }

    fn paint_sample(
        hdc: HDC,
        client: RECT,
        dpi: u32,
        theme: Theme,
        skin: Skin,
    ) -> Option<FrameComposition> {
        let (skin, palette) = Appearance { theme, skin }.resolve();
        // The control is taller than the candidate window it previews: the
        // window is drawn at its own height in the middle of the control and
        // the rows around it stay the dialog backdrop.
        let window = preview_window(client, dpi, skin)?;
        let local = RECT {
            left: 0,
            top: 0,
            right: window.right - window.left,
            bottom: window.bottom - window.top,
        };
        // The dialog backdrop first: the candidate window covers only its own
        // rows, and every other row of the control keeps this colour through
        // the compositor instead of a band of skin background.
        fill_rect(hdc, &client, COLORREF(PREVIEW_BACKDROP));
        let saved = unsafe { SaveDC(hdc) };
        if saved == 0 {
            return None;
        }
        // The layout works in window coordinates; the DC is shifted to match.
        unsafe {
            let _ = SetViewportOrgEx(hdc, window.left, window.top, None);
        }
        let painted = paint_preview_window(hdc, local, dpi, palette, skin);
        let _ = unsafe { RestoreDC(hdc, saved) };
        let composition = painted?;
        // Report the composition in the control's coordinates, which is what
        // the frame compositor works in.
        Some(FrameComposition {
            dpi: composition.dpi,
            bar_top: window.top + composition.bar_top,
            art: composition.art.map(|art| CatArt {
                left: art.left + window.left,
                top: art.top + window.top,
                ..art
            }),
        })
    }

    /// Paints one candidate window into `window`, the DC's own coordinates.
    fn paint_preview_window(
        hdc: HDC,
        window: RECT,
        dpi: u32,
        palette: PopupPalette,
        skin: Skin,
    ) -> Option<FrameComposition> {
        fill_rect(hdc, &window, COLORREF(palette.background));
        let _font = PaintFont::new(hdc, dpi)?;
        let sample = preview_sample();
        let bounds = PopupSize::new(window.right, window.bottom);
        let layout = PopupLayout::for_paint_dc(&sample, dpi, bounds, None, Some(hdc), skin);
        let composition = layout_composition(skin, dpi, &layout);
        unsafe {
            SetBkMode(hdc, TRANSPARENT);
        }
        if paint_candidate_body(hdc, &sample, dpi, palette, &layout) {
            paint_ornament(hdc, skin, palette, dpi, &layout, sample.highlighted);
            if let Some(rect) = PopupLayout::settings_rect(bounds, dpi, layout.cat_rise) {
                paint_settings_gear(hdc, rect, dpi, palette);
            }
        }
        if let Some(art) = composition.art {
            if !paint_cat_art(
                hdc,
                &art,
                composition.bar_top,
                dib_color(palette.background),
            ) {
                return None;
            }
        }
        Some(composition)
    }

    fn paint_candidate_body(
        hdc: HDC,
        snapshot: &CandidatePopupSnapshot,
        dpi: u32,
        palette: PopupPalette,
        layout: &PopupLayout,
    ) -> bool {
        // Clip both text and highlight before painting the fixed settings column.
        let saved = save_candidate_dc(hdc);
        if saved == 0 {
            return false;
        }
        let clipped = clip_candidate_dc(hdc, layout.viewport);
        // ERROR means no clipping guarantee. NULLREGION is a valid empty frame,
        // but likewise cannot authorize any candidate mouse target.
        if clipped == 0 || clipped == 1 {
            let _ = unsafe { RestoreDC(hdc, saved) };
            return false;
        }
        for (index, (row, lines)) in layout.full_rows.iter().zip(&layout.lines).enumerate() {
            let row = PopupRect::new(
                row.left,
                row.top - layout.scroll,
                row.right,
                row.bottom - layout.scroll,
            );
            if row.bottom <= layout.viewport.top || row.top >= layout.viewport.bottom {
                continue;
            }
            let width = lines
                .iter()
                .filter_map(|s| measured_width(hdc, s))
                .max()
                .unwrap_or(0);
            let highlighted = snapshot.highlighted == Some(index);
            if highlighted {
                let visible = PopupRect::new(
                    row.left,
                    row.top.max(layout.viewport.top),
                    row.right,
                    row.bottom.min(layout.viewport.bottom),
                );
                let highlight = candidate_highlight_rect(visible, width, dpi);
                let painted = fill_candidate_highlight(
                    hdc,
                    &highlight,
                    dpi,
                    COLORREF(palette.highlight),
                    COLORREF(palette.background),
                );
                set_text_color(
                    hdc,
                    COLORREF(if painted {
                        palette.highlight_text
                    } else {
                        palette.text
                    }),
                );
            } else {
                set_text_color(hdc, COLORREF(palette.text));
            }

            for (line_index, line) in lines.iter().enumerate() {
                let top = row.top + line_index as i32 * layout.line_height;
                let mut line_rect = windows_rect(PopupRect::new(
                    row.left,
                    top,
                    row.right,
                    (top + layout.line_height).min(row.bottom),
                ));
                draw_text(
                    hdc,
                    line,
                    &mut line_rect,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                );
            }
        }
        let _ = unsafe { RestoreDC(hdc, saved) };
        if layout.max_scroll > 0 {
            // A slim track and thumb advertise internal scrolling without engine paging.
            let track = PopupRect::new(
                (layout.viewport.right - scaled(3, dpi)).max(0),
                layout.viewport.top,
                layout.viewport.right,
                layout.viewport.bottom,
            );
            fill_rect(hdc, &windows_rect(track), COLORREF(palette.background));
            let thumb_height = (track.height() / 4).max(1);
            let top = track.top
                + ((i64::from(track.height() - thumb_height) * i64::from(layout.scroll))
                    / i64::from(layout.max_scroll)) as i32;
            fill_rect(
                hdc,
                &windows_rect(PopupRect::new(
                    track.left,
                    top,
                    track.right,
                    top + thumb_height,
                )),
                COLORREF(palette.highlight),
            );
        }
        true
    }

    #[cfg(test)]
    thread_local! {
        static FAIL_NEXT_PAINT: Cell<bool> = const { Cell::new(false) };
        static CANDIDATE_CLIP_FAULT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    }

    fn save_candidate_dc(hdc: HDC) -> i32 {
        #[cfg(test)]
        if CANDIDATE_CLIP_FAULT.with(|fault| fault.get() == 1) {
            return 0;
        }
        // SAFETY: The caller owns a live paint or memory DC.
        unsafe { SaveDC(hdc) }
    }

    fn clip_candidate_dc(hdc: HDC, viewport: PopupRect) -> i32 {
        #[cfg(test)]
        match CANDIDATE_CLIP_FAULT.with(|fault| fault.get()) {
            2 => {
                // Simulate an error after a DC mutation to verify restoration.
                unsafe {
                    IntersectClipRect(hdc, 0, 0, 1, 1);
                }
                return 0;
            }
            3 => {
                unsafe {
                    IntersectClipRect(hdc, 0, 0, 0, 0);
                }
                return 1;
            }
            _ => {}
        }
        // SAFETY: The DC is live and SaveDC succeeded.
        unsafe {
            IntersectClipRect(
                hdc,
                viewport.left,
                viewport.top,
                viewport.right,
                viewport.bottom,
            )
        }
        .0
    }

    // Uses the currently selected paint font, not the engine's paging estimate.
    fn measured_width(hdc: HDC, text: &str) -> Option<i32> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return Some(0);
        }
        let mut size = SIZE::default();
        // SAFETY: The live DC and UTF-16 slice remain valid for this call.
        (unsafe { GetTextExtentPoint32W(hdc, &wide, &mut size) }.as_bool() && size.cx >= 0)
            .then_some(size.cx)
    }

    #[cfg(test)]
    fn fitted_candidate_text(hdc: HDC, text: &str, available: i32) -> (String, i32) {
        fit_candidate_text(text, available, |text| measured_width(hdc, text))
    }

    fn candidate_highlight_rect(cell: PopupRect, measured_width: i32, dpi: u32) -> RECT {
        let width = if measured_width > 0 {
            measured_width.saturating_add(scaled(6, dpi))
        } else {
            0
        };
        RECT {
            right: cell.left.saturating_add(width).min(cell.right),
            ..windows_rect(cell)
        }
    }

    fn fill_candidate_highlight(
        hdc: HDC,
        rect: &RECT,
        dpi: u32,
        color: COLORREF,
        background: COLORREF,
    ) -> bool {
        let Some(width) = rect.right.checked_sub(rect.left) else {
            return false;
        };
        let Some(height) = rect.bottom.checked_sub(rect.top) else {
            return false;
        };
        if width <= 0 || height <= 0 {
            return false;
        }
        let diameter = scaled(CORNER_DIAMETER, dpi).max(1).min(width).min(height);
        // Bound transient storage to 16 MiB even for malformed/oversized rectangles.
        let Some(count) = (width as usize)
            .checked_mul(height as usize)
            .filter(|count| *count <= 4 * 1024 * 1024)
        else {
            return false;
        };
        let mut pixels = Vec::<u32>::new();
        if pixels.try_reserve_exact(count).is_err() {
            return false;
        }
        // COLORREF is 0x00BBGGRR; a little-endian BI_RGB word is 0x00RRGGBB.
        let blend = |coverage: u32| {
            let channel = |shift: u32| -> u32 {
                let fg = (color.0 >> shift) & 255;
                let bg = (background.0 >> shift) & 255;
                (fg * coverage + bg * (64 - coverage) + 32) / 64
            };
            (channel(0) << 16) | (channel(8) << 8) | channel(16)
        };
        let solid = blend(64);
        let radius = f64::from(diameter) / 2.0;
        for y in 0..height {
            for x in 0..width {
                // Reflect to one corner so all four coverage masks are identical.
                let cx = x.min(width - 1 - x);
                let cy = y.min(height - 1 - y);
                if f64::from(cx) >= radius || f64::from(cy) >= radius {
                    pixels.push(solid);
                    continue;
                }
                let coverage = corner_coverage(radius, cx, cy);
                pixels.push(blend(coverage));
            }
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: pixels contains every scanline of the top-down 32-bit DIB.
        (unsafe {
            SetDIBitsToDevice(
                hdc,
                rect.left,
                rect.top,
                width as u32,
                height as u32,
                0,
                0,
                0,
                height as u32,
                pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
            )
        }) == height
    }

    #[cfg(test)]
    fn fit_candidate_text(
        text: &str,
        available: i32,
        measure: impl Fn(&str) -> Option<i32>,
    ) -> (String, i32) {
        let available = available.max(0);
        let Some(width) = measure(text).filter(|width| *width >= 0) else {
            return (String::new(), 0);
        };
        if width <= available {
            return (text.to_owned(), width);
        }
        // Only truncate display text, at Unicode scalar boundaries (never UTF-16 halves).
        // Measure each final string, including its ellipsis, with the same font.
        let mut ends: Vec<usize> = text.char_indices().map(|(offset, _)| offset).collect();
        ends.push(text.len());
        let mut low = 0;
        let mut high = ends.len();
        let mut best = (String::new(), 0);
        while low < high {
            let middle = low + (high - low) / 2;
            let display = format!("{}...", &text[..ends[middle]]);
            let Some(width) = measure(&display).filter(|width| *width >= 0) else {
                return (String::new(), 0);
            };
            if width <= available {
                best = (display, width);
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        best
    }

    fn system_popup_palette() -> PopupPalette {
        // SAFETY: These queries have no pointer arguments and read the current
        // process's system color table. They do not read Flower's config.
        unsafe {
            PopupPalette {
                background: GetSysColor(COLOR_WINDOW),
                text: GetSysColor(COLOR_WINDOWTEXT),
                highlight: GetSysColor(COLOR_HIGHLIGHT),
                highlight_text: GetSysColor(COLOR_HIGHLIGHTTEXT),
            }
        }
    }

    struct PaintGuard {
        hwnd: HWND,
        paint: PAINTSTRUCT,
    }

    impl Drop for PaintGuard {
        fn drop(&mut self) {
            // SAFETY: BeginPaint succeeded for this live window, and this guard
            // releases that paint exactly once.
            let _ = unsafe { EndPaint(self.hwnd, &self.paint) };
        }
    }

    struct PaintFont {
        hdc: HDC,
        font: HFONT,
        previous: HGDIOBJ,
    }

    impl PaintFont {
        fn new(hdc: HDC, dpi: u32) -> Option<Self> {
            Self::with_height(hdc, dpi, 18)
        }

        fn with_height(hdc: HDC, dpi: u32, height: i32) -> Option<Self> {
            // SAFETY: CreateFontW has no pointer parameters beyond the static
            // null-terminated face name, which remains valid for the call.
            let font = unsafe {
                CreateFontW(
                    -scaled(height, dpi),
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                    FONT_FACE,
                )
            };
            if font.is_invalid() {
                return None;
            }

            // SAFETY: The paint device context is live and the font handle was
            // just created. The previous object is restored in Drop.
            let previous = unsafe { SelectObject(hdc, font) };
            Some(Self {
                hdc,
                font,
                previous,
            })
        }
    }

    impl Drop for PaintFont {
        fn drop(&mut self) {
            // SAFETY: This guard owns the selected GDI font for a live paint
            // device context. Restore the previous object before deleting it.
            unsafe {
                if !self.previous.is_invalid() {
                    let _ = SelectObject(self.hdc, self.previous);
                }
                if !self.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ::from(self.font));
                }
            }
        }
    }

    fn draw_text(
        hdc: HDC,
        text: &str,
        rect: &mut RECT,
        format: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
    ) {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }

        // SAFETY: Both the paint device context and rectangle are live, and
        // `wide` remains valid for the duration of the call.
        unsafe {
            DrawTextW(hdc, &mut wide, rect, format);
        }
    }

    fn fill_rect(hdc: HDC, rect: &RECT, color: COLORREF) {
        // SAFETY: CreateSolidBrush has no pointer arguments.
        let brush: HBRUSH = unsafe { CreateSolidBrush(color) };
        if brush.is_invalid() {
            return;
        }

        // SAFETY: The device context and rectangle are live. The brush is
        // deleted below after all uses.
        unsafe {
            let _ = FillRect(hdc, rect, brush);
            let _ = DeleteObject(HGDIOBJ::from(brush));
        }
    }

    fn set_text_color(hdc: HDC, color: COLORREF) {
        // SAFETY: The paint device context remains live until EndPaint.
        unsafe {
            SetTextColor(hdc, color);
        }
    }

    fn windows_rect(rect: PopupRect) -> RECT {
        RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    /// A system COLORREF (0x00BBGGRR) as the 0x00RRGGBB colour the 32-bit DIB
    /// painters and the frame maths use.
    fn dib_color(color: u32) -> u32 {
        color.swap_bytes() >> 8
    }

    fn scaled(value: i32, dpi: u32) -> i32 {
        let dpi = if dpi == 0 { BASE_DPI } else { dpi.min(480) };
        ((i64::from(value) * i64::from(dpi) + i64::from(BASE_DPI / 2)) / i64::from(BASE_DPI)) as i32
    }
    #[cfg(test)]
    mod candidate_paint_tests {
        use super::*;
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, GetPixel, HBITMAP,
        };

        impl FrameSurface {
            fn new(hwnd: HWND) -> Self {
                let mut client = RECT::default();
                unsafe {
                    GetClientRect(hwnd, &mut client).unwrap();
                }
                Self::try_new(client).unwrap()
            }

            fn save(&self, name: &str) {
                let Some(directory) = std::env::var_os("FLOWER_POPUP_TEST_ARTIFACTS") else {
                    return;
                };
                unsafe {
                    windows::Win32::Graphics::Gdi::GdiFlush().unwrap();
                }
                let width = self.client.right;
                let height = self.client.bottom;
                let pixels = unsafe {
                    std::slice::from_raw_parts(
                        self.bits.cast::<u8>(),
                        (width * height * 4) as usize,
                    )
                };
                let mut bmp = Vec::new();
                bmp.extend_from_slice(b"BM");
                bmp.extend_from_slice(&(54 + pixels.len() as u32).to_le_bytes());
                bmp.extend_from_slice(&[0; 4]);
                bmp.extend_from_slice(&54u32.to_le_bytes());
                bmp.extend_from_slice(&40u32.to_le_bytes());
                bmp.extend_from_slice(&width.to_le_bytes());
                bmp.extend_from_slice(&(-height).to_le_bytes());
                bmp.extend_from_slice(&1u16.to_le_bytes());
                bmp.extend_from_slice(&32u16.to_le_bytes());
                bmp.extend_from_slice(&[0; 24]);
                bmp.extend_from_slice(pixels);
                let path = std::path::PathBuf::from(directory);
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join(format!("{name}.bmp")), bmp).unwrap();
            }

            fn paint(&self, hwnd: HWND) -> FrameComposition {
                let data = popup_render_data(hwnd);
                // Exactly the production contents path, including presented-frame
                // invalidation/publication through the real HWND's PopupState.
                paint_popup_contents(hwnd, self.dc, self.client, data.as_ref())
            }

            fn pixels(&self) -> Vec<u32> {
                unsafe {
                    windows::Win32::Graphics::Gdi::GdiFlush().unwrap();
                }
                let len = (self.client.right * self.client.bottom) as usize;
                unsafe { std::slice::from_raw_parts(self.bits.cast::<u32>(), len) }.to_vec()
            }
        }

        #[test]
        fn alpha_edges_are_symmetric_premultiplied_and_not_binary() {
            for dpi in [96, 120, 144, 192, 240, 480] {
                let (w, h) = (150, 80);
                let mut pixels = vec![0xffffff; w * h];
                compose_frame(&mut pixels, w, h, dpi, 0, None, None);
                assert_eq!(pixels[0], 0);
                assert_eq!(pixels[w * h / 2], 0xffffffff);
                assert!(pixels.iter().any(|p| (1..255).contains(&(p >> 24))));
                for (i, &p) in pixels.iter().enumerate() {
                    assert_eq!(p, pixels[w * h - 1 - i]);
                    assert_eq!(p, pixels[i / w * w + w - 1 - i % w]);
                    assert_eq!(p & 255, p >> 24);
                }
            }
        }

        #[test]
        fn popup_marks_only_shortcuts_and_completion_labels() {
            let plain = crate::Candidate::new("你好", "");
            assert_eq!(popup_label(8, &plain), "9. 你好");
            assert_eq!(popup_label(9, &plain), "你好");
            let c = crate::Candidate::new("你好呀", "[Flower Completion] ni'hao'ya");
            assert_eq!(popup_label(1, &c), "2. 你好呀 〔补〕");
            assert_eq!(c.text, "你好呀");
        }

        #[test]
        fn custom_skin_text_contrast() {
            fn luminance(rgb: u32) -> f64 {
                let linear = |shift: u32| {
                    let c = f64::from((rgb >> shift) & 255) / 255.;
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                linear(0) * 0.2126 + linear(8) * 0.7152 + linear(16) * 0.0722
            }
            for (skin, _) in Skin::CHOICES.into_iter().skip(1) {
                for dark in [true, false] {
                    let p = skin_palette(skin, dark);
                    for (a, b) in [(p.text, p.background), (p.highlight_text, p.highlight)] {
                        let (a, b) = (luminance(a), luminance(b));
                        assert!(
                            (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                            "{skin:?} dark={dark}"
                        );
                    }
                }
            }
        }

        fn paint_native_test_frame(hwnd: HWND) {
            FrameSurface::new(hwnd).paint(hwnd);
        }

        /// The rows of the bar's rounded corner cells, which carry their own
        /// antialiased coverage instead of full opacity.
        fn is_corner_cell(x: usize, y: usize, w: usize, h: usize, dpi: u32, bar_top: i32) -> bool {
            let radius = bar_corner_radius(w as i32, h as i32, dpi, bar_top) as usize;
            let y = y as i32;
            let in_row =
                (y >= bar_top && y < bar_top + radius as i32) || y >= h as i32 - radius as i32;
            in_row && (x < radius || x >= w - radius)
        }

        /// Writes one raw top-down 32-bit frame, alpha included, so a reviewer
        /// can see exactly which pixels the frame claims: the bar, the artwork
        /// silhouette above it, and nothing else.
        fn save_frame(name: &str, pixels: &[u32], w: usize, h: usize) {
            let Some(directory) = std::env::var_os("FLOWER_POPUP_TEST_ARTIFACTS") else {
                return;
            };
            let bytes = unsafe {
                std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4)
            };
            let mut bmp = Vec::with_capacity(54 + bytes.len());
            bmp.extend_from_slice(b"BM");
            bmp.extend_from_slice(&(54 + bytes.len() as u32).to_le_bytes());
            bmp.extend_from_slice(&[0; 4]);
            bmp.extend_from_slice(&54u32.to_le_bytes());
            bmp.extend_from_slice(&40u32.to_le_bytes());
            bmp.extend_from_slice(&(w as i32).to_le_bytes());
            bmp.extend_from_slice(&(-(h as i32)).to_le_bytes());
            bmp.extend_from_slice(&1u16.to_le_bytes());
            bmp.extend_from_slice(&32u16.to_le_bytes());
            bmp.extend_from_slice(&[0; 24]);
            bmp.extend_from_slice(bytes);
            let path = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(format!("{name}.bmp")), bmp).unwrap();
        }

        /// Frame-level contract shared by the popup's window region and the
        /// composed preview frame: only the candidate bar and the skin artwork
        /// silhouette above it are opaque, and every pixel is premultiplied.
        fn assert_composed_frame(
            label: &str,
            frame: &[u32],
            w: usize,
            h: usize,
            dpi: u32,
            composition: FrameComposition,
        ) {
            assert_eq!(frame.len(), w * h, "{label}: frame size");
            let mut silhouette = 0;
            for y in 0..h {
                for x in 0..w {
                    let pixel = frame[y * w + x];
                    let alpha = pixel >> 24;
                    for shift in [0, 8, 16] {
                        assert!(
                            (pixel >> shift) & 255 <= alpha,
                            "{label}: not premultiplied at {x},{y}"
                        );
                    }
                    if (y as i32) < composition.bar_top {
                        let covered = composition
                            .art
                            .is_some_and(|art| art_covers(&art, x as i32, y as i32));
                        if covered {
                            silhouette += 1;
                            assert_eq!(
                                alpha, 255,
                                "{label}: the artwork silhouette is not solid at {x},{y}"
                            );
                        } else {
                            assert_eq!(
                                pixel, 0,
                                "{label}: the rise above the bar stayed visible at {x},{y}"
                            );
                        }
                    } else if !is_corner_cell(x, y, w, h, dpi, composition.bar_top) {
                        assert_eq!(
                            alpha, 255,
                            "{label}: the candidate bar is not opaque at {x},{y}"
                        );
                    }
                }
            }
            if let Some(art) = composition.art {
                let mut expected = 0;
                for y in 0..composition.bar_top.clamp(0, h as i32) {
                    for x in 0..w as i32 {
                        expected += usize::from(art_covers(&art, x, y));
                    }
                }
                assert_eq!(
                    silhouette, expected,
                    "{label}: the frame lost or gained artwork pixels above the bar"
                );
                if composition.bar_top > 0 {
                    assert!(silhouette > 0, "{label}: no artwork above the bar");
                }
            }
        }

        /// Asset geometry of a cat skin: source size plus the row of the
        /// asset's body bottom edge, with the paw band below it.
        fn cat_asset_geometry(skin: Skin) -> (i32, i32, i32) {
            match skin {
                Skin::WavingCat => (
                    WAVING_CAT_ART_SIZE.0,
                    WAVING_CAT_ART_SIZE.1,
                    WAVING_CAT_BODY_BOTTOM,
                ),
                Skin::SilverCat => (
                    SILVER_CAT_ART_SIZE.0,
                    SILVER_CAT_ART_SIZE.1,
                    SILVER_CAT_BODY_BOTTOM,
                ),
                _ => unreachable!("{skin:?} carries no cat artwork"),
            }
        }

        /// A cat's visible paws rest on the bar's top edge and stop short of
        /// the 8 logical pixel text inset.
        #[allow(clippy::too_many_arguments)]
        fn assert_cat_paws(
            label: &str,
            frame: &[u32],
            w: usize,
            h: usize,
            dpi: u32,
            skin: Skin,
            composition: FrameComposition,
            art: CatArt,
            background: u32,
        ) {
            let columns = art.left.max(0)..(art.left + art.width).min(w as i32);
            let (_, source_height, body_bottom) = cat_asset_geometry(skin);
            let overlap = paw_overlap(source_height, body_bottom, composition.bar_top);
            let inset = scaled(8, dpi);
            let mut paws = 0;
            for y in composition.bar_top..(composition.bar_top + overlap).min(h as i32) {
                for x in columns.clone() {
                    if frame[y as usize * w + x as usize] & 0x00ff_ffff != background {
                        paws += 1;
                    }
                }
            }
            assert!(
                paws > 0,
                "{label}: the {skin:?} cat's paws must cover the bar's top edge"
            );
            for y in (composition.bar_top + overlap)..(composition.bar_top + inset).min(h as i32) {
                for x in columns.clone() {
                    let pixel = frame[y as usize * w + x as usize] & 0x00ff_ffff;
                    for shift in [0, 8, 16] {
                        assert!(
                            ((pixel >> shift) & 255).abs_diff((background >> shift) & 255) <= 8,
                            "{label}: artwork reached the candidate text inset at {x},{y}"
                        );
                    }
                }
            }
            assert!(
                composition.bar_top + overlap < composition.bar_top + inset,
                "{label}: the paw overlap must stay inside the top text inset"
            );
        }

        /// Reads a region back as merged intervals on every row of a client of
        /// `width` x `height` pixels.
        fn region_rows(region: HRGN, width: i32, height: i32) -> Vec<Vec<(i32, i32)>> {
            use windows::Win32::Graphics::Gdi::GetRegionData;
            let mut rows = vec![Vec::<(i32, i32)>::new(); height.max(0) as usize];
            // SAFETY: A null buffer asks `GetRegionData` for its own byte count.
            let size = unsafe { GetRegionData(region, 0, None) };
            if size == 0 {
                return rows;
            }
            let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
            // SAFETY: `buffer` is at least the byte count just requested, and
            // Windows writes at most that much into it.
            if unsafe { GetRegionData(region, size, Some(buffer.as_mut_ptr().cast())) } == 0 {
                return rows;
            }
            // RGNDATAHEADER is five 32-bit fields and a RECT bound, then RECTs.
            let count = buffer[2] as usize;
            let rects = buffer.as_ptr().cast::<u8>().wrapping_add(32).cast::<RECT>();
            for index in 0..count {
                // SAFETY: `GetRegionData` wrote exactly `count` rectangles after
                // the header.
                let rect = unsafe { *rects.add(index) };
                for y in rect.top.max(0)..rect.bottom.min(height) {
                    rows[y as usize].push((rect.left.max(0), rect.right.min(width)));
                }
            }
            for row in &mut rows {
                row.sort_unstable();
                let mut merged = Vec::<(i32, i32)>::new();
                for run in row.drain(..) {
                    match merged.last_mut() {
                        Some(last) if run.0 <= last.1 => last.1 = last.1.max(run.1),
                        _ => merged.push(run),
                    }
                }
                *row = merged;
            }
            rows
        }

        /// The intervals of the artwork that are visible on one row above the bar.
        fn art_row_runs(art: Option<CatArt>, y: i32, width: i32) -> Vec<(i32, i32)> {
            let mut runs = Vec::new();
            let Some(art) = art else {
                return runs;
            };
            let mut x = 0;
            while x < width {
                if !art_covers(&art, x, y) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < width && art_covers(&art, x, y) {
                    x += 1;
                }
                runs.push((start, x));
            }
            runs
        }

        /// The region's contract: above the bar exactly the artwork's visible
        /// pixels, and below it one solid interval per row, cut only by the
        /// bar's rounded corners.
        fn assert_region_shape(
            label: &str,
            rows: &[Vec<(i32, i32)>],
            width: i32,
            height: i32,
            composition: FrameComposition,
        ) {
            assert_eq!(rows.len(), height as usize, "{label}: region rows");
            let bar_top = composition.bar_top.clamp(0, height);
            let radius = bar_corner_radius(width, height, composition.dpi, bar_top);
            for y in 0..bar_top {
                assert_eq!(
                    rows[y as usize],
                    art_row_runs(composition.art, y, width),
                    "{label}: row {y} above the bar is not the cat silhouette"
                );
            }
            let inset = |y: i32| -> i32 { rows[y as usize].first().map_or(0, |run| run.0) };
            for y in bar_top..height {
                let row = &rows[y as usize];
                assert_eq!(row.len(), 1, "{label}: row {y} of the bar is not one run");
                let (left, right) = row[0];
                assert_eq!(
                    right,
                    width - left,
                    "{label}: row {y} of the bar is cut on one side only"
                );
                assert!(
                    (0..=radius).contains(&left),
                    "{label}: row {y} is cut by {left} pixels, more than the corner radius {radius}"
                );
                // Every row the corners do not reach is the full bar width.
                let gap = (y - bar_top).min(height - 1 - y);
                if gap >= radius {
                    assert_eq!(left, 0, "{label}: row {y} of the bar is cut");
                }
                // The two corners are the same shape, and the cut shrinks
                // monotonically as the row moves away from the bar's edge.
                assert_eq!(
                    left,
                    inset(height - 1 - (y - bar_top)),
                    "{label}: row {y} of the bar is not mirrored"
                );
                if y > bar_top && y - bar_top <= radius {
                    assert!(
                        inset(y - 1) >= left,
                        "{label}: row {y} of the bar narrows away from its edge"
                    );
                }
            }
            // The outermost row of each corner is the one that is cut most.
            if radius > 0 && bar_top < height {
                for y in [bar_top, height - 1] {
                    let cut = inset(y);
                    assert!(
                        (radius - 1..=radius).contains(&cut),
                        "{label}: the bar's corner at row {y} is cut by {cut}, not {radius}"
                    );
                }
            }
        }

        fn pump_popup_messages() {
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, MSG, PM_REMOVE,
            };
            let mut message = MSG::default();
            // SAFETY: this only drains messages of the calling thread, and each
            // message is dispatched to the live window it was posted to.
            unsafe {
                while PeekMessageW(&mut message, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
        }

        /// Reads one screen rectangle, top-down, 0x00RRGGBB per pixel.
        fn capture_screen(rect: PopupRect) -> Option<Vec<u32>> {
            use windows::Win32::Graphics::Gdi::{CreateCompatibleBitmap, ROP_CODE};
            let (w, h) = (rect.width(), rect.height());
            if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 4 * 1024 * 1024 {
                return None;
            }
            // SAFETY: every handle below is created here and released before
            // returning; the capture reads the live desktop once.
            unsafe {
                let screen = GetDC(HWND::default());
                if screen.is_invalid() {
                    return None;
                }
                let memory = CreateCompatibleDC(screen);
                if memory.is_invalid() {
                    let _ = ReleaseDC(HWND::default(), screen);
                    return None;
                }
                let bitmap = CreateCompatibleBitmap(screen, w, h);
                if bitmap.is_invalid() {
                    let _ = DeleteDC(memory);
                    let _ = ReleaseDC(HWND::default(), screen);
                    return None;
                }
                let previous = SelectObject(memory, bitmap);
                // CAPTUREBLT also includes layered windows in the copy, so no
                // window style of this desktop can be missing from a capture.
                let copied = BitBlt(
                    memory,
                    0,
                    0,
                    w,
                    h,
                    screen,
                    rect.left,
                    rect.top,
                    ROP_CODE(SRCCOPY.0 | 0x4000_0000),
                )
                .is_ok();
                let mut pixels = Vec::new();
                if copied {
                    pixels.reserve((w * h) as usize);
                    for y in 0..h {
                        for x in 0..w {
                            pixels.push(GetPixel(memory, x, y).0 & 0x00ff_ffff);
                        }
                    }
                }
                let _ = SelectObject(memory, previous);
                let _ = DeleteObject(bitmap);
                let _ = DeleteDC(memory);
                let _ = ReleaseDC(HWND::default(), screen);
                copied.then_some(pixels)
            }
        }

        /// An unverifiable desktop capture must never read as a passing
        /// assertion. Every early exit here prints an explicit SKIPPED line, and
        /// `FLOWER_POPUP_REAL_CAPTURE` turns it into a failure so the evidence
        /// cannot be claimed as verified when it was not produced.
        fn skip_real_capture(reason: &str) {
            if std::env::var_os("FLOWER_POPUP_REAL_CAPTURE").is_some() {
                panic!("real popup capture unavailable: {reason}");
            }
            println!("real popup capture SKIPPED (not verified): {reason}");
        }

        /// The real thing on a real desktop: above the candidate bar only the
        /// cat's own pixels may be drawn. Every other pixel there has to show
        /// the desktop underneath, never a blank band. The popup is an ordinary
        /// window, so a screen copy really contains it.
        ///
        /// `capture_screen` reads COLORREF words (0x00BBGGRR) while a saved
        /// frame is a 32-bit BI_RGB DIB (0x00RRGGBB), so the capture's two
        /// channels swap once on the way to the artifact.
        fn save_capture(name: &str, pixels: &[u32], w: usize, h: usize) {
            let opaque: Vec<u32> = pixels
                .iter()
                .map(|pixel| (pixel.swap_bytes() >> 8) | 0xff00_0000)
                .collect();
            save_frame(name, &opaque, w, h);
        }

        /// The desktop scale this process sees. A DPI-unaware process gets
        /// virtual window coordinates, while the screen device context it reads
        /// holds physical pixels, so a capture is scaled and mapped back.
        fn screen_capture_scale() -> f64 {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
            };
            // SAFETY: both queries have no pointer arguments.
            let (virtual_w, virtual_h) =
                unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            // A DPI-unaware process reports the virtual size, so the same query
            // on a per-monitor aware thread reports the physical one. The
            // context is restored before this function returns.
            // SAFETY: the switch lasts for two plain queries and the previous
            // context is put back immediately.
            let (physical_w, physical_h) = unsafe {
                use windows::Win32::UI::HiDpi::{
                    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                };
                let previous =
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let size = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                let _ = SetThreadDpiAwarenessContext(previous);
                size
            };
            if physical_w <= 0 || physical_h <= 0 || virtual_w <= 0 || virtual_h <= 0 {
                return 1.0;
            }
            let horizontal = f64::from(physical_w) / f64::from(virtual_w);
            let vertical = f64::from(physical_h) / f64::from(virtual_h);
            if (horizontal - vertical).abs() > 0.01 {
                return 1.0;
            }
            horizontal
        }

        /// The screen rectangle a virtual window rectangle occupies.
        fn physical_rect(rect: PopupRect, scale: f64) -> PopupRect {
            let map = |value: i32| (f64::from(value) * scale).round() as i32;
            PopupRect::new(
                map(rect.left),
                map(rect.top),
                map(rect.right),
                map(rect.bottom),
            )
        }

        /// Keep the real popup above a flat, non-activating background. A live
        /// desktop behind the cutout can change between the two captures.
        struct CaptureBackdrop(HWND);

        impl Drop for CaptureBackdrop {
            fn drop(&mut self) {
                // SAFETY: created and destroyed on the same test thread.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        fn capture_backdrop(popup: HWND) -> CaptureBackdrop {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowRect, HWND_TOPMOST, WINDOW_STYLE,
            };
            const SS_GRAYRECT: WINDOW_STYLE = WINDOW_STYLE(5);
            let mut rect = RECT::default();
            // SAFETY: the test owns both windows. No input focus or owner
            // relationship is needed, and hiding the popup leaves the base up.
            unsafe {
                GetWindowRect(popup, &mut rect).unwrap();
                let backdrop = CaptureBackdrop(
                    CreateWindowExW(
                        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                        windows::core::w!("STATIC"),
                        PCWSTR::null(),
                        WS_POPUP | SS_GRAYRECT,
                        rect.left - 12,
                        rect.top - 12,
                        rect.right - rect.left + 24,
                        rect.bottom - rect.top + 24,
                        HWND::default(),
                        HMENU::default(),
                        HINSTANCE::default(),
                        None,
                    )
                    .unwrap(),
                );
                SetWindowPos(
                    backdrop.0,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
                .unwrap();
                let _ = windows::Win32::Graphics::Gdi::UpdateWindow(backdrop.0);
                backdrop
            }
        }

        fn capture_real_popup_case(
            name: &str,
            skin: Skin,
            theme: Theme,
            words: &[&str],
            page: usize,
            page_count: usize,
        ) {
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            snapshot.candidates = words
                .iter()
                .map(|word| crate::Candidate::new(*word, ""))
                .collect();
            snapshot.highlighted = Some(0);
            snapshot.page = page;
            snapshot.page_count = page_count;
            popup.update_snapshot(&snapshot).unwrap();
            popup.set_appearance(theme, skin).unwrap();
            popup.show_at(PopupRect::new(24, 620, 26, 644)).unwrap();
            let _backdrop = capture_backdrop(popup.hwnd);
            // Raise the popup over the backdrop and repaint the frame.
            // SAFETY: this is the test's own live popup.
            unsafe {
                let _ = SetWindowPos(
                    popup.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = InvalidateRect(popup.hwnd, None, TRUE);
                let _ = windows::Win32::Graphics::Gdi::UpdateWindow(popup.hwnd);
            }
            for _ in 0..10 {
                pump_popup_messages();
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            let presented = {
                let state = popup.state.as_ref().unwrap().borrow();
                state
                    .presented
                    .as_ref()
                    .map(|frame| (state.dpi, frame.client, frame.window))
            };
            let Some((dpi, client, window)) = presented else {
                skip_real_capture(&format!(
                    "{name}: the popup has no painted frame after show_at"
                ));
                popup.hide();
                popup.destroy().unwrap();
                return;
            };
            let layout = PopupLayout::new_with_skin(
                &snapshot,
                dpi,
                PopupSize::new(client.width(), client.height()),
                None,
                skin,
            );
            let composition = layout_composition(skin, dpi, &layout);
            let bar_top = composition.bar_top.clamp(0, client.height());
            let visible_before = popup.is_visible();
            let scale = screen_capture_scale();
            let shot = physical_rect(window, scale);
            let Some(shown) = capture_screen(shot) else {
                skip_real_capture(&format!(
                    "{name}: the screen rectangle with the popup could not be captured"
                ));
                popup.hide();
                popup.destroy().unwrap();
                return;
            };
            // Bound the optional context image to the test backdrop.
            let area = physical_rect(
                PopupRect::new(
                    (window.left - 8).max(0),
                    (window.top - 8).max(0),
                    window.right + 8,
                    window.bottom + 8,
                ),
                scale,
            );
            let context =
                std::env::var_os("FLOWER_POPUP_TEST_ARTIFACTS").and_then(|_| capture_screen(area));
            popup.hide();
            pump_popup_messages();
            std::thread::sleep(std::time::Duration::from_millis(60));
            let Some(hidden) = capture_screen(shot) else {
                skip_real_capture(&format!(
                    "{name}: the bare desktop rectangle could not be captured"
                ));
                popup.destroy().unwrap();
                return;
            };
            let (w, h) = (shot.width() as usize, shot.height() as usize);
            save_capture(&format!("real-window-{name}"), &shown, w, h);
            save_capture(&format!("real-window-{name}-desktop"), &hidden, w, h);
            if let Some(context) = context {
                save_capture(
                    &format!("real-window-{name}-context"),
                    &context,
                    area.width() as usize,
                    area.height() as usize,
                );
            }
            // The client cell one physical screen pixel belongs to.
            let cell = |x: usize, y: usize| -> (i32, i32) {
                (
                    ((f64::from(shot.left) + x as f64 + 0.5) / scale).floor() as i32 - window.left,
                    ((f64::from(shot.top) + y as f64 + 0.5) / scale).floor() as i32 - window.top,
                )
            };
            let covered =
                |x: i32, y: i32| composition.art.is_some_and(|art| art_covers(&art, x, y));
            // Only cells whose whole neighbourhood lies on one side of the
            // region's edge are compared: the desktop stretches a DPI-unaware
            // window, so a cut edge bleeds into the neighbouring cells by one
            // screen pixel, which is `scale` virtual pixels plus the mapping's
            // own rounding.
            let halo = scale.ceil() as i32 + 1;
            let empty_above = |x: i32, y: i32| {
                (-halo..=halo).all(|dy| {
                    (-halo..=halo).all(|dx| {
                        let (nx, ny) = (x + dx, y + dy);
                        ny < bar_top && !covered(nx, ny)
                    })
                })
            };
            let solid_bar = |x: i32, y: i32| {
                (-1..=1).all(|dy| {
                    (-1..=1).all(|dx| {
                        let (nx, ny) = (x + dx, y + dy);
                        nx >= 0
                            && nx < client.width()
                            && ny >= bar_top
                            && ny < client.height()
                            && !is_corner_cell(
                                nx as usize,
                                ny as usize,
                                client.width() as usize,
                                client.height() as usize,
                                dpi,
                                bar_top,
                            )
                    })
                })
            };
            let (mut stray, mut cat, mut cat_changed, mut bar, mut bar_changed) = (0, 0, 0, 0, 0);
            let mut stray_cells: Vec<(i32, i32)> = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let (cx, cy) = cell(x, y);
                    let differs = shown[y * w + x] != hidden[y * w + x];
                    if empty_above(cx, cy) {
                        stray += usize::from(differs);
                        if differs && stray_cells.len() < 8 {
                            stray_cells.push((cx, cy));
                        }
                    } else if covered(cx, cy) && cy < bar_top {
                        cat += 1;
                        cat_changed += usize::from(differs);
                    } else if solid_bar(cx, cy) {
                        bar += 1;
                        bar_changed += usize::from(differs);
                    }
                }
            }
            println!(
                "real popup {name}: scale={scale:.2}, bar {bar_changed}/{bar} differs, \
                 cat {cat_changed}/{cat} differs, {stray} stray pixels above the bar \
                 (bar_top={bar_top}, cells={stray_cells:?})"
            );
            // The candidate bar is really on screen. Without it this session
            // cannot show the window at all, so nothing below is evidence.
            if bar_changed * 4 < bar {
                skip_real_capture(&format!(
                    "{name}: the candidate bar never reached this desktop capture \
                     ({bar_changed} of {bar} bar pixels differ, dpi={dpi}, bar_top={bar_top}, \
                      scale={scale}, window={window:?}, client={client:?}, \
                      visible={visible_before})"
                ));
                popup.destroy().unwrap();
                return;
            }
            // Above the bar every pixel the cat does not cover is cut away by
            // the window region, so it must still be the bare desktop.
            assert_eq!(
                stray, 0,
                "{name}: the popup changed {stray} pixels above its candidate bar that \
                 the cat does not cover"
            );
            if composition.art.is_some() && bar_top > 0 {
                assert!(
                    cat > 0 && cat_changed * 20 >= cat,
                    "{name}: the cat never reached this desktop capture \
                     ({cat_changed} of {cat} cat pixels differ)"
                );
            }
            popup.destroy().unwrap();
        }

        /// Every skin, both themes and a narrow popup, captured from the real
        /// desktop.
        #[test]
        fn real_window_shows_only_the_cat_above_the_candidate_bar() {
            let two = ["你好", "您好"];
            let wide = ["你好", "您好", "你们", "你"];
            let narrow = ["一"];
            for (name, skin, theme, words, page, page_count) in [
                (
                    "silver-light",
                    Skin::SilverCat,
                    Theme::Light,
                    &two[..],
                    0,
                    1,
                ),
                ("silver-dark", Skin::SilverCat, Theme::Dark, &two[..], 0, 1),
                (
                    "waving-light",
                    Skin::WavingCat,
                    Theme::Light,
                    &wide[..],
                    0,
                    1,
                ),
                ("waving-dark", Skin::WavingCat, Theme::Dark, &wide[..], 0, 1),
                (
                    "first-light-light",
                    Skin::FirstLight,
                    Theme::Light,
                    &two[..],
                    0,
                    1,
                ),
                (
                    "first-light-dark",
                    Skin::FirstLight,
                    Theme::Dark,
                    &two[..],
                    0,
                    1,
                ),
                (
                    "first-light-narrow",
                    Skin::FirstLight,
                    Theme::Light,
                    &narrow[..],
                    1,
                    2,
                ),
                (
                    "silver-narrow",
                    Skin::SilverCat,
                    Theme::Light,
                    &narrow[..],
                    1,
                    2,
                ),
                (
                    "waving-narrow",
                    Skin::WavingCat,
                    Theme::Light,
                    &narrow[..],
                    1,
                    2,
                ),
            ] {
                capture_real_popup_case(name, skin, theme, words, page, page_count);
            }
        }
        /// A single one-character candidate is the narrowest popup the engine
        /// produces: both width gates (skin artwork at 100 logical pixels, page
        /// column at 240) sit above it. The window has to be sized to the very
        /// layout paint recomputes from that client size, otherwise the placement
        /// reserves rows the paint then fills with an opaque blank band.
        #[test]
        fn narrow_single_candidate_never_reserves_or_paints_a_blank_band() {
            let narrow = |page: usize, page_count: usize| {
                let mut snapshot = long_snapshot();
                snapshot.candidates = vec![crate::engine::Candidate::new("一", "")];
                snapshot.highlighted = Some(0);
                snapshot.page = page;
                snapshot.page_count = page_count;
                snapshot
            };
            let work = PopupSize::new(2048, 1152);
            // Widths on both sides of the two gates: one, two and six characters.
            let word_sets: Vec<Vec<&str>> = vec![
                vec!["一"],
                vec!["你好"],
                vec!["一", "以"],
                vec!["你好", "您好"],
                vec!["你好啦吗的呢", "你好啦吗的呢"],
                vec!["你好", "您好", "你们", "你", "拟", "泥", "呢"],
            ];
            for (skin, name_zh) in Skin::CHOICES {
                for dpi in [96, 144, 192] {
                    for words in &word_sets {
                        for (page, page_count) in [(0usize, 1usize), (1, 2)] {
                            let mut snapshot = long_snapshot();
                            snapshot.candidates = words
                                .iter()
                                .map(|word| crate::engine::Candidate::new(*word, ""))
                                .collect();
                            snapshot.highlighted = Some(0);
                            snapshot.page = page;
                            snapshot.page_count = page_count;
                            let label = format!("{name_zh}-{dpi}-p{page}-{}", words.len());
                            let settled =
                                PopupLayout::settled_with_skin(&snapshot, dpi, work, None, skin);
                            // The settled size is what `show_at` hands to
                            // SetWindowPos; painting that client size must reach
                            // every one of the same decisions.
                            let painted = PopupLayout::new_with_skin(
                                &snapshot,
                                dpi,
                                settled.size,
                                None,
                                skin,
                            );
                            assert_eq!(
                                painted.size, settled.size,
                                "{label}: the client size is not a settled layout"
                            );
                            assert_eq!(
                                painted.cat_rise, settled.cat_rise,
                                "{label}: bar top differs between show and paint"
                            );
                            assert_eq!(
                                painted.viewport, settled.viewport,
                                "{label}: viewport differs between show and paint"
                            );
                            assert_eq!(
                                painted.candidates.candidates, settled.candidates.candidates,
                                "{label}: candidate rows differ between show and paint"
                            );
                            assert_eq!(
                                painted.candidates.settings_button,
                                settled.candidates.settings_button,
                                "{label}: gear differs between show and paint"
                            );
                            // A single row of candidates plus its rise, never more.
                            let bar_rows = scaled(8, dpi) + scaled(30, dpi) + scaled(4, dpi);
                            assert_eq!(
                                settled.size.height,
                                bar_rows + settled.cat_rise,
                                "{label}: the popup reserves rows it will not draw"
                            );
                            if settled.cat_rise == 0 {
                                assert!(
                                    cat_art(skin, dpi, &settled).is_none(),
                                    "{label}: artwork without a rise"
                                );
                            }
                        }
                    }
                }
            }
            // The narrowest shape in detail: no rise, no page column, no band.
            for (skin, name_zh) in Skin::CHOICES {
                for dpi in [96, 144, 192] {
                    let snapshot = narrow(1, 2);
                    let label = format!("{name_zh}-{dpi}");
                    let settled = PopupLayout::settled_with_skin(&snapshot, dpi, work, None, skin);
                    assert!(
                        settled.size.width < scaled(100, dpi),
                        "{label}: this case is meant to sit below the width gate"
                    );
                    assert_eq!(
                        settled.cat_rise, 0,
                        "{label}: a narrow popup reserved artwork rows"
                    );
                    assert_eq!(
                        settled.size.height,
                        scaled(8, dpi) + scaled(30, dpi) + scaled(4, dpi),
                        "{label}: a narrow popup kept a blank band"
                    );
                    let settings_width = scaled(32, dpi).min(settled.size.width - 1);
                    assert_eq!(
                        settled.size.width,
                        settled.candidates.size.width + settings_width,
                        "{label}: a narrow popup reserved a page column"
                    );
                }
            }
            // And through the real window at this machine's DPI.
            for (skin, name_zh) in Skin::CHOICES {
                for (theme_name, theme) in [("light", Theme::Light), ("dark", Theme::Dark)] {
                    let mut popup = CandidatePopupWindow::new().unwrap();
                    let snapshot = narrow(1, 2);
                    popup.update_snapshot(&snapshot).unwrap();
                    popup.set_appearance(theme, skin).unwrap();
                    popup.show_at(PopupRect::new(10, 10, 11, 30)).unwrap();
                    let dpi = popup.state.as_ref().unwrap().borrow().dpi;
                    let label = format!("narrow-{name_zh}-{theme_name}-{dpi}");
                    let surface = FrameSurface::new(popup.hwnd);
                    let composition = surface.paint(popup.hwnd);
                    let (w, h) = (
                        surface.client.right as usize,
                        surface.client.bottom as usize,
                    );
                    assert_eq!(
                        composition.bar_top, 0,
                        "{label}: the bar must start at the client top"
                    );
                    assert_eq!(
                        h as i32,
                        scaled(8, dpi) + scaled(30, dpi) + scaled(4, dpi),
                        "{label}: the window is taller than its candidate bar"
                    );
                    assert!(
                        composition.art.is_none(),
                        "{label}: artwork without a reserved rise"
                    );
                    let mut frame = surface.pixels();
                    compose_frame(
                        &mut frame,
                        w,
                        h,
                        dpi,
                        composition.bar_top,
                        composition.art,
                        None,
                    );
                    assert_composed_frame(&label, &frame, w, h, dpi, composition);
                    save_frame(
                        &format!("narrow-{theme_name}-{dpi}-{name_zh}"),
                        &frame,
                        w,
                        h,
                    );
                    let (first, button, bar_top) = {
                        let state = popup.state.as_ref().unwrap().borrow();
                        let frame = state.presented.as_ref().expect("presented frame");
                        (
                            frame.candidates.candidates[0],
                            frame.candidates.settings_button.unwrap(),
                            frame.bar_top,
                        )
                    };
                    assert_eq!(bar_top, 0, "{label}: presented bar top");
                    // Every painted target sits at or below the bar top, and the
                    // frame's own hit test agrees with it.
                    assert!(first.top >= bar_top);
                    assert!(button.top >= bar_top);
                    assert!(matches!(
                        popup_action_at(
                            popup.hwnd,
                            PopupPoint {
                                x: first.left + 1,
                                y: first.top + 1
                            }
                        ),
                        Some(CandidatePopupAction::Select { index: 0, .. })
                    ));
                    assert!(settings_at(
                        popup.hwnd,
                        PopupPoint {
                            x: button.left + 1,
                            y: button.top + 1
                        }
                    ));
                    popup.destroy().unwrap();
                }
            }
        }

        #[test]
        fn native_own_hwnd_short_long_and_gear_artifacts() {
            for (name, words) in [
                ("short", vec!["你好", "您好", "你们", "你", "拟", "泥", "呢"]),
                ("long", vec!["这是普通完整句候选需要保留全部最后尾字这是普通完整句候选需要保留全部最后尾字",
                    "这是唯一纠正完整句候选同样不能丢失最后尾字这是唯一纠正完整句候选同样不能丢失最后尾字",
                    "这是", "普通", "完整", "字", "词"]),
            ] {
                for (skin, name_zh) in Skin::CHOICES {
                    for (theme_name, theme) in [("light", Theme::Light), ("dark", Theme::Dark)] {
                      let theme_name = if skin == Skin::FirstLight {theme_name.to_owned()} else {format!("{name_zh}-{theme_name}")};
                      for dpi in [96, 144, 192] {
                        let mut popup = CandidatePopupWindow::new().unwrap();
                        let mut snapshot = long_snapshot();
                        snapshot.candidates = words.iter().map(|w| crate::engine::Candidate::new(*w, "")).collect();
                        snapshot.highlighted = Some(0);
                        if name == "short" { snapshot.page = 0; }
                        popup.update_snapshot(&snapshot).unwrap();
                        popup.set_appearance(theme, skin).unwrap();
                        popup.show_at(PopupRect::new(10, 10, 11, 30)).unwrap();
                        let rise = if matches!(skin, Skin::WavingCat | Skin::SilverCat) {
                            scaled(60, dpi)
                        } else {
                            0
                        };
                        let size = PopupLayout::settled_with_skin(
                            &snapshot,
                            dpi,
                            PopupSize::new(4000, 2000),
                            None,
                            skin,
                        )
                        .size;
                        if name == "short" {
                            assert_eq!(
                                size.height,
                                scaled(8, dpi) + scaled(30, dpi) + scaled(4, dpi) + rise
                            );
                        }
                        // Only wrap the long fixture. Capture short pages at their real size.
                        unsafe { SetWindowPos(popup.hwnd, HWND::default(), 0, 0,
                            if name == "long" { 720 } else { size.width },
                            if name == "long" { 300 } else { size.height },
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE).unwrap(); }
                        popup.state.as_ref().unwrap().borrow_mut().dpi = dpi;
                        let mut surface = FrameSurface::new(popup.hwnd);
                        let composition = surface.paint(popup.hwnd);
                        let label = format!("{name}-{theme_name}-{dpi}");
                        assert_eq!(composition.bar_top, rise, "{label}: bar top");
                        let (w, h) = (
                            surface.client.right as usize,
                            surface.client.bottom as usize,
                        );
                        let mut frame = surface.pixels();
                        compose_frame(
                            &mut frame,
                            w,
                            h,
                            dpi,
                            composition.bar_top,
                            composition.art,
                            None,
                        );
                        assert_composed_frame(&label, &frame, w, h, dpi, composition);
                        save_frame(&format!("composed-{name}-{theme_name}-{dpi}"), &frame, w, h);
                        if let Some(art) = composition.art.filter(|_| {
                            matches!(skin, Skin::WavingCat | Skin::SilverCat)
                        }) {
                            let (_, palette) = Appearance { theme, skin }.resolve();
                            assert_cat_paws(
                                &label,
                                &frame,
                                w,
                                h,
                                dpi,
                                skin,
                                composition,
                                art,
                                palette.background.swap_bytes() >> 8,
                            );
                        }
                        let back_buffer = FrameSurface::new(popup.hwnd);
                        assert!(surface.copy_to_at(back_buffer.dc, 0, 0), "opaque candidate copy failed");
                        assert!(surface.finish(composition, Some(0xf4f6f8)));
                        let button = {
                            let state = popup.state.as_ref().unwrap().borrow();
                            let frame = state.presented.as_ref().unwrap();
                            assert!(!frame.candidates.candidates.is_empty(), "candidate screenshot must not be an empty fail-closed frame");
                            if name == "short" {
                                assert_eq!(frame.candidates.candidates.len(), snapshot.candidates.len());
                            }
                            let button = frame.candidates.settings_button.unwrap();
                            assert_eq!(button.right, frame.client.right);
                            // The settings column is centred in the candidate bar,
                            // never in the transparent rise above it.
                            let body_top = frame.client.top + frame.bar_top;
                            assert!(
                                (button.top - body_top - (frame.client.bottom - button.bottom))
                                    .abs()
                                    <= 1
                            );
                            assert!(frame.candidates.candidates.iter().all(|r| r.right <= button.left));
                            button
                        };
                        let point = PopupPoint { x: button.left + 1, y: button.top + 1 };
                        assert!(settings_at(popup.hwnd, point));
                        surface.save(&format!("own-hwnd-{name}-{theme_name}-{dpi}"));
                        if name == "long" {
                            popup.state.as_ref().unwrap().borrow_mut().scroll_offset = Some(i32::MAX);
                            assert!(!settings_at(popup.hwnd, point), "old scroll frame is stale");
                            let composition = surface.paint(popup.hwnd);
                            assert!(surface.finish(composition, Some(0xf4f6f8)));
                            let state = popup.state.as_ref().unwrap().borrow();
                            assert_eq!(state.presented.as_ref().unwrap().candidates.settings_button, Some(button));
                            drop(state);
                            assert!(settings_at(popup.hwnd, point));
                            surface.save(&format!("own-hwnd-{name}-scroll-{theme_name}-{dpi}"));
                        }
                        popup.destroy().unwrap();
                      }
                    }
                }
            }
        }

        #[test]
        fn fixed_seven_natural_flow_preserves_every_label_and_index() {
            let mut snapshot = long_snapshot();
            snapshot.candidates = [
                "这是普通完整候选句尾字",
                "这是唯一纠正完整候选句尾字",
                "测试",
                "自然",
                "候选",
                "字",
                "词",
            ]
            .into_iter()
            .map(|text| crate::engine::Candidate::new(text, ""))
            .collect();
            snapshot.highlighted = None;
            for dpi in [96, 144, 192] {
                for width in [240, 720, 1800] {
                    let layout = PopupLayout::new(
                        &snapshot,
                        dpi,
                        PopupSize::new(width, scaled(2000, dpi)),
                        None,
                    );
                    assert_eq!(layout.full_rows.len(), 7);
                    assert_eq!(layout.max_scroll, 0);
                    for (index, (row, lines)) in
                        layout.full_rows.iter().zip(&layout.lines).enumerate()
                    {
                        assert_eq!(
                            lines.concat(),
                            format!(
                                "{}. {}",
                                index + 1,
                                snapshot.candidates[index].display_text()
                            )
                        );
                        assert_eq!(
                            layout.candidates.hit_test(
                                &snapshot,
                                PopupPoint {
                                    x: row.left,
                                    y: row.top
                                }
                            ),
                            Some(CandidatePopupAction::Select {
                                revision: snapshot.revision,
                                page: snapshot.page,
                                index
                            })
                        );
                    }
                    for (i, a) in layout.full_rows.iter().enumerate() {
                        for b in &layout.full_rows[i + 1..] {
                            assert!(
                                a.right <= b.left
                                    || b.right <= a.left
                                    || a.bottom <= b.top
                                    || b.bottom <= a.top
                            );
                        }
                    }
                }
            }
            let wide = PopupLayout::new(&snapshot, 96, PopupSize::new(2400, 2000), None);
            assert!(wide.size.width > 560, "no historical fixed width cap");
            snapshot.candidates = (0..7)
                .map(|_| crate::engine::Candidate::new("字", ""))
                .collect();
            let short = PopupLayout::new(&snapshot, 96, PopupSize::new(2400, 2000), None);
            assert!(short.size.width < wide.size.width);
            assert!(short
                .full_rows
                .iter()
                .all(|r| r.top == short.full_rows[0].top));
        }

        #[test]
        fn settings_button_gear_pixels_dpi_themes_and_failure() {
            for dpi in [96, 144, 192] {
                for palette in [super::super::LIGHT_PALETTE, super::super::DARK_PALETTE] {
                    let popup = CandidatePopupWindow::new().unwrap();
                    unsafe {
                        SetWindowPos(
                            popup.hwnd,
                            HWND::default(),
                            0,
                            0,
                            96,
                            96,
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                        )
                        .unwrap();
                    }
                    let surface = FrameSurface::new(popup.hwnd);
                    fill_rect(surface.dc, &surface.client, COLORREF(palette.background));
                    let button = PopupRect::new(8, 8, 8 + scaled(28, dpi), 8 + scaled(28, dpi));
                    assert!(paint_settings_gear(surface.dc, button, dpi, palette));
                    unsafe {
                        windows::Win32::Graphics::Gdi::GdiFlush().unwrap();
                    }
                    let mut ink = 0;
                    let mut edge_colors = std::collections::BTreeSet::new();
                    for y in 0..96 {
                        for x in 0..96 {
                            let color = unsafe { GetPixel(surface.dc, x, y) }.0;
                            if color != palette.background {
                                if color != palette.text {
                                    edge_colors.insert(color);
                                }
                                assert!(x > button.left && x < button.right - 1);
                                assert!(y > button.top && y < button.bottom - 1);
                                ink += 1;
                            }
                        }
                    }
                    assert!(ink > scaled(40, dpi));
                    assert!(
                        edge_colors.len() >= 4,
                        "multilevel opaque antialias coverage"
                    );
                    surface.save(&format!(
                        "gear-{dpi}-{}",
                        if palette.background == super::super::LIGHT_PALETTE.background {
                            "light"
                        } else {
                            "dark"
                        }
                    ));
                    let cx = (button.left + button.right) / 2;
                    let cy = (button.top + button.bottom) / 2;
                    assert_eq!(
                        unsafe { GetPixel(surface.dc, cx, cy) }.0,
                        palette.background
                    );
                    assert!(!paint_settings_gear(HDC::default(), button, dpi, palette));
                    fill_rect(surface.dc, &surface.client, COLORREF(palette.background));
                    assert!(!paint_settings_gear(
                        surface.dc,
                        PopupRect::new(0, 0, 1, 1),
                        dpi,
                        palette,
                    ));
                    assert_eq!(unsafe { GetPixel(surface.dc, 0, 0) }.0, palette.background);
                }
            }
        }

        #[test]
        fn settings_button_native_immediate_callback_and_stale_frames() {
            use std::cell::Cell;
            use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            popup.update(&snapshot).unwrap();
            let calls = Rc::new(Cell::new(0));
            let seen = calls.clone();
            let hwnd = popup.hwnd;
            popup
                .set_settings_action_sink(Some(Rc::new(move || {
                    assert!(unsafe { &*popup_state_pointer(hwnd) }
                        .try_borrow_mut()
                        .is_ok());
                    seen.set(seen.get() + 1);
                })))
                .unwrap();
            let actions = Rc::new(Cell::new(0));
            let seen = actions.clone();
            popup
                .set_action_sink(Some(Rc::new(move |_| seen.set(seen.get() + 1))))
                .unwrap();
            unsafe {
                SetWindowPos(
                    popup.hwnd,
                    HWND::default(),
                    0,
                    0,
                    240,
                    160,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
                .unwrap();
            }
            unsafe {
                let _ = InvalidateRect(popup.hwnd, None, TRUE);
                windows::Win32::Graphics::Gdi::UpdateWindow(popup.hwnd)
                    .ok()
                    .unwrap();
            }
            let button = popup
                .state
                .as_ref()
                .unwrap()
                .borrow()
                .presented
                .as_ref()
                .unwrap()
                .candidates
                .settings_button
                .unwrap();
            let point = PopupPoint {
                x: button.left + 2,
                y: button.top + 2,
            };
            let position = LPARAM(((point.y as u32) << 16 | point.x as u32) as isize);
            assert!(settings_at(popup.hwnd, point));
            // A nonvisual diagnostic transition must retain this frame's authority.
            popup.set_ai_status(AiStatus::Checking).unwrap();
            assert!(popup.state.as_ref().unwrap().borrow().presented.is_some());
            assert!(settings_at(popup.hwnd, point));
            assert_eq!(popup_action_at(popup.hwnd, point), None);
            unsafe {
                SendMessageW(popup.hwnd, WM_LBUTTONUP, WPARAM(0), position);
            }
            assert_eq!(calls.get(), 1);
            unsafe {
                SendMessageW(popup.hwnd, WM_FLOWER_SETTINGS, WPARAM(0), LPARAM(0));
            }
            assert_eq!(calls.get(), 1);
            unsafe {
                SendMessageW(popup.hwnd, WM_FLOWER_SETTINGS, WPARAM(0), LPARAM(0));
            }
            assert_eq!(calls.get(), 1);
            assert_eq!(actions.get(), 0);
            snapshot.revision += 1;
            popup.update(&snapshot).unwrap();
            assert!(!settings_at(popup.hwnd, point));
            paint_native_test_frame(popup.hwnd);
            assert!(settings_at(popup.hwnd, point));
            // Scroll identity and window dimensions invalidate even a previously painted button.
            popup.state.as_ref().unwrap().borrow_mut().scroll_offset = Some(1);
            assert!(!settings_at(popup.hwnd, point));
            paint_native_test_frame(popup.hwnd);
            assert!(settings_at(popup.hwnd, point));
            unsafe {
                SetWindowPos(
                    popup.hwnd,
                    HWND::default(),
                    0,
                    0,
                    241,
                    160,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
                .unwrap();
            }
            assert!(!settings_at(popup.hwnd, point));
            paint_native_test_frame(popup.hwnd);
            CANDIDATE_CLIP_FAULT.with(|fault| fault.set(1));
            paint_native_test_frame(popup.hwnd);
            CANDIDATE_CLIP_FAULT.with(|fault| fault.set(0));
            assert!(!settings_at(popup.hwnd, point));
            paint_native_test_frame(popup.hwnd);
            unsafe {
                SendMessageW(popup.hwnd, WM_LBUTTONUP, WPARAM(0), position);
            }
            assert_eq!(calls.get(), 2);
            popup.hide();
            assert!(!settings_at(popup.hwnd, point));
            unsafe {
                SendMessageW(popup.hwnd, WM_FLOWER_SETTINGS, WPARAM(0), LPARAM(0));
            }
            assert_eq!(calls.get(), 2);
            assert_eq!(actions.get(), 0);
        }

        #[test]
        fn settings_column_short_wrap_scroll_and_tiny_work_area() {
            for dpi in [96, 144, 192] {
                let mut snapshot = long_snapshot();
                snapshot.candidates = (0..7)
                    .map(|_| crate::engine::Candidate::new("字", ""))
                    .collect();
                let short = PopupLayout::new(&snapshot, dpi, PopupSize::new(4000, 1000), None);
                assert!(short
                    .full_rows
                    .iter()
                    .all(|r| r.top == short.full_rows[0].top));
                let long = long_snapshot();
                for (snapshot, bounds) in [
                    (&snapshot, PopupSize::new(4000, 1000)),
                    (&long, PopupSize::new(240, 2000)),
                    (&long, PopupSize::new(240, 160)),
                ] {
                    let mut layout = PopupLayout::new(snapshot, dpi, bounds, None);
                    let button = layout.candidates.settings_button.unwrap();
                    assert_eq!(button.right, layout.size.width);
                    assert!((button.top - (layout.size.height - button.bottom)).abs() <= 1);
                    assert!(layout.viewport.right <= button.left);
                    layout.set_scroll(i32::MAX);
                    assert_eq!(layout.candidates.settings_button, Some(button));
                }
                for bounds in [PopupSize::new(1, 1), PopupSize::new(20, 20)] {
                    let layout = PopupLayout::new(&snapshot, dpi, bounds, None);
                    assert!(layout.candidates.settings_button.is_none());
                    assert!(layout.candidates.candidates.is_empty());
                    assert!(
                        layout.size.width <= bounds.width && layout.size.height <= bounds.height
                    );
                }
            }
        }

        #[test]
        fn settings_button_layout_dpi_narrow_and_candidate_boundaries() {
            let snapshot = long_snapshot();
            for dpi in [96, 144, 192, 288] {
                for width in [1, 20, 40, 120, 240, 1120] {
                    let layout = PopupLayout::new(
                        &snapshot,
                        dpi,
                        PopupSize::new(width, 400),
                        Some(AiStatus::Waiting),
                    );
                    assert!(layout.size.width <= width);
                    assert_eq!(layout.candidates.footer, None);
                    if let Some(button) = layout.candidates.settings_button {
                        assert_eq!(button.width(), scaled(28, dpi));
                        assert_eq!(button.right, layout.size.width);
                        assert!((button.top - (layout.size.height - button.bottom)).abs() <= 1);
                        assert!(layout.viewport.right <= button.left);
                        for row in &layout.candidates.candidates {
                            assert!(row.right <= button.left);
                        }
                        assert_eq!(
                            layout.candidates.hit_test(
                                &snapshot,
                                PopupPoint {
                                    x: button.left,
                                    y: button.top
                                }
                            ),
                            None
                        );
                    }
                }
            }
        }

        #[test]
        fn clip_failures_disable_real_state_hits_until_successful_frame() {
            use windows::Win32::Graphics::Gdi::{GdiFlush, GetClipBox};
            struct ResetFault;
            impl Drop for ResetFault {
                fn drop(&mut self) {
                    CANDIDATE_CLIP_FAULT.with(|fault| fault.set(0));
                }
            }
            let _reset = ResetFault;
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            popup.update(&snapshot).unwrap();
            popup.set_ai_status(AiStatus::Waiting).unwrap();
            popup.set_theme(Theme::Light).unwrap();
            unsafe {
                SetWindowPos(
                    popup.hwnd,
                    HWND::default(),
                    0,
                    0,
                    240,
                    160,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
                .unwrap();
            }
            // A partial first row is deliberately scrolled across the viewport edge.
            popup.state.as_ref().unwrap().borrow_mut().scroll_offset = Some(11);
            let surface = FrameSurface::new(popup.hwnd);
            let dpi = popup.state.as_ref().unwrap().borrow().dpi;
            let point = PopupPoint {
                x: scaled(8, dpi),
                y: scaled(10, dpi),
            };
            assert_eq!(popup_action_at(popup.hwnd, point), None);
            surface.paint(popup.hwnd);
            assert!(matches!(
                popup_action_at(popup.hwnd, point),
                Some(CandidatePopupAction::Select { .. })
            ));
            for fault in [1, 2, 3] {
                CANDIDATE_CLIP_FAULT.with(|value| value.set(fault));
                let mut before = RECT::default();
                unsafe {
                    GetClipBox(surface.dc, &mut before);
                }
                surface.paint(popup.hwnd);
                assert!(unsafe { GdiFlush() }.as_bool());
                let mut after = RECT::default();
                unsafe {
                    GetClipBox(surface.dc, &mut after);
                }
                assert_eq!(rect_from_windows(before), rect_from_windows(after));
                assert!(
                    popup.state.as_ref().unwrap().borrow().presented.is_none(),
                    "fault {fault}"
                );
                for y in 0..138 {
                    for x in 0..240 {
                        assert_eq!(
                            unsafe { GetPixel(surface.dc, x, y) }.0,
                            0xffffff,
                            "fault {fault}: candidate pixels cannot escape or remain visible"
                        );
                        assert_eq!(popup_action_at(popup.hwnd, PopupPoint { x, y }), None);
                    }
                }
                let mut status_pixels = Vec::new();
                for y in 138..160 {
                    for x in 0..240 {
                        status_pixels.push(unsafe { GetPixel(surface.dc, x, y) }.0);
                        assert_eq!(popup_action_at(popup.hwnd, PopupPoint { x, y }), None);
                    }
                }
                assert!(status_pixels.iter().all(|p| *p == 0xffffff));
                CANDIDATE_CLIP_FAULT.with(|value| value.set(0));
                surface.paint(popup.hwnd);
                assert!(matches!(
                    popup_action_at(popup.hwnd, point),
                    Some(CandidatePopupAction::Select {
                        revision: 71,
                        page: 3,
                        index: 0
                    })
                ));
            }
            // A successful old frame cannot authorize a new identity or geometry,
            // even if the geometry is subsequently restored to its old dimensions.
            snapshot.revision += 1;
            popup.update(&snapshot).unwrap();
            assert_eq!(popup_action_at(popup.hwnd, point), None);
            let surface = FrameSurface::new(popup.hwnd);
            surface.paint(popup.hwnd);
            assert!(popup_action_at(popup.hwnd, point).is_some());
            for width in [241, surface.client.right] {
                unsafe {
                    SetWindowPos(
                        popup.hwnd,
                        HWND::default(),
                        0,
                        0,
                        width,
                        surface.client.bottom,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                    .unwrap();
                }
                assert_eq!(popup_action_at(popup.hwnd, point), None);
            }
            surface.paint(popup.hwnd);
            assert!(popup_action_at(popup.hwnd, point).is_some());
            popup.destroy().unwrap();
        }

        fn long_snapshot() -> CandidatePopupSnapshot {
            CandidatePopupSnapshot {
                revision: 71,
                preedit: "chang".into(),
                candidates: vec![
                    crate::engine::Candidate::new(
                        "完整候选文字需要显示直到最后一个尾字".repeat(4),
                        "",
                    ),
                    crate::engine::Candidate::new(
                        "中英English😀𠮷混合".repeat(7),
                        crate::ai::AI_COMMENT,
                    ),
                    crate::engine::Candidate::new("短", ""),
                ],
                highlighted: Some(0),
                page: 3,
                page_count: 9,
            }
        }

        #[test]
        fn long_candidates_gdi_wrap_preserves_tail_scalar_and_ai_marker() {
            let snapshot = long_snapshot();
            for dpi in [96, 144, 192, 480] {
                let dc = MeasureDc::new().unwrap();
                let _font = PaintFont::new(dc.0, dpi).unwrap();
                for logical_width in [160, 560] {
                    let bounds = PopupSize::new(scaled(logical_width, dpi), scaled(2400, dpi));
                    let layout = PopupLayout::new(&snapshot, dpi, bounds, Some(AiStatus::Waiting));
                    assert_eq!(layout.full_rows.len(), snapshot.candidates.len());
                    assert!(layout.lines[0].len() > 1);
                    for (i, lines) in layout.lines.iter().enumerate() {
                        let full = format!("{}. {}", i + 1, snapshot.candidates[i].display_text());
                        assert_eq!(lines.concat(), full, "no lost tail or inserted ellipsis");
                        assert_eq!(
                            lines.len() as i32 * layout.line_height,
                            layout.full_rows[i].height()
                        );
                        for line in lines {
                            assert!(
                                measured_width(dc.0, line).unwrap()
                                    <= layout.full_rows[i].width() - scaled(6, dpi)
                            );
                        }
                        assert!(lines
                            .iter()
                            .skip(1)
                            .all(|s| !s.starts_with(&format!("{}. ", i + 1))));
                    }
                    assert!(layout.lines[0].last().unwrap().ends_with('字'));
                    assert!(layout.lines[1].concat().ends_with(" √"));
                    for (index, row) in layout.candidates.candidates.iter().enumerate() {
                        for y in row.top..row.bottom {
                            assert_eq!(
                                layout
                                    .candidates
                                    .hit_test(&snapshot, PopupPoint { x: row.left, y }),
                                Some(CandidatePopupAction::Select {
                                    revision: 71,
                                    page: 3,
                                    index
                                })
                            );
                        }
                    }
                    assert_eq!(
                        layout.candidates.hit_test(
                            &snapshot,
                            PopupPoint {
                                x: 20,
                                y: layout.size.height
                            }
                        ),
                        None
                    );
                    assert!(
                        layout.size.width <= bounds.width && layout.size.height <= bounds.height
                    );
                    let caret = PopupRect::new(999, 899, 1000, 900);
                    let work = PopupRect::new(0, 0, bounds.width, bounds.height);
                    let placed = position_candidate_popup(caret, layout.size, work).unwrap();
                    assert!(placed.left >= 0 && placed.top >= 0);
                    assert!(placed.right <= work.right && placed.bottom <= work.bottom);
                }
            }
        }

        #[test]
        fn internal_scroll_reaches_every_line_without_changing_snapshot_or_status() {
            let mut snapshot = long_snapshot();
            let original = snapshot.clone();
            for dpi in [96, 144, 192, 480] {
                let bounds = PopupSize::new(scaled(240, dpi), scaled(160, dpi));
                let mut layout = PopupLayout::new(&snapshot, dpi, bounds, Some(AiStatus::Waiting));
                assert!(layout.max_scroll > 0);
                for (index, row) in layout.full_rows.clone().iter().enumerate() {
                    for y in (row.top..row.bottom).step_by(layout.line_height as usize) {
                        layout.set_scroll(y - layout.viewport.top);
                        let visible_y = y - layout.scroll;
                        assert!(
                            visible_y >= layout.viewport.top && visible_y < layout.viewport.bottom
                        );
                        assert_eq!(
                            layout.candidates.hit_test(
                                &snapshot,
                                PopupPoint {
                                    x: row.left,
                                    y: visible_y
                                }
                            ),
                            Some(CandidatePopupAction::Select {
                                revision: 71,
                                page: 3,
                                index
                            })
                        );
                    }
                }
                layout.set_scroll(i32::MAX);
                assert_eq!(layout.scroll, layout.max_scroll);
                assert_eq!(
                    layout.candidates.hit_test(
                        &snapshot,
                        PopupPoint {
                            x: 10,
                            y: layout.size.height
                        }
                    ),
                    None
                );
                assert_eq!(snapshot, original);
                snapshot.highlighted = Some(2);
                let highlighted = PopupLayout::new(&snapshot, dpi, bounds, Some(AiStatus::Waiting));
                let row = highlighted.candidates.candidates[2];
                assert_eq!(row.height(), highlighted.line_height);
                snapshot.highlighted = original.highlighted;
                for height in [1, 7, 20, 40] {
                    let tiny = PopupLayout::new(
                        &snapshot,
                        dpi,
                        PopupSize::new(20, height),
                        Some(AiStatus::Waiting),
                    );
                    assert!(tiny.candidates.candidates.is_empty());
                    assert_eq!(
                        tiny.candidates
                            .hit_test(&snapshot, PopupPoint { x: 1, y: 1 }),
                        None
                    );
                    assert!(tiny.size.width <= 20 && tiny.size.height <= height);
                }
            }
        }

        #[test]
        fn native_wheel_and_hit_testing_share_scroll_without_engine_page_change() {
            use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_MOUSEWHEEL};
            let mut popup = CandidatePopupWindow::new().unwrap();
            let snapshot = long_snapshot();
            popup.update(&snapshot).unwrap();
            popup.set_ai_status(AiStatus::Waiting).unwrap();
            unsafe {
                SetWindowPos(
                    popup.hwnd,
                    HWND::default(),
                    0,
                    0,
                    240,
                    160,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
                .unwrap();
            }
            let dpi = popup.state.as_ref().unwrap().borrow().dpi;
            let mut layout = PopupLayout::new(
                &snapshot,
                dpi,
                PopupSize::new(240, 160),
                Some(AiStatus::Waiting),
            );
            assert_eq!(layout.scroll, 0);
            unsafe {
                SendMessageW(
                    popup.hwnd,
                    WM_MOUSEWHEEL,
                    WPARAM(((-120i16) as u16 as usize) << 16),
                    LPARAM(0),
                );
            }
            let state = popup.state.as_ref().unwrap().borrow();
            assert_eq!(state.snapshot.as_ref(), Some(&snapshot));
            let offset = state.scroll_offset.unwrap();
            assert_eq!(offset, layout.line_height);
            drop(state);
            layout.set_scroll(offset);
            assert_eq!(
                popup_action_at(popup.hwnd, PopupPoint { x: 8, y: 10 }),
                None
            );
            paint_native_test_frame(popup.hwnd);
            for y in layout.viewport.top..layout.viewport.bottom {
                let point = PopupPoint {
                    x: scaled(8, dpi),
                    y,
                };
                assert_eq!(
                    popup_action_at(popup.hwnd, point),
                    layout.candidates.hit_test(&snapshot, point)
                );
            }
            assert_eq!(
                popup_action_at(
                    popup.hwnd,
                    PopupPoint {
                        x: 20,
                        y: layout.viewport.bottom,
                    },
                ),
                None
            );
            let mut next = snapshot.clone();
            next.highlighted = Some(2);
            popup.update(&next).unwrap();
            assert!(popup
                .state
                .as_ref()
                .unwrap()
                .borrow()
                .scroll_offset
                .is_none());
            popup.destroy().unwrap();
        }

        #[test]
        fn native_rejected_owner_fallback_is_temporary_and_never_activates() {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
            use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, WS_EX_TOPMOST};
            let host = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    windows::core::w!("STATIC"),
                    PCWSTR::null(),
                    WS_POPUP,
                    20,
                    20,
                    160,
                    100,
                    HWND::default(),
                    HMENU::default(),
                    HINSTANCE::default(),
                    None,
                )
            }
            .unwrap();
            let focus = unsafe { GetFocus() };
            let mut popup = CandidatePopupWindow::new().unwrap();
            let snapshot = long_snapshot();
            let caret = PopupRect::new(25, 25, 25, 40);
            popup.update_snapshot(&snapshot).unwrap();
            popup
                .show_at_owned_with(
                    caret,
                    host,
                    |_, _| {
                        Err(PopupError::win32(
                            "injected owner rejection",
                            WindowsError::from_hresult(E_UNEXPECTED),
                        ))
                    },
                    |_, _| Err(PopupError::Destroyed),
                )
                .unwrap();
            let popup_hwnd = popup.hwnd;
            let topmost = || unsafe {
                GetWindowLongPtrW(popup_hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
            };
            assert!(popup.is_visible());
            assert!(topmost());
            assert_eq!(
                unsafe { GetWindow(popup.hwnd, GW_OWNER) }.unwrap_or_default(),
                HWND::default()
            );
            assert_eq!(unsafe { GetFocus() }, focus);
            popup
                .show_at_owned_with(
                    caret,
                    host,
                    |_, _| panic!("same owner rejection is cached"),
                    |_, _| panic!("cached fallback"),
                )
                .unwrap();
            popup.hide();
            assert!(!popup.is_visible());
            assert!(!topmost(), "hidden fallback must not retain topmost");
            popup.show_at_owned(caret, host).unwrap();
            assert!(topmost(), "valid reshow restores temporary elevation");
            assert_eq!(unsafe { GetFocus() }, focus);
            popup.hide();
            assert!(!topmost());
            popup.fallback_topmost.set(false);
            popup
                .show_at_owned_with(
                    caret,
                    host,
                    |_, _| Err(PopupError::Destroyed),
                    CandidatePopupWindow::recreate_owned,
                )
                .unwrap();
            assert_eq!(unsafe { GetWindow(popup.hwnd, GW_OWNER) }.unwrap(), host);
            assert!(
                !popup.fallback_topmost.get(),
                "owned recreation avoids fallback"
            );
            assert_eq!(unsafe { GetFocus() }, focus);
            drop(popup);
            unsafe { DestroyWindow(host) }.unwrap();
        }

        #[test]
        fn native_candidate_popup_follows_host_owner_and_recovers_after_host_close() {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
            let new_host = || unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    windows::core::w!("STATIC"),
                    PCWSTR::null(),
                    WS_POPUP,
                    20,
                    20,
                    160,
                    100,
                    HWND::default(),
                    HMENU::default(),
                    HINSTANCE::default(),
                    None,
                )
                .unwrap()
            };
            struct Host(HWND);
            impl Drop for Host {
                fn drop(&mut self) {
                    let _ = unsafe { DestroyWindow(self.0) };
                }
            }
            let host = Host(new_host());
            let next_host = Host(new_host());
            let focus = unsafe { GetFocus() };
            let mut popup = CandidatePopupWindow::new().unwrap();
            let caret = PopupRect::new(25, 25, 25, 40);
            let snapshot = long_snapshot();
            let timer_calls = Rc::new(std::cell::Cell::new(0));
            let counter = Rc::clone(&timer_calls);
            popup
                .set_idle_sink(Some(Rc::new(move || counter.set(counter.get() + 1))))
                .unwrap();
            popup.update_snapshot(&snapshot).unwrap();
            popup.show_at_owned(caret, host.0).unwrap();
            assert_eq!(unsafe { GetWindow(popup.hwnd, GW_OWNER) }.unwrap(), host.0);
            assert_eq!(unsafe { GetFocus() }, focus);
            drop(host);
            assert!(!popup.window_is_owned());
            popup.update_snapshot(&snapshot).unwrap();
            assert!(!popup.is_visible(), "replacement starts hidden");
            assert!(popup.state.as_ref().unwrap().borrow().presented.is_none());
            popup.show_at_owned(caret, next_host.0).unwrap();
            assert_eq!(
                unsafe { GetWindow(popup.hwnd, GW_OWNER) }.unwrap(),
                next_host.0
            );
            assert_eq!(unsafe { GetFocus() }, focus);
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_TIMER};
                SendMessageW(popup.hwnd, WM_TIMER, WPARAM(AI_IDLE_TIMER), LPARAM(0));
            }
            assert_eq!(
                timer_calls.get(),
                1,
                "replacement uses the original idle callback"
            );
        }

        #[test]
        fn native_owned_popup_reads_saved_skin_before_reopening_and_while_visible() {
            thread_local! { static SKIN: Cell<Option<Skin>> = const { Cell::new(None) }; }
            let mut popup = CandidatePopupWindow::new().unwrap();
            popup.follow_appearance(|| SKIN.with(Cell::get).map(|skin| (Theme::Dark, skin)));
            let caret = PopupRect::new(32, 32, 34, 56);
            let check = |popup: &CandidatePopupWindow, expected| {
                let state = popup.state.as_ref().unwrap().borrow();
                assert_eq!(
                    (state.appearance.theme, state.appearance.skin),
                    (Theme::Dark, expected)
                );
                assert!(state.presented.is_some());
            };
            for skin in [Skin::BerryBunny, Skin::BambooRain] {
                SKIN.with(|s| s.set(Some(skin)));
                popup.update_snapshot(&long_snapshot()).unwrap();
                popup.show_at_owned(caret, HWND::default()).unwrap();
                check(&popup, skin);
                SKIN.with(|s| s.set(Some(Skin::StarFerry)));
                for _ in 0..10 {
                    unsafe {
                        windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                            popup.hwnd,
                            windows::Win32::UI::WindowsAndMessaging::WM_TIMER,
                            WPARAM(AI_IDLE_TIMER),
                            LPARAM(0),
                        )
                    };
                }
                check(&popup, Skin::StarFerry);
                popup.hide();
            }
            SKIN.with(|s| s.set(None));
        }

        #[test]
        fn native_first_frame_is_ready_without_pumping_host_messages() {
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            snapshot.page = 0;
            snapshot.candidates = vec![
                crate::Candidate::new("你好", ""),
                crate::Candidate::new("你", ""),
            ];
            for fail in [false, true, false] {
                snapshot.revision += 1;
                popup.update_snapshot(&snapshot).unwrap();
                FAIL_NEXT_PAINT.with(|next| next.set(fail));
                popup.show_at(PopupRect::new(32, 32, 34, 56)).unwrap();
                assert!(!FAIL_NEXT_PAINT.with(Cell::get));
                use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, WS_EX_LAYERED};
                assert_eq!(
                    unsafe { GetWindowLongPtrW(popup.hwnd, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0,
                    0,
                    "the popup is an ordinary window, not a layered one"
                );
                if fail {
                    // A frame that could not be painted authorizes nothing and
                    // does not stay on screen.
                    assert!(
                        !popup.is_visible(),
                        "a first frame that was never painted must hide the popup"
                    );
                    let state = popup.state.as_ref().unwrap().borrow();
                    assert!(
                        state.presented.is_none(),
                        "an unpainted frame must not authorize hits"
                    );
                    drop(state);
                    assert_eq!(
                        popup_action_at(popup.hwnd, PopupPoint { x: 20, y: 20 }),
                        None
                    );
                } else {
                    assert!(popup.is_visible());
                    let state = popup.state.as_ref().unwrap().borrow();
                    let frame = state
                        .presented
                        .as_ref()
                        .expect("visible HWND without a rendered first frame");
                    assert_eq!(frame.snapshot, snapshot);
                    assert_eq!(frame.candidates.candidates.len(), 2);
                    let first = frame.candidates.candidates[0];
                    drop(state);
                    assert!(matches!(
                        popup_action_at(
                            popup.hwnd,
                            PopupPoint {
                                x: first.left + 1,
                                y: first.top + 1
                            }
                        ),
                        Some(CandidatePopupAction::Select { index: 0, .. })
                    ));
                }
                popup.hide();
                assert!(!popup.has_rendered_candidates());
            }
        }

        #[test]
        fn native_failed_first_frame_hides_instead_of_staying_clickable() {
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            snapshot.page = 0;
            snapshot.candidates = vec![
                crate::Candidate::new("你好", ""),
                crate::Candidate::new("你", ""),
            ];
            popup.update_snapshot(&snapshot).unwrap();
            FAIL_NEXT_PAINT.with(|next| next.set(true));
            popup.show_at(PopupRect::new(32, 32, 34, 56)).unwrap();
            assert!(!FAIL_NEXT_PAINT.with(Cell::get));
            assert!(
                !popup.is_visible(),
                "a first frame that was never painted must hide the popup"
            );
            let state = popup.state.as_ref().unwrap().borrow();
            assert!(state.presented.is_none());
            drop(state);
            assert!(!popup.has_rendered_candidates());
            popup.hide();
        }

        /// The window's own shape. The system applies the region to drawing and
        /// to pointer input alike, so the band beside the cat belongs to the
        /// window underneath - which is what `WindowFromPoint`, the same lookup
        /// the mouse routing uses, reports here.
        #[test]
        fn native_window_region_is_the_bar_and_the_cat_silhouette() {
            use windows::Win32::Graphics::Gdi::{GetWindowRgn, PtInRegion};
            use windows::Win32::UI::WindowsAndMessaging::{WindowFromPoint, HWND_TOPMOST};
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            snapshot.page = 0;
            snapshot.candidates = vec![
                crate::Candidate::new("你好", ""),
                crate::Candidate::new("你", ""),
            ];
            popup.update_snapshot(&snapshot).unwrap();
            popup.set_appearance(Theme::Light, Skin::SilverCat).unwrap();
            popup.show_at(PopupRect::new(32, 32, 34, 56)).unwrap();
            // SAFETY: this is the test's own live popup; raising it makes the
            // pointer lookup below attribute the window to this popup alone.
            unsafe {
                let _ = SetWindowPos(
                    popup.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = InvalidateRect(popup.hwnd, None, TRUE);
                let _ = windows::Win32::Graphics::Gdi::UpdateWindow(popup.hwnd);
            }
            pump_popup_messages();
            let (dpi, client) = {
                let state = popup.state.as_ref().unwrap().borrow();
                let frame = state.presented.as_ref().expect("first frame");
                (state.dpi, frame.client)
            };
            let (width, height) = (client.width(), client.height());
            let layout = PopupLayout::new_with_skin(
                &snapshot,
                dpi,
                PopupSize::new(width, height),
                None,
                Skin::SilverCat,
            );
            let composition = layout_composition(Skin::SilverCat, dpi, &layout);
            assert!(
                composition.bar_top > 0,
                "the silver cat raises the candidate bar"
            );
            let art = composition.art.expect("the silver cat artwork");
            // The live HWND carries exactly the region this frame computes.
            // SAFETY: the copy is a scratch region created and released here.
            let copy = unsafe { CreateRectRgn(0, 0, 0, 0) };
            assert_ne!(
                unsafe { GetWindowRgn(popup.hwnd, copy) },
                RGN_ERROR,
                "the popup has no window region"
            );
            let rows = region_rows(copy, width, height);
            let built = build_frame_region(width, height, composition).expect("frame region");
            let expected = region_rows(built, width, height);
            // The installed copy still answers point queries below.
            for y in 0..composition.bar_top {
                for x in 0..width {
                    assert_eq!(
                        unsafe { PtInRegion(copy, x, y) }.as_bool(),
                        art_covers(&art, x, y),
                        "the window region and the artwork disagree at {x},{y}"
                    );
                }
            }
            let _ = unsafe { DeleteObject(HGDIOBJ::from(copy)) };
            let _ = unsafe { DeleteObject(HGDIOBJ::from(built)) };
            assert_eq!(rows, expected, "the window region is not the frame's");
            assert_region_shape(
                &format!("native-silver-{dpi}"),
                &rows,
                width,
                height,
                composition,
            );
            let mut window = RECT::default();
            // SAFETY: live window and writable rectangle.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowRect(popup.hwnd, &mut window)
            }
            .unwrap();
            let above = |covered: bool| {
                (0..composition.bar_top)
                    .flat_map(move |y| (0..width).map(move |x| (x, y)))
                    .find(move |(x, y)| art_covers(&art, *x, *y) == covered)
                    .expect("a pixel above the bar")
            };
            let bar = (width / 2, composition.bar_top + 2);
            for (point, ours) in [(above(false), false), (above(true), true), (bar, true)] {
                let screen = windows::Win32::Foundation::POINT {
                    x: window.left + point.0,
                    y: window.top + point.1,
                };
                // SAFETY: a plain point lookup against this live window.
                assert_eq!(
                    unsafe { WindowFromPoint(screen) } == popup.hwnd,
                    ours,
                    "WindowFromPoint at client {point:?}"
                );
            }
            popup.hide();
        }

        /// Skin, page and size changes all re-shape the window: a page flip
        /// widens the bar, a skin without a cat drops the artwork rows, and a
        /// narrow popup keeps no rise at all.
        #[test]
        fn native_window_region_follows_skin_page_and_narrow_size() {
            use windows::Win32::Graphics::Gdi::GetWindowRgn;
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            snapshot.candidates = vec![
                crate::Candidate::new("你好", ""),
                crate::Candidate::new("您", ""),
            ];
            snapshot.page = 0;
            snapshot.page_count = 2;
            popup.update_snapshot(&snapshot).unwrap();
            popup.set_appearance(Theme::Light, Skin::SilverCat).unwrap();
            popup.show_at(PopupRect::new(32, 32, 34, 56)).unwrap();
            let region_of = |popup: &CandidatePopupWindow, label: &str| {
                let (snapshot, dpi, width, height, skin) = {
                    let state = popup.state.as_ref().unwrap().borrow();
                    let frame = state.presented.as_ref().expect("painted frame");
                    (
                        frame.snapshot.clone(),
                        frame.dpi,
                        frame.client.width(),
                        frame.client.height(),
                        state.appearance.skin,
                    )
                };
                let layout = PopupLayout::new_with_skin(
                    &snapshot,
                    dpi,
                    PopupSize::new(width, height),
                    None,
                    skin,
                );
                let composition = layout_composition(skin, dpi, &layout);
                let copy = unsafe { CreateRectRgn(0, 0, 0, 0) };
                assert_ne!(
                    unsafe { GetWindowRgn(popup.hwnd, copy) },
                    RGN_ERROR,
                    "{label}: the popup has no window region"
                );
                let rows = region_rows(copy, width, height);
                let _ = unsafe { DeleteObject(HGDIOBJ::from(copy)) };
                let built = build_frame_region(width, height, composition).expect("frame region");
                let expected = region_rows(built, width, height);
                let _ = unsafe { DeleteObject(HGDIOBJ::from(built)) };
                assert_eq!(rows, expected, "{label}: stale window region");
                assert_region_shape(label, &rows, width, height, composition);
                composition
            };
            let first = region_of(&popup, "silver-page-0");
            assert!(first.bar_top > 0, "the silver cat raises the bar");
            assert!(first.art.is_some());
            // Flipping the page changes the candidates, so the bar is re-shaped.
            snapshot.page = 1;
            snapshot.candidates = vec![
                crate::Candidate::new("你好啦吗的呢", ""),
                crate::Candidate::new("你好啦吗的呢", ""),
            ];
            snapshot.revision += 1;
            popup.update(&snapshot).unwrap();
            let flipped = region_of(&popup, "silver-page-1");
            assert!(flipped.art.is_some(), "the page flip keeps the cat");
            // A skin without artwork keeps only the bar's rounded rectangle.
            popup.set_appearance(Theme::Dark, Skin::FirstLight).unwrap();
            // SAFETY: paints the new appearance and its region right away.
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::UpdateWindow(popup.hwnd);
            }
            let plain = region_of(&popup, "first-light");
            assert_eq!(plain.bar_top, 0, "a skin without a cat reserves no rise");
            assert!(plain.art.is_none());
            // The narrowest candidate sits below the artwork's width gate.
            snapshot.candidates = vec![crate::Candidate::new("一", "")];
            snapshot.highlighted = Some(0);
            snapshot.revision += 1;
            popup.set_appearance(Theme::Light, Skin::SilverCat).unwrap();
            popup.update(&snapshot).unwrap();
            let narrow = region_of(&popup, "narrow-silver");
            assert_eq!(
                narrow.bar_top, 0,
                "a narrow popup must not reserve artwork rows"
            );
            assert!(narrow.art.is_none());
            popup.hide();
        }

        /// Region generation across every skin, DPI and page: above the bar the
        /// region is the cat's visible pixels and nothing else, and the bar is
        /// one rounded rectangle.
        #[test]
        fn region_shape_covers_the_bar_and_only_the_cat_above_it() {
            let work = PopupSize::new(2048, 1152);
            let word_sets: Vec<Vec<&str>> = vec![
                vec!["你好", "您好"],
                vec!["一"],
                vec!["你好", "您好", "你们", "你", "拟", "泥", "呢"],
            ];
            for (skin, name_zh) in Skin::CHOICES {
                for dpi in [96, 144, 192] {
                    for words in &word_sets {
                        for (page, page_count) in [(0usize, 1usize), (1, 2)] {
                            let mut snapshot = long_snapshot();
                            snapshot.candidates = words
                                .iter()
                                .map(|word| crate::engine::Candidate::new(*word, ""))
                                .collect();
                            snapshot.highlighted = Some(0);
                            snapshot.page = page;
                            snapshot.page_count = page_count;
                            let label = format!("{name_zh}-{dpi}-p{page}-{}", words.len());
                            let layout =
                                PopupLayout::settled_with_skin(&snapshot, dpi, work, None, skin);
                            let (width, height) = (layout.size.width, layout.size.height);
                            let composition = layout_composition(skin, dpi, &layout);
                            assert_eq!(
                                composition.bar_top, layout.cat_rise,
                                "{label}: bar top differs from the layout"
                            );
                            let region =
                                build_frame_region(width, height, composition).expect("region");
                            let rows = region_rows(region, width, height);
                            let _ = unsafe { DeleteObject(HGDIOBJ::from(region)) };
                            assert_region_shape(&label, &rows, width, height, composition);
                            // Above the bar every region pixel is a visible cat
                            // pixel, and the round rect above it is not the bar.
                            for y in 0..composition.bar_top {
                                for x in 0..width {
                                    let inside =
                                        rows[y as usize].iter().any(|(l, r)| (*l..*r).contains(&x));
                                    let covered =
                                        composition.art.is_some_and(|art| art_covers(&art, x, y));
                                    assert_eq!(
                                        inside, covered,
                                        "{label}: region and artwork disagree at {x},{y}"
                                    );
                                }
                            }
                            let cat = matches!(skin, Skin::WavingCat | Skin::SilverCat)
                                && composition.bar_top > 0;
                            if cat {
                                assert!(
                                    rows.iter()
                                        .take(composition.bar_top as usize)
                                        .any(|row| !row.is_empty()),
                                    "{label}: no cat pixels above the bar"
                                );
                            } else {
                                assert!(
                                    rows.iter()
                                        .take(composition.bar_top as usize)
                                        .all(Vec::is_empty),
                                    "{label}: artwork above a bar that reserves no rise"
                                );
                                assert_eq!(
                                    composition.art.is_none(),
                                    composition.bar_top == 0,
                                    "{label}: artwork and bar top disagree"
                                );
                            }
                        }
                    }
                }
            }
        }

        /// Both paw bands scale with the rise: the waving cat's 14/144 band
        /// and the silver cat's 12/180 band put the body bottom edge on the
        /// bar top at every DPI and keep the overlap inside the 8 logical
        /// pixel top text inset.
        #[test]
        fn cat_paw_overlap_scales_with_the_rise_inside_the_text_inset() {
            let waving = (WAVING_CAT_ART_SIZE.1, WAVING_CAT_BODY_BOTTOM, [6, 7, 9, 12]);
            let silver = (SILVER_CAT_ART_SIZE.1, SILVER_CAT_BODY_BOTTOM, [4, 5, 6, 8]);
            for (source_height, body_bottom, expected) in [waving, silver] {
                for (dpi, expected) in [96u32, 120, 144, 192].into_iter().zip(expected) {
                    let rise = scaled(60, dpi);
                    let overlap = paw_overlap(source_height, body_bottom, rise);
                    assert_eq!(overlap, expected, "dpi {dpi}: paw overlap");
                    assert!(
                        overlap < scaled(8, dpi),
                        "dpi {dpi}: the paw overlap reached the text inset"
                    );
                }
                assert_eq!(
                    paw_overlap(source_height, body_bottom, 0),
                    0,
                    "no rise reserves no paw band"
                );
            }
        }

        /// A popup narrower than the artwork shrinks the cat with its aspect
        /// ratio instead of squashing it: the drawn artwork keeps the asset's
        /// proportions, the body bottom edge still lands on the bar's top edge
        /// and only the (now narrower) paw band reaches into the bar.
        #[test]
        fn narrow_popup_scales_the_cat_instead_of_squashing_it() {
            for (skin, name_zh) in Skin::CHOICES {
                if !matches!(skin, Skin::WavingCat | Skin::SilverCat) {
                    continue;
                }
                let (source_width, source_height, body_bottom) = cat_asset_geometry(skin);
                for dpi in [96, 120, 144, 192] {
                    // Logical content widths from just above the artwork's own
                    // width gate up to a popup that holds the whole cat.
                    for logical in [100, 108, 116, 124, 132, 140, 152] {
                        let mut snapshot = long_snapshot();
                        snapshot.candidates = ["你好", "您好"]
                            .into_iter()
                            .map(|word| crate::engine::Candidate::new(word, ""))
                            .collect();
                        snapshot.highlighted = Some(0);
                        snapshot.page = 0;
                        snapshot.page_count = 1;
                        let bounds = PopupSize::new(
                            scaled(logical, dpi) + scaled(32, dpi),
                            scaled(60, dpi) + bar_height(dpi),
                        );
                        let layout = PopupLayout::new_with_skin(&snapshot, dpi, bounds, None, skin);
                        let label = format!("{name_zh}-{dpi}-{logical}");
                        assert_eq!(
                            layout.cat_rise,
                            scaled(60, dpi),
                            "{label}: the artwork rise"
                        );
                        let art = cat_art(skin, dpi, &layout).expect("artwork");
                        let left_edge = layout.viewport.left;
                        let right_edge = layout.viewport.right - scaled(8, dpi);
                        let available = right_edge - left_edge;
                        assert_eq!(
                            art.left + art.width,
                            right_edge,
                            "{label}: the artwork is not right aligned"
                        );
                        assert!(
                            art.left >= left_edge,
                            "{label}: the artwork left the viewport"
                        );
                        // The drawn artwork keeps the asset's aspect ratio: a
                        // squashed cat would be wider for the same height.
                        assert!(
                            (art.width * source_height - art.height * source_width).abs()
                                < source_height,
                            "{label}: {}x{} is not the {source_width}x{source_height} asset's \
                             aspect ratio",
                            art.width,
                            art.height
                        );
                        // The body bottom edge sits on the bar's top edge, so
                        // only the paw band is inside the bar and never the 8
                        // logical pixel text inset.
                        let body_row =
                            (art.height * body_bottom + source_height / 2) / source_height;
                        assert_eq!(
                            art.top + body_row,
                            layout.cat_rise,
                            "{label}: the body bottom edge left the bar top"
                        );
                        let inside = art.top + art.height - (art.top + body_row);
                        let overlap = paw_overlap(source_height, body_bottom, layout.cat_rise);
                        assert!(
                            (0..=overlap).contains(&inside),
                            "{label}: {inside} artwork rows reach into the bar"
                        );
                        assert!(
                            inside < scaled(8, dpi),
                            "{label}: the artwork reached the candidate text inset"
                        );
                        // Full height only while the viewport can hold the full
                        // width; otherwise both directions shrink.
                        let expected_height = layout.cat_rise + overlap;
                        let full_width = (expected_height * source_width / source_height).max(1);
                        if full_width <= available {
                            assert_eq!(
                                (art.width, art.height),
                                (full_width, expected_height),
                                "{label}: the artwork shrank although it fits"
                            );
                        } else {
                            assert!(
                                art.width <= available && available - art.width <= 1,
                                "{label}: the shrunk width {} does not fill {available} pixels",
                                art.width
                            );
                            assert!(
                                art.height < expected_height,
                                "{label}: the artwork was squashed instead of shrunk"
                            );
                        }
                    }
                }
            }
        }

        #[test]
        fn settings_preview_shows_only_the_bar_and_the_skin_artwork() {
            // 614x88 is the real settings preview control at 96 DPI.
            for (skin, name_zh) in Skin::CHOICES {
                for (theme_name, theme) in [("light", Theme::Light), ("dark", Theme::Dark)] {
                    for dpi in [96, 144] {
                        let client = RECT {
                            left: 0,
                            top: 0,
                            right: scaled(614, dpi),
                            bottom: scaled(88, dpi),
                        };
                        let window = preview_window(client, dpi, skin).unwrap();
                        let bar = bar_height(dpi);
                        let rise = popup_cat_rise(
                            client.right - client.left,
                            client.bottom - client.top,
                            dpi,
                            skin,
                        );
                        let label = format!("{skin:?} {theme_name} {dpi}");
                        let window_size =
                            PopupSize::new(window.right - window.left, window.bottom - window.top);
                        // The preview draws the candidate window itself: the bar
                        // alone without artwork, the bar plus its rise with it.
                        assert_eq!(
                            window_size.height,
                            bar + rise,
                            "{label}: the preview is not as tall as the candidate window"
                        );
                        if matches!(skin, Skin::WavingCat | Skin::SilverCat) {
                            assert!(rise > 0, "{label}: a cat skin preview lost its rise");
                        } else {
                            assert_eq!(rise, 0, "{label}: a skin without artwork reserved a rise");
                            assert_eq!(
                                window_size.height, bar,
                                "{label}: the preview is not the candidate bar alone"
                            );
                        }
                        // It sits in the middle of the control and never leaves it.
                        assert!(
                            window.top >= client.top && window.bottom <= client.bottom,
                            "{label}: the preview window escapes the control"
                        );
                        assert!(
                            (window.top - client.top - (client.bottom - window.bottom)).abs() <= 1,
                            "{label}: the preview window is not centred in the control"
                        );
                        // Painting that size is the layout a real popup of the
                        // same size computes, so the preview cannot invent its
                        // own bar height or rise.
                        let sample = preview_sample();
                        let layout =
                            PopupLayout::new_with_skin(&sample, dpi, window_size, None, skin);
                        let composition = layout_composition(skin, dpi, &layout);
                        assert_eq!(
                            layout.size.height, window_size.height,
                            "{label}: the painted layout is not the centred window"
                        );
                        assert_eq!(
                            composition.bar_top, rise,
                            "{label}: the preview bar top is not the popup's rise"
                        );
                        let settled = PopupLayout::settled_with_skin(
                            &sample,
                            dpi,
                            PopupSize::new(2048, 1152),
                            None,
                            skin,
                        );
                        assert_eq!(
                            settled.size.height,
                            bar + if rise > 0 { scaled(60, dpi) } else { 0 },
                            "{label}: the real popup reserves a different height"
                        );
                        // Paint the control the way WM_DRAWITEM does.
                        let control = FrameSurface::try_new(client).unwrap();
                        paint_skin_preview(control.dc, client, dpi, theme, skin);
                        let (w, h) = (client.right as usize, client.bottom as usize);
                        let pixels = control.pixels();
                        let (_, palette) = Appearance { theme, skin }.resolve();
                        // COLORREF stores red in the low byte; DIB pixels are 0x00RRGGBB.
                        let background = palette.background.swap_bytes() >> 8;
                        let mut bar_pixels = 0;
                        for y in 0..h {
                            for x in 0..w {
                                let pixel = pixels[y * w + x];
                                assert_eq!(pixel >> 24, 255, "{label}: the preview stays opaque");
                                let rgb = pixel & 0x00ff_ffff;
                                let inside = (x as i32) >= window.left
                                    && (x as i32) < window.right
                                    && (y as i32) >= window.top
                                    && (y as i32) < window.bottom;
                                if !inside {
                                    // The dialog backdrop, never skin background:
                                    // the rows below the preview window stay empty.
                                    assert_eq!(
                                        rgb, PREVIEW_BACKDROP,
                                        "{label}: skin background escaped the preview at {x},{y}"
                                    );
                                    continue;
                                }
                                let row = y as i32 - window.top;
                                let column = x as i32 - window.left;
                                let covered = composition.art.is_some_and(|art| {
                                    column >= art.left
                                        && column < art.left + art.width
                                        && row >= art.top
                                        && row < art.top + art.height
                                });
                                if row < composition.bar_top && !covered {
                                    // The window is transparent above its bar
                                    // except for the artwork.
                                    assert_eq!(
                                        rgb, PREVIEW_BACKDROP,
                                        "{label}: blank skin band above the bar at {x},{y}"
                                    );
                                }
                                if row >= composition.bar_top && rgb == background {
                                    bar_pixels += 1;
                                }
                            }
                        }
                        // The candidate bar is still painted on the preview, at
                        // the bar's own height instead of the whole control.
                        let bar_area = window_size.width as usize
                            * (window_size.height - composition.bar_top) as usize;
                        assert!(
                            bar_pixels > bar_area / 2,
                            "{label}: the preview lost its candidate bar"
                        );
                        if let Some(art) = composition.art {
                            let mut artwork = 0;
                            for row in art.top.max(0)..art.top + art.height {
                                let y = window.top + row;
                                if y >= window.bottom {
                                    break;
                                }
                                for x in art.left.max(0)..(art.left + art.width).min(window.right) {
                                    if pixels[y as usize * w + x as usize] & 0x00ff_ffff
                                        != PREVIEW_BACKDROP
                                    {
                                        artwork += 1;
                                    }
                                }
                            }
                            assert!(artwork > 0, "{label}: no artwork on the preview");
                        } else if composition.bar_top != 0 {
                            panic!("{label}: a rise without artwork");
                        }
                        let name = if skin == Skin::FirstLight {
                            theme_name.to_owned()
                        } else {
                            format!("{name_zh}-{theme_name}")
                        };
                        control.save(&format!("preview-{name}-{dpi}"));
                    }
                }
            }
        }

        #[test]
        fn native_same_monitor_refresh_has_no_visibility_flips() {
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, MSG, PM_REMOVE,
            };
            let pump = |hwnd| unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, hwnd, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            };
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            popup.update_snapshot(&snapshot).unwrap();
            let caret = PopupRect::new(10, 10, 11, 30);
            popup.show_at(caret).unwrap();
            pump(popup.hwnd);
            for step in 0..6 {
                MESSAGE_COUNTS.with(|c| *c.borrow_mut() = (popup.hwnd, 0, 0, 0, 0));
                snapshot.revision += 1;
                if step == 2 {
                    snapshot.candidates.truncate(1);
                }
                popup.update_snapshot(&snapshot).unwrap();
                assert!(popup.is_visible());
                assert!(popup.state.as_ref().unwrap().borrow().presented.is_none());
                popup
                    .show_at(PopupRect::new(10 + step, 10, 11 + step, 30))
                    .unwrap();
                pump(popup.hwnd);
                MESSAGE_COUNTS.with(|c| {
                    let counts = c.borrow();
                    println!(
                        "snapshot step {step}: visibility={}, geometry={}, paint={}, region={}",
                        counts.1, counts.2, counts.3, counts.4
                    );
                    assert_eq!(counts.1, 0, "same-monitor refresh toggled visibility");
                    assert!(counts.2 <= 1, "refresh committed geometry more than once");
                    assert!(
                        counts.4 <= usize::from(step == 2),
                        "region updated without resize or more than once"
                    );
                    assert!(counts.3 > 0);
                });
                MESSAGE_COUNTS.with(|c| *c.borrow_mut() = (popup.hwnd, 0, 0, 0, 0));
                popup
                    .set_ai_status(if step % 2 == 0 {
                        AiStatus::Waiting
                    } else {
                        AiStatus::Checking
                    })
                    .unwrap();
                pump(popup.hwnd);
                MESSAGE_COUNTS.with(|c| {
                    assert_eq!(c.borrow().1, 0);
                    assert_eq!(c.borrow().2, 0);
                    assert_eq!(c.borrow().4, 0);
                    assert_eq!(c.borrow().3, 0, "status must not request paint");
                });
                MESSAGE_COUNTS.with(|c| *c.borrow_mut() = (popup.hwnd, 0, 0, 0, 0));
                popup
                    .show_at(PopupRect::new(10 + step, 10, 11 + step, 30))
                    .unwrap();
                popup
                    .set_ai_status(if step % 2 == 0 {
                        AiStatus::Waiting
                    } else {
                        AiStatus::Checking
                    })
                    .unwrap();
                pump(popup.hwnd);
                MESSAGE_COUNTS.with(|c| {
                    assert_eq!(c.borrow().1, 0);
                    assert_eq!(c.borrow().4, 0);
                    assert_eq!(
                        c.borrow().2,
                        0,
                        "unchanged geometry should not be submitted"
                    );
                });
            }
            popup.hide();
            pump(popup.hwnd);
            MESSAGE_COUNTS
                .with(|c| assert_eq!(c.borrow().1, 1, "real hide must remain observable"));
            MESSAGE_COUNTS.with(|c| *c.borrow_mut() = (popup.hwnd, 0, 0, 0, 0));
            snapshot.revision += 1;
            popup.update_snapshot(&snapshot).unwrap();
            popup.set_ai_status(AiStatus::Waiting).unwrap();
            pump(popup.hwnd);
            assert!(!popup.is_visible());
            MESSAGE_COUNTS.with(|c| {
                assert_eq!(c.borrow().1, 0);
                assert_eq!(c.borrow().2, 0);
                assert_eq!(c.borrow().4, 0);
            });
            MESSAGE_COUNTS.with(|c| *c.borrow_mut() = (HWND::default(), 0, 0, 0, 0));
            popup.destroy().unwrap();
        }

        #[test]
        fn native_visible_refresh_and_highlight_remain_in_work_area() {
            use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
            let mut popup = CandidatePopupWindow::new().unwrap();
            let mut snapshot = long_snapshot();
            snapshot.candidates = (0..9).map(|_| snapshot.candidates[0].clone()).collect();
            popup.update(&snapshot).unwrap();
            popup.set_ai_status(AiStatus::Waiting).unwrap();
            popup.show_at(PopupRect::new(10, 10, 11, 30)).unwrap();
            snapshot.highlighted = Some(8);
            snapshot.revision += 1;
            popup.update(&snapshot).unwrap();
            let mut rect = RECT::default();
            unsafe {
                GetWindowRect(popup.hwnd, &mut rect).unwrap();
            }
            let work = monitor_work_area(rect_from_windows(rect)).unwrap();
            assert!(rect.left >= work.left && rect.top >= work.top);
            assert!(rect.right <= work.right && rect.bottom <= work.bottom);
            let state = popup.state.as_ref().unwrap().borrow();
            let layout = PopupLayout::new(
                &snapshot,
                state.dpi,
                PopupSize::new(rect.right - rect.left, rect.bottom - rect.top),
                state.ai_status,
            );
            drop(state);
            let row = layout.candidates.candidates[8];
            assert!(row.height() > 0);
            paint_native_test_frame(popup.hwnd);
            assert_eq!(
                popup_action_at(
                    popup.hwnd,
                    PopupPoint {
                        x: row.left,
                        y: row.top
                    }
                ),
                Some(CandidatePopupAction::Select {
                    revision: snapshot.revision,
                    page: 3,
                    index: 8
                })
            );
            popup.destroy().unwrap();
        }

        #[test]
        fn offscreen_production_body_paints_last_glyph_without_status_pollution() {
            use windows::Win32::Graphics::Gdi::GdiFlush;
            struct Surface {
                dc: HDC,
                bitmap: HBITMAP,
                previous: HGDIOBJ,
            }
            impl Drop for Surface {
                fn drop(&mut self) {
                    unsafe {
                        let _ = SelectObject(self.dc, self.previous);
                        let _ = DeleteObject(self.bitmap);
                        let _ = DeleteDC(self.dc);
                    }
                }
            }
            let mut snapshot = long_snapshot();
            snapshot.highlighted = None;
            for dpi in [96, 144, 192, 480] {
                let layout = PopupLayout::new(
                    &snapshot,
                    dpi,
                    PopupSize::new(scaled(560, dpi), scaled(1600, dpi)),
                    Some(AiStatus::Waiting),
                );
                assert_eq!(layout.max_scroll, 0);
                let width = layout.size.width;
                let height = layout.size.height;
                let dc = unsafe { CreateCompatibleDC(None) };
                assert!(!dc.is_invalid());
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut();
                let bitmap =
                    unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) }
                        .unwrap();
                let previous = unsafe { SelectObject(dc, bitmap) };
                let _surface = Surface {
                    dc,
                    bitmap,
                    previous,
                };
                let _font = PaintFont::new(dc, dpi).unwrap();
                unsafe {
                    SetBkMode(dc, TRANSPARENT);
                }
                fill_rect(
                    dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height,
                    },
                    COLORREF(0xffffff),
                );
                paint_candidate_body(dc, &snapshot, dpi, super::super::LIGHT_PALETTE, &layout);
                assert!(unsafe { GdiFlush() }.as_bool());
                // The final Chinese scalar is not merely retained in a string: it has ink
                // in its measured final-glyph box on the production offscreen drawing.
                let line = layout.lines[0].last().unwrap();
                let (tail, _) = line.char_indices().last().unwrap();
                let x = layout.full_rows[0].left + measured_width(dc, &line[..tail]).unwrap();
                let right = layout.full_rows[0].left + measured_width(dc, line).unwrap();
                let bottom = layout.full_rows[0].bottom;
                let mut ink = 0;
                for y in bottom - layout.line_height..bottom {
                    for x in x..right {
                        if unsafe { GetPixel(dc, x, y) }.0 != 0xffffff {
                            ink += 1;
                        }
                    }
                }
                assert!(ink > 0, "last glyph has visible pixels at {dpi} DPI");
                for y in layout.viewport.bottom..layout.size.height {
                    for x in 0..width {
                        assert_eq!(unsafe { GetPixel(dc, x, y) }.0, 0xffffff);
                    }
                }
                let save_bitmap = |suffix: &str| {
                    let Some(directory) = std::env::var_os("FLOWER_POPUP_TEST_ARTIFACTS") else {
                        return;
                    };
                    let path = std::path::PathBuf::from(directory);
                    std::fs::create_dir_all(&path).unwrap();
                    let pixels = unsafe {
                        std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize)
                    };
                    let mut bmp = Vec::new();
                    bmp.extend_from_slice(b"BM");
                    bmp.extend_from_slice(&(54 + pixels.len() as u32).to_le_bytes());
                    bmp.extend_from_slice(&[0; 4]);
                    bmp.extend_from_slice(&54u32.to_le_bytes());
                    bmp.extend_from_slice(&40u32.to_le_bytes());
                    bmp.extend_from_slice(&width.to_le_bytes());
                    bmp.extend_from_slice(&(-height).to_le_bytes());
                    bmp.extend_from_slice(&1u16.to_le_bytes());
                    bmp.extend_from_slice(&32u16.to_le_bytes());
                    bmp.extend_from_slice(&[0; 24]);
                    bmp.extend_from_slice(pixels);
                    std::fs::write(path.join(format!("long-candidates-{dpi}{suffix}.bmp")), bmp)
                        .unwrap();
                };
                save_bitmap("");
                let mut selected = snapshot.clone();
                selected.highlighted = Some(0);
                fill_rect(
                    dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height,
                    },
                    COLORREF(0xffffff),
                );
                paint_candidate_body(dc, &selected, dpi, super::super::LIGHT_PALETTE, &layout);
                assert!(unsafe { GdiFlush() }.as_bool());
                let max_width = layout.lines[0]
                    .iter()
                    .map(|s| measured_width(dc, s).unwrap())
                    .max()
                    .unwrap();
                let x = layout.full_rows[0].left + max_width + scaled(3, dpi);
                for line in 0..layout.lines[0].len() {
                    let y = layout.full_rows[0].top
                        + line as i32 * layout.line_height
                        + layout.line_height / 2;
                    assert_eq!(
                        unsafe { GetPixel(dc, x, y) },
                        COLORREF(super::super::LIGHT_PALETTE.highlight)
                    );
                }
                save_bitmap("-highlight");
            }
        }

        #[test]
        fn ai_status_layout_has_no_row_or_reserved_height() {
            let snapshot = CandidatePopupSnapshot {
                revision: 1,
                preedit: String::new(),
                candidates: vec![crate::engine::Candidate::new("你好", "nihao")],
                highlighted: None,
                page: 0,
                page_count: 0,
            };
            for dpi in [96, 144, 192, 480] {
                let bounds = PopupSize::new(4000, 4000);
                let plain = PopupLayout::new(&snapshot, dpi, bounds, None);
                let dc = MeasureDc::new().unwrap();
                let _font = PaintFont::new(dc.0, dpi).unwrap();
                assert_eq!(plain.candidates.candidates.len(), 1);
                assert_eq!(
                    plain.candidates.candidates[0].width(),
                    measured_width(dc.0, "1. 你好").unwrap() + scaled(6, dpi)
                );
                assert_eq!(
                    plain.size.width,
                    plain.candidates.size.width + scaled(32, dpi)
                );
                assert_eq!(plain.size.height, plain.candidates.size.height);
                assert_eq!(plain.candidates.footer, None);
                assert!(plain.candidates.settings_button.is_some());
                let status = PopupLayout::new(&snapshot, dpi, bounds, Some(AiStatus::Waiting));
                assert_eq!(status.candidates, plain.candidates);
                assert_eq!(status.size.width, plain.size.width);
                assert_eq!(status.size.height, plain.size.height);
                for status in [
                    AiStatus::Disabled,
                    AiStatus::Unavailable,
                    AiStatus::ModulePathFailed,
                    AiStatus::UnsupportedPath,
                    AiStatus::UnsafeDirectory,
                    AiStatus::MissingHelper,
                    AiStatus::MissingAssets,
                    AiStatus::ClientFailed,
                    AiStatus::TimerFailed,
                    AiStatus::Waiting,
                    AiStatus::Ineligible,
                    AiStatus::Checking,
                    AiStatus::NoSuggestion,
                    AiStatus::Suggested,
                    AiStatus::Failed,
                    AiStatus::EditFailed,
                ]
                .into_iter()
                .chain(
                    [
                        crate::ai::ScopeBlockReason::Selection,
                        crate::ai::ScopeBlockReason::Property,
                        crate::ai::ScopeBlockReason::Value,
                        crate::ai::ScopeBlockReason::Undeclared,
                        crate::ai::ScopeBlockReason::InvalidValue,
                        crate::ai::ScopeBlockReason::Interface,
                        crate::ai::ScopeBlockReason::Read,
                        crate::ai::ScopeBlockReason::Empty,
                        crate::ai::ScopeBlockReason::InvalidList,
                        crate::ai::ScopeBlockReason::Sensitive,
                        crate::ai::ScopeBlockReason::Unsupported,
                    ]
                    .into_iter()
                    .map(AiStatus::ScopeBlocked),
                ) {
                    let layout = PopupLayout::new(&snapshot, dpi, bounds, Some(status));
                    assert_eq!(layout.size, plain.size);
                    assert_eq!(layout.candidates, plain.candidates);
                    assert_eq!(layout.viewport, plain.viewport);
                }
                assert_eq!(
                    status.candidates.hit_test(
                        &snapshot,
                        PopupPoint {
                            x: 8,
                            y: plain.size.height
                        }
                    ),
                    None
                );
                for width in [1, 7, 32, 560] {
                    for height in [1, 7, 22, 45, 100] {
                        let layout = PopupLayout::new(
                            &snapshot,
                            dpi,
                            PopupSize::new(width, height),
                            Some(AiStatus::Checking),
                        );
                        assert!(layout.size.width <= width && layout.size.height <= height);
                        assert_eq!(layout.size.height, layout.candidates.size.height);
                    }
                }
            }
        }

        #[test]
        fn candidate_gdi_selected_font_fits_actual_display_including_ellipsis() {
            // A memory DC only: no desktop input, window activation or user document.
            let hdc = unsafe { CreateCompatibleDC(None) };
            assert!(!hdc.is_invalid());
            for dpi in [96, 144, 192, 480] {
                let font = PaintFont::new(hdc, dpi).expect("selected production font");
                let text = "1. 很长的候选文字😀";
                let original = text.to_owned();
                let full = measured_width(hdc, text).unwrap();
                assert!(full > 0);
                let roomy = full + scaled(30, dpi);
                assert_eq!(
                    fitted_candidate_text(hdc, text, roomy),
                    (text.to_owned(), full)
                );
                for available in [0, 1, full / 2, full - 1, full, roomy] {
                    let (display, width) = fitted_candidate_text(hdc, text, available);
                    assert!(width >= 0 && width <= available);
                    assert_eq!(measured_width(hdc, &display), Some(width));
                    let cell = PopupRect::new(17, 8, 17 + available, 38);
                    let highlight = candidate_highlight_rect(cell, width, dpi);
                    assert_eq!(highlight.left, cell.left);
                    assert_eq!(highlight.top, cell.top);
                    assert_eq!(highlight.bottom, cell.bottom);
                    let expected = if width > 0 {
                        width.saturating_add(scaled(6, dpi)).min(available)
                    } else {
                        0
                    };
                    assert_eq!(highlight.right, cell.left + expected);
                    assert!(highlight.right <= cell.right);
                    if available == roomy {
                        assert!(highlight.right < cell.right);
                    }
                    if !display.is_empty() && available < full {
                        assert!(display.ends_with("..."));
                        assert!(text.starts_with(display.trim_end_matches('.')));
                    }
                }
                assert_eq!(text, original);
                drop(font);
            }
            assert!(unsafe { DeleteDC(hdc) }.as_bool());
        }

        #[test]
        fn candidate_measurement_failure_is_conservative() {
            assert_eq!(
                fit_candidate_text("1. 是", 50, |_| None),
                (String::new(), 0)
            );
            assert_eq!(
                fit_candidate_text("1. 是", 50, |_| Some(-1)),
                (String::new(), 0)
            );
            assert_eq!(
                fit_candidate_text("1. 是", 50, |text| (text == "1. 是").then_some(100)),
                (String::new(), 0)
            );
            let cell = PopupRect::new(10, 8, 20, 38);
            assert_eq!(candidate_highlight_rect(cell, i32::MAX, 96).right, 20);
            assert_eq!(candidate_highlight_rect(cell, -1, 96).right, 10);
        }

        #[test]
        fn horizontal_candidate_gap_is_independent_and_not_hittable() {
            let mut snapshot = long_snapshot();
            snapshot.candidates = vec![
                crate::engine::Candidate::new("你好", ""),
                crate::engine::Candidate::new("您好", ""),
            ];
            for dpi in [96, 144, 192] {
                let dc = MeasureDc::new().unwrap();
                let _font = PaintFont::new(dc.0, dpi).unwrap();
                let layout = PopupLayout::new(
                    &snapshot,
                    dpi,
                    PopupSize::new(scaled(1000, dpi), scaled(300, dpi)),
                    None,
                );
                let first = layout.candidates.candidates[0];
                let next = layout.candidates.candidates[1];
                assert_eq!(first.top, next.top);
                assert_eq!(next.left - first.right, scaled(12, dpi));
                let text_width = measured_width(dc.0, "1. 你好").unwrap();
                let highlight = candidate_highlight_rect(first, text_width, dpi);
                assert_eq!(highlight.right, first.left + text_width + scaled(6, dpi));
                assert!(next.left - highlight.right >= scaled(12, dpi));
                for x in first.right..next.left {
                    assert_eq!(
                        layout.candidates.hit_test(
                            &snapshot,
                            PopupPoint {
                                x,
                                y: first.top + 1
                            },
                        ),
                        None,
                        "gap must not select a candidate at dpi={dpi}, x={x}",
                    );
                }
            }
        }

        #[test]
        fn candidate_highlight_padding_scales_and_stays_inside_its_cell() {
            for dpi in [0, 96, 144, 192, 480, u32::MAX] {
                let cell = PopupRect::new(10, 8, 210, 38);
                let rect = candidate_highlight_rect(cell, 30, dpi);
                assert_eq!(rect.right, (40 + scaled(6, dpi)).min(210));
                assert_eq!(rect.left, cell.left);
                assert_eq!(candidate_highlight_rect(cell, 0, dpi).right, cell.left);
                let narrow = PopupRect::new(10, 8, 11, 38);
                assert_eq!(
                    candidate_highlight_rect(narrow, 30, dpi).right,
                    narrow.right
                );
            }
        }

        #[test]
        fn candidate_highlight_gdi_has_round_corners_and_does_not_paint_next_cell() {
            struct Surface {
                dc: HDC,
                bitmap: HBITMAP,
                previous: HGDIOBJ,
            }
            impl Drop for Surface {
                fn drop(&mut self) {
                    unsafe {
                        let _ = SelectObject(self.dc, self.previous);
                        let _ = DeleteObject(self.bitmap);
                        let _ = DeleteDC(self.dc);
                    }
                }
            }
            let dc = unsafe { CreateCompatibleDC(None) };
            assert!(!dc.is_invalid());
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 100,
                    biHeight: -60,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) }
                .unwrap_or_else(|error| {
                    let _ = unsafe { DeleteDC(dc) };
                    panic!("create offscreen bitmap: {error}");
                });
            let previous = unsafe { SelectObject(dc, bitmap) };
            let surface = Surface {
                dc,
                bitmap,
                previous,
            };
            for background in [
                COLORREF(0x00ff_ffff),
                COLORREF(0x0020_2020),
                COLORREF(0x0038_7124),
            ] {
                let highlight = COLORREF(0x00d7_7800);
                for dpi in [96, 144, 192, 480] {
                    fill_rect(
                        surface.dc,
                        &RECT {
                            left: 0,
                            top: 0,
                            right: 100,
                            bottom: 60,
                        },
                        background,
                    );
                    let cell = PopupRect::new(10, 10, 90, 40);
                    let rect = candidate_highlight_rect(cell, 30, dpi);
                    assert!(fill_candidate_highlight(
                        surface.dc, &rect, dpi, highlight, background,
                    ));
                    assert_eq!(unsafe { GetPixel(surface.dc, 10, 10) }, background);
                    assert_eq!(unsafe { GetPixel(surface.dc, 25, 25) }, highlight);
                    assert_eq!(unsafe { GetPixel(surface.dc, rect.right, 25) }, background);
                    assert_eq!(unsafe { GetPixel(surface.dc, 90, 25) }, background);
                    let mut mixed = std::collections::BTreeSet::new();
                    for y in 0..60 {
                        for x in 0..100 {
                            let pixel = unsafe { GetPixel(surface.dc, x, y) };
                            if x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom
                            {
                                assert_eq!(pixel, background, "outside {x},{y} at {dpi} DPI");
                            } else {
                                assert_eq!(pixel, unsafe {
                                    GetPixel(surface.dc, rect.right - 1 - (x - rect.left), y)
                                });
                                assert_eq!(pixel, unsafe {
                                    GetPixel(surface.dc, x, rect.bottom - 1 - (y - rect.top))
                                });
                                if pixel != background && pixel != highlight {
                                    mixed.insert(pixel.0);
                                    for shift in [0, 8, 16] {
                                        let fg = (highlight.0 >> shift) & 255;
                                        let bg = (background.0 >> shift) & 255;
                                        let actual = (pixel.0 >> shift) & 255;
                                        assert!((fg.min(bg)..=fg.max(bg)).contains(&actual));
                                    }
                                }
                            }
                        }
                    }
                    assert!(mixed.len() > 1, "multiple AA coverage levels at {dpi} DPI");
                    assert!(!fill_candidate_highlight(
                        surface.dc,
                        &RECT::default(),
                        dpi,
                        highlight,
                        background,
                    ));
                    assert!(fill_candidate_highlight(
                        surface.dc,
                        &RECT {
                            left: 1,
                            top: 1,
                            right: 2,
                            bottom: 2
                        },
                        dpi,
                        highlight,
                        background,
                    ));
                    for (width, height) in [(1, 1), (1, 3), (2, 2), (3, 5), (5, 2)] {
                        let tiny = RECT {
                            left: 2,
                            top: 2,
                            right: 2 + width,
                            bottom: 2 + height,
                        };
                        assert!(fill_candidate_highlight(
                            surface.dc, &tiny, dpi, highlight, background
                        ));
                        for y in 0..height {
                            for x in 0..width {
                                let pixel = unsafe { GetPixel(surface.dc, 2 + x, 2 + y) };
                                assert_eq!(pixel, unsafe {
                                    GetPixel(surface.dc, 2 + width - 1 - x, 2 + y)
                                });
                                assert_eq!(pixel, unsafe {
                                    GetPixel(surface.dc, 2 + x, 2 + height - 1 - y)
                                });
                            }
                        }
                    }
                    for invalid in [
                        RECT {
                            left: 2,
                            top: 2,
                            right: 1,
                            bottom: 3,
                        },
                        RECT {
                            left: 2,
                            top: 2,
                            right: 3,
                            bottom: 1,
                        },
                        RECT {
                            left: i32::MIN,
                            top: 0,
                            right: i32::MAX,
                            bottom: 1,
                        },
                        RECT {
                            left: 0,
                            top: 0,
                            right: 100_000,
                            bottom: 100_000,
                        },
                    ] {
                        assert!(!fill_candidate_highlight(
                            surface.dc, &invalid, dpi, highlight, background
                        ));
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) use windows_impl::paint_skin_preview;
#[cfg(target_os = "windows")]
pub use windows_impl::{CandidatePopupWindow, PopupError};

#[cfg(test)]
mod tests {
    use super::{popup_palette, PopupPalette, DARK_PALETTE, LIGHT_PALETTE};
    use crate::settings::Theme;

    #[test]
    fn target_budget_uses_target_dpi_and_clamps_or_falls_back() {
        use super::target_candidate_width_budget as budget;
        // Same physical work area, two possible destination screens.
        assert_eq!(budget(800, 96), 512);
        assert_eq!(budget(800, 192), 352);
        // There is deliberately no old-window DPI input: going in either
        // direction must produce the destination's budget.
        for (target_dpi, expected) in [(192, 352), (96, 512), (192, 352)] {
            assert_eq!(budget(800, target_dpi), expected);
        }
        assert_eq!(budget(1120, 192), 512);
        assert_eq!(budget(1, 192), 1);
        assert_eq!(budget(0, 192), 512);
        assert_eq!(budget(800, 0), 512);
        assert_eq!(budget(i32::MAX, 96), 512);
    }

    fn system_palette() -> PopupPalette {
        PopupPalette {
            background: 1,
            text: 2,
            highlight: 3,
            highlight_text: 4,
        }
    }

    #[test]
    fn fixed_themes_select_their_palette() {
        assert_eq!(popup_palette(Theme::Light, system_palette()), LIGHT_PALETTE);
        assert_eq!(popup_palette(Theme::Dark, system_palette()), DARK_PALETTE);
    }

    #[test]
    fn system_theme_uses_supplied_system_colors() {
        assert_eq!(
            popup_palette(Theme::System, system_palette()),
            system_palette()
        );
    }
}
