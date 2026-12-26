//! 纯 Rust/Win32 的 Flower 设置窗口。
//!
//! 此模块只由独立的 `flower-settings` 可执行文件使用。窗口拥有自己的
//! 消息循环与初始词典读取线程，不影响 DLL 中 TSF 服务的宿主消息循环。

use std::cell::RefCell;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    mpsc, Arc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{Error as WindowsError, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, FALSE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetSysColorBrush, SetBkMode, SetTextColor, UpdateWindow,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_BTNFACE, DEFAULT_CHARSET, DEFAULT_PITCH,
    FF_DONTCARE, FW_NORMAL, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW, GetDlgCtrlID,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsDialogMessageW, IsIconic, IsWindow, IsWindowVisible, LoadCursorW,
    MessageBoxW, MoveWindow, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SendMessageW, SetDlgItemTextW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, TranslateMessage, UnregisterClassW, BN_CLICKED, CBS_DROPDOWNLIST, CB_ADDSTRING,
    CB_ERR, CB_GETCURSEL, CB_GETDROPPEDSTATE, CB_SETCURSEL, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, ES_AUTOHSCROLL, ES_NUMBER, EVENT_SYSTEM_FOREGROUND, GWLP_USERDATA, GWL_EXSTYLE,
    HMENU, IDCANCEL, IDC_ARROW, IDOK, IDYES, MB_ICONERROR, MB_OK, MB_YESNO, MSG, PM_REMOVE,
    SW_HIDE, SW_SHOW, SW_SHOWNORMAL, WINEVENT_OUTOFCONTEXT, WM_CLOSE, WM_COMMAND, WM_CREATE,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_KEYDOWN, WM_NCCREATE, WM_NCDESTROY,
    WM_SYSCOLORCHANGE, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_EX_CONTROLPARENT, WS_EX_TOOLWINDOW,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::platform::symbol_ui::{SymbolCategory, SymbolPaging};
use crate::settings::{
    parse_candidate_page_size_input, Settings, SettingsStore, Skin, Theme, WritingShortcut,
    WritingShortcuts, MAX_CANDIDATE_PAGE_SIZE, MIN_CANDIDATE_PAGE_SIZE,
};
use crate::user_dictionary::{DictionaryStore, UserDictionary};

const DICTIONARY_TIMER: usize = 0x4644;
type DictionaryResult = Result<UserDictionary, String>;

struct InitialDictionaryLoad {
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<DictionaryResult>,
    worker: Option<JoinHandle<()>>,
}

impl InitialDictionaryLoad {
    fn start(load: impl FnOnce() -> DictionaryResult + Send + 'static) -> Result<Self, String> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let token = cancelled.clone();
        let (sender, result) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("settings-dictionary".into())
            .spawn(move || {
                if token.load(Ordering::Acquire) {
                    return;
                }
                let result = catch_unwind(AssertUnwindSafe(load))
                    .unwrap_or_else(|_| Err("词典读取线程失败".into()));
                if !token.load(Ordering::Acquire) {
                    let _ = sender.send(result);
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            cancelled,
            result,
            worker: Some(worker),
        })
    }
}

impl Drop for InitialDictionaryLoad {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        // Store reads cannot be interrupted mid-I/O. Join before releasing the
        // window-owned state; no worker ever holds an HWND or UI pointer.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

const WINDOW_CLASS_NAME: PCWSTR = windows::core::w!("Flower.SettingsWindow");
const FONT_FACE: PCWSTR = windows::core::w!("Microsoft YaHei UI");
const BASE_DPI: u32 = 96;
const CLIENT_WIDTH: i32 = 868;
const CLIENT_HEIGHT: i32 = 536;
const BACKGROUND: COLORREF = COLORREF(0x00f7f6f2);
const WHITE: COLORREF = COLORREF(0x00ffffff);
const TEXT: COLORREF = COLORREF(0x00332b1c);
const MUTED: COLORREF = COLORREF(0x007b7161);
const ACCENT: COLORREF = COLORREF(0x00695d13);
const BORDER: COLORREF = COLORREF(0x00ebe8e0);
const DANGER: COLORREF = COLORREF(0x003636a6);
const CONTENT_LEFT: i32 = 184;
const SET_DEFAULT_ID: i32 = 431;
const UPDATE_ID: i32 = 432;
const MAINTENANCE: [(&str, i32); 2] = [("设为默认输入法", SET_DEFAULT_ID), ("检查更新", UPDATE_ID)];
const UPDATE_LEXICON_ID: i32 = 434;
const CATEGORY_ID: i32 = 400;
const DRAFT_SHORTCUT_ID: i32 = 410;
const RESET_SHORTCUTS_ID: i32 = 412;
const EXPAND_SHORTCUT_ID: i32 = 413;
const SYMBOL_SHORTCUT_ID: i32 = 414;
const SYMBOL_CATEGORY_ID: i32 = 415;
const SYMBOL_PREV_ID: i32 = 417;
const SYMBOL_NEXT_ID: i32 = 418;
const SYMBOL_PAGE_LABEL_ID: i32 = 419;
const SYMBOL_CELL_ID_BASE: i32 = 500;
const SYMBOL_CELL_ID_LAST: i32 = SYMBOL_CELL_ID_BASE + SYMBOL_CELLS as i32 - 1;
const SYMBOL_COLUMNS: usize = 8;
const SYMBOL_ROWS: usize = 5;
const SYMBOL_CELLS: usize = SYMBOL_COLUMNS * SYMBOL_ROWS;
/// Page index of the「特殊符号」category: the only page with the symbol grid.
const SYMBOL_CATEGORY_INDEX: usize = 4;
const SYMBOL_SHORTCUT_LABEL_ID: i32 = 425;
const SYMBOL_CATEGORY_LABEL_ID: i32 = 426;
const SYMBOL_HINT_ID: i32 = 427;
const SHORTCUT_LABELS: [&str; 4] = ["AI 帮写", "AI 润色", "AI 扩写", "特殊符号"];
const WRITING_SHORTCUT_HINT: PCWSTR = windows::core::w!(
    "点击右侧按键录制，按 Esc 取消。修改或恢复默认后请保存。\n录制扩写快捷键时，单按 Backspace 或 Delete 可停用该快捷键。\n快捷键仅在使用 Flower 时有效。单独的 Ctrl 组合留给当前应用。\nWindows 可能会优先处理 Win 组合或 Ctrl+Space。"
);
const SYMBOL_SHORTCUT_HINT: PCWSTR = windows::core::w!(
    "点击上方按键录制，按 Esc 取消。单按 Backspace 或 Delete 可停用快捷键。\n点击下方符号可插入到刚才打字的位置，输入时也可按快捷键打开符号面板。"
);
const SHORTCUT_IDS: [i32; 4] = [
    DRAFT_SHORTCUT_ID,
    411,
    EXPAND_SHORTCUT_ID,
    SYMBOL_SHORTCUT_ID,
];
const CATEGORY_CAPTIONS: [&str; 5] = ["常规", "AI 功能", "快捷键", "词库与学习", "特殊符号"];

/// Selection and paging state of the settings symbol grid.
///
/// The grid is a fixed 8 x 5 page of owner-drawn buttons, so the rules stay
/// pure and are unit tested without a window station.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct SymbolGrid {
    /// Index into `symbol_ui::categories()`.
    category: usize,
    page: usize,
    /// Page-local cell index of the highlighted symbol.
    selected: Option<usize>,
}

impl SymbolGrid {
    fn paging(&self, item_count: usize) -> SymbolPaging {
        SymbolPaging::new(item_count, SYMBOL_CELLS, self.page)
    }

    /// A different category reopens on its first page without a highlight.
    fn select_category(&mut self, category: usize) {
        if self.category != category {
            self.category = category;
            self.page = 0;
            self.selected = None;
        }
    }

    /// Keeps a stale page or highlight inside a shrunken item list.
    fn clamp(&mut self, item_count: usize) {
        let paging = self.paging(item_count);
        self.page = paging.page;
        if self.selected.is_some_and(|cell| cell >= paging.visible()) {
            self.selected = None;
        }
    }

    /// Turns one page; reports whether a page exists in that direction.
    fn turn_page(&mut self, item_count: usize, forward: bool) -> bool {
        let paging = self.paging(item_count);
        let target = if forward {
            paging.next()
        } else {
            paging.previous()
        };
        match target {
            Some(page) => {
                self.page = page;
                self.selected = None;
                true
            }
            None => false,
        }
    }

    /// Highlights one page-local cell of the current page.
    fn select_cell(&mut self, item_count: usize, cell: usize) -> bool {
        if cell >= self.paging(item_count).visible() {
            return false;
        }
        self.selected = Some(cell);
        true
    }
}

fn select_shortcuts(c: SettingsControls, shortcuts: WritingShortcuts) {
    for (control, value) in c.shortcuts.into_iter().zip([
        Some(shortcuts.draft),
        Some(shortcuts.polish),
        shortcuts.expand,
    ]) {
        show_shortcut_control(control, value);
    }
}

/// The special symbol chord is `None` when disabled, stored as an empty
/// GWLP_USERDATA exactly like a disabled expansion chord.
fn select_symbol_shortcut(c: SettingsControls, symbol: Option<WritingShortcut>) {
    show_shortcut_control(c.shortcuts[3], symbol);
}

fn show_shortcut_control(control: HWND, value: Option<WritingShortcut>) {
    let text = wide_null(&value.map_or_else(|| "未设置".into(), |s| s.label()));
    unsafe {
        SetWindowLongPtrW(
            control,
            GWLP_USERDATA,
            value.map_or(0, |s| {
                s.key as crate::platform::WindowLong
                    | ((s.modifiers as crate::platform::WindowLong) << 16)
            }),
        );
        let _ =
            windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(control, PCWSTR(text.as_ptr()));
    }
}

fn category_controls(c: SettingsControls) -> [Vec<HWND>; 5] {
    [
        vec![
            c.headings[2],
            c.labels[0],
            c.labels[1],
            c.labels[2],
            c.labels[3],
            c.page_edit,
            c.skin_label,
            c.skin_combo,
            c.skin_preview,
            c.enter_literal,
            c.arrows_edit,
            c.script_shortcut,
            c.theme_combo,
            c.script_combo,
        ],
        vec![
            c.headings[3],
            c.online_ai,
            c.online_ai_hint,
            c.online_settings,
            c.model_api_settings,
            c.ai_correction,
            c.ai_scope_compatibility,
            c.ai_correction_hint,
            c.restore_send_confirmation,
        ],
        vec![
            c.shortcut_title,
            c.shortcut_labels[0],
            c.shortcut_labels[1],
            c.shortcut_labels[2],
            c.shortcuts[0],
            c.shortcuts[1],
            c.shortcuts[2],
            c.reset_shortcuts,
            c.shortcut_hint,
        ],
        vec![
            c.headings[4],
            c.headings[5],
            c.learning,
            c.pause_history,
            c.learning_hint,
            c.clear_learning,
            c.backup,
            c.restore,
            c.emoji_candidates,
            c.update_lexicon,
            c.domain_combo,
            c.domain_enabled,
            c.import_domain,
            c.export_domain,
            c.dictionary_status,
            c.word_label,
            c.word_edit,
            c.word_action,
            c.word_apply,
        ],
        vec![
            c.headings[6],
            c.shortcut_labels[3],
            c.shortcuts[3],
            c.symbol_hint,
            c.symbol_category_label,
            c.symbol_category,
            c.symbol_prev,
            c.symbol_next,
            c.symbol_page_label,
        ]
        .into_iter()
        .chain(c.symbol_cells.into_iter().filter(|cell| !cell.is_invalid()))
        .collect(),
    ]
}

fn show_category(state: &RefCell<SettingsUiState>, category: usize) {
    state.borrow_mut().controls.category = category;
    let c = state.borrow().controls;
    for (index, controls) in category_controls(c).into_iter().enumerate() {
        for control in controls {
            unsafe {
                let _ = ShowWindow(control, if index == category { SW_SHOW } else { SW_HIDE });
            }
        }
    }
    // The symbol grid hides the cells the current page does not fill, so the
    // page has to be rebuilt after every switch into it.
    if category == SYMBOL_CATEGORY_INDEX {
        refresh_symbol_grid(state);
    }
    // Selection is painted separately; keep accessible captions stable.
    for (index, caption) in CATEGORY_CAPTIONS.into_iter().enumerate() {
        let text = wide_null(caption);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                c.categories[index],
                PCWSTR(text.as_ptr()),
            );
        }
    }
    unsafe {
        let parent = windows::Win32::UI::WindowsAndMessaging::GetParent(c.categories[0]);
        if let Ok(parent) = parent {
            let _ = windows::Win32::Graphics::Gdi::RedrawWindow(
                parent,
                None,
                None,
                windows::Win32::Graphics::Gdi::RDW_INVALIDATE
                    | windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN
                    | windows::Win32::Graphics::Gdi::RDW_UPDATENOW,
            );
        }
    }
}

fn paint_settings(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::*;
    // All selected objects are stock objects; restore the DC before EndPaint.
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut paint);
        paint_canvas(hwnd, dc, &paint.rcPaint);
        let _ = EndPaint(hwnd, &paint);
    }
}

fn paint_canvas(hwnd: HWND, dc: HDC, rect: &RECT) {
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let saved = SaveDC(dc);
        let brush = GetStockObject(DC_BRUSH);
        SelectObject(dc, brush);
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, WHITE);
        FillRect(dc, rect, windows::Win32::Graphics::Gdi::HBRUSH(brush.0));
        SetDCBrushColor(dc, BACKGROUND);
        SetDCPenColor(dc, BORDER);
        let dpi = GetDpiForWindow(hwnd).max(BASE_DPI);
        if let Some(state) = settings_state_pointer(hwnd).as_ref() {
            let c = state.borrow().controls;
            // Themed child controls request their parent's background with
            // an existing viewport translation. Preserve it when scrolling.
            let _ = OffsetViewportOrgEx(dc, -c.scroll_x, -c.scroll_y, None);
        }
        let panel = RECT {
            left: 0,
            top: 0,
            right: scaled(CONTENT_LEFT, dpi),
            bottom: rect.bottom + scaled(CLIENT_HEIGHT, dpi),
        };
        FillRect(dc, &panel, HBRUSH(brush.0));
        SetDCBrushColor(dc, BORDER);
        for y in [76, 454] {
            let line = RECT {
                left: scaled(216, dpi),
                top: scaled(y, dpi),
                right: scaled(836, dpi),
                bottom: scaled(y, dpi) + 1,
            };
            FillRect(dc, &line, HBRUSH(brush.0));
        }
        let _ = RestoreDC(dc, saved);
    }
}

fn paint_button(item: &windows::Win32::UI::Controls::DRAWITEMSTRUCT) {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Controls::{ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};
    unsafe {
        let saved = SaveDC(item.hDC);
        SelectObject(item.hDC, GetStockObject(DC_BRUSH));
        SelectObject(item.hDC, GetStockObject(DC_PEN));
        let active_category = if (CATEGORY_ID as u32..CATEGORY_ID as u32 + 5).contains(&item.CtlID)
        {
            windows::Win32::UI::WindowsAndMessaging::GetParent(item.hwndItem)
                .ok()
                .and_then(|parent| settings_state_pointer(parent).as_ref())
                .map(|state| {
                    state.borrow().controls.category == (item.CtlID as i32 - CATEGORY_ID) as usize
                })
                .unwrap_or(false)
        } else {
            false
        };
        // All five category buttons share the tab look, including 特殊符号.
        let nav = (CATEGORY_ID as u32..=CATEGORY_ID as u32 + 4).contains(&item.CtlID);
        let primary = item.CtlID == SAVE_BUTTON_ID as u32;
        let disabled = item.itemState.0 & ODS_DISABLED.0 != 0;
        let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
        let fill = if disabled {
            BORDER
        } else if active_category {
            COLORREF(0x00e7ede0)
        } else if nav && !pressed {
            BACKGROUND
        } else if primary {
            if pressed {
                COLORREF(0x0050520b)
            } else {
                ACCENT
            }
        } else {
            if pressed {
                BORDER
            } else {
                WHITE
            }
        };
        // RoundRect leaves the four corners untouched on an owner-drawn DC.
        let sidebar = nav || matches!(item.CtlID as i32, SET_DEFAULT_ID | UPDATE_ID);
        SetDCBrushColor(item.hDC, if sidebar { BACKGROUND } else { WHITE });
        FillRect(item.hDC, &item.rcItem, HBRUSH(GetStockObject(DC_BRUSH).0));
        SetDCBrushColor(item.hDC, fill);
        SetDCPenColor(item.hDC, if primary || nav { fill } else { BORDER });
        let r = item.rcItem;
        let dpi = GetDpiForWindow(item.hwndItem).max(BASE_DPI);
        let _ = RoundRect(
            item.hDC,
            r.left,
            r.top,
            r.right,
            r.bottom,
            scaled(12, dpi),
            scaled(12, dpi),
        );
        SetBkMode(item.hDC, TRANSPARENT);
        SetTextColor(
            item.hDC,
            if disabled {
                MUTED
            } else if primary {
                WHITE
            } else if active_category {
                ACCENT
            } else if item.CtlID == CLEAR_LEARNING_ID as u32 {
                DANGER
            } else {
                TEXT
            },
        );
        let font = SendMessageW(
            item.hwndItem,
            windows::Win32::UI::WindowsAndMessaging::WM_GETFONT,
            WPARAM(0),
            LPARAM(0),
        );
        if font.0 != 0 {
            SelectObject(item.hDC, HGDIOBJ(font.0 as *mut c_void));
        }
        let mut text = [0u16; 128];
        let length = GetWindowTextW(item.hwndItem, &mut text) as usize;
        let mut text_rect = r;
        if nav {
            text_rect.left += scaled(18, dpi);
        }
        if pressed {
            text_rect.top += 1;
        }
        DrawTextW(
            item.hDC,
            &mut text[..length],
            &mut text_rect,
            (if nav { DT_LEFT } else { DT_CENTER }) | DT_VCENTER | DT_SINGLELINE,
        );
        if item.itemState.0 & ODS_FOCUS.0 != 0 {
            let inset = scaled(4, dpi);
            let focus = RECT {
                left: r.left + inset,
                top: r.top + inset,
                right: r.right - inset,
                bottom: r.bottom - inset,
            };
            let _ = DrawFocusRect(item.hDC, &focus);
        }
        let _ = RestoreDC(item.hDC, saved);
    }
}

/// Owner-drawn symbol cell: a rounded tile that turns into an accent tile when
/// the symbol it shows was the last one clicked.
fn paint_symbol_cell(item: &windows::Win32::UI::Controls::DRAWITEMSTRUCT, selected: bool) {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Controls::{ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};
    unsafe {
        let saved = SaveDC(item.hDC);
        SelectObject(item.hDC, GetStockObject(DC_BRUSH));
        SelectObject(item.hDC, GetStockObject(DC_PEN));
        let r = item.rcItem;
        let dpi = GetDpiForWindow(item.hwndItem).max(BASE_DPI);
        let disabled = item.itemState.0 & ODS_DISABLED.0 != 0;
        let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
        SetDCBrushColor(item.hDC, WHITE);
        FillRect(item.hDC, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
        let fill = if disabled {
            BACKGROUND
        } else if selected {
            COLORREF(0x00e7ede0)
        } else if pressed {
            BORDER
        } else {
            WHITE
        };
        SetDCBrushColor(item.hDC, fill);
        SetDCPenColor(item.hDC, if selected { ACCENT } else { BORDER });
        let _ = RoundRect(
            item.hDC,
            r.left,
            r.top,
            r.right,
            r.bottom,
            scaled(8, dpi),
            scaled(8, dpi),
        );
        SetBkMode(item.hDC, TRANSPARENT);
        SetTextColor(
            item.hDC,
            if disabled {
                MUTED
            } else if selected {
                ACCENT
            } else {
                TEXT
            },
        );
        let font = SendMessageW(
            item.hwndItem,
            windows::Win32::UI::WindowsAndMessaging::WM_GETFONT,
            WPARAM(0),
            LPARAM(0),
        );
        if font.0 != 0 {
            SelectObject(item.hDC, HGDIOBJ(font.0 as *mut c_void));
        }
        let mut text = [0u16; 128];
        let length = GetWindowTextW(item.hwndItem, &mut text) as usize;
        let mut text_rect = r;
        DrawTextW(
            item.hDC,
            &mut text[..length],
            &mut text_rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if item.itemState.0 & ODS_FOCUS.0 != 0 {
            let inset = scaled(3, dpi);
            let focus = RECT {
                left: r.left + inset,
                top: r.top + inset,
                right: r.right - inset,
                bottom: r.bottom - inset,
            };
            let _ = DrawFocusRect(item.hDC, &focus);
        }
        let _ = RestoreDC(item.hDC, saved);
    }
}

const PAGE_LABEL_ID: i32 = 100;
const PAGE_EDIT_ID: i32 = 101;
const PAGE_HINT_ID: i32 = 102;
const THEME_LABEL_ID: i32 = 103;
const THEME_COMBO_ID: i32 = 104;
const NOTICE_ID: i32 = 105;
const LEARNING_ID: i32 = 106;
const CLEAR_LEARNING_ID: i32 = 107;
const DOMAIN_COMBO_ID: i32 = 108;
const DOMAIN_ENABLED_ID: i32 = 109;
const DICTIONARY_STATUS_ID: i32 = 110;
const AI_CORRECTION_ID: i32 = 111;
const AI_CORRECTION_HINT_ID: i32 = 112;
const LEARNING_HINT_ID: i32 = 113;
const AI_SCOPE_COMPATIBILITY_ID: i32 = 114;
const SCRIPT_LABEL_ID: i32 = 119;
const SCRIPT_COMBO_ID: i32 = 120;
const SKIN_LABEL_ID: i32 = 121;
const SKIN_COMBO_ID: i32 = 122;
const SKIN_PREVIEW_ID: i32 = 123;
const WORD_LABEL_ID: i32 = 127;
const WORD_EDIT_ID: i32 = 128;
const WORD_ACTION_ID: i32 = 129;
const WORD_APPLY_ID: i32 = 130;
const PAUSE_HISTORY_ID: i32 = 131;
const BACKUP_ID: i32 = 132;
const RESTORE_ID: i32 = 133;
const IMPORT_DOMAIN_ID: i32 = 134;
const EXPORT_DOMAIN_ID: i32 = 135;

const WORD_ACTIONS: &[(&str, crate::user_dictionary::WordAction)] = {
    use crate::engine::CandidatePreference::*;
    use crate::user_dictionary::WordAction::*;
    &[
        ("添加个人词", Add),
        ("置顶", Prefer(Pin)),
        ("降权", Prefer(Lower)),
        ("隐藏", Prefer(Hide)),
        ("恢复排序", Reset),
        ("删除个人记录", Delete),
        ("仅忘记学习", Forget),
    ]
};
const SAVE_BUTTON_ID: i32 = IDOK.0;
const CANCEL_BUTTON_ID: i32 = IDCANCEL.0;

/// Runs the settings window on the current thread and returns after it closes.
pub fn run_settings_app() -> Result<(), String> {
    initialize_standard_controls()?;
    let store = match SettingsStore::for_current_user() {
        Ok(store) => store,
        Err(error) => {
            let message = format!("无法确定当前用户的设置路径：{error}");
            message_box(
                HWND::default(),
                &message,
                "Flower 设置",
                MB_OK | MB_ICONERROR,
            );
            return Err(message);
        }
    };
    let settings = match store.load() {
        Ok(settings) => {
            let _ = super::shared_appearance::publish(&settings);
            settings
        }
        Err(error) => {
            let message = format!(
                "无法读取设置文件：{error}\n\n路径：{}\n\n是否使用默认设置继续？\n\
                 选择“否”将退出，并且不会覆盖现有文件。",
                store.path().display()
            );
            if message_box(
                HWND::default(),
                &message,
                "Flower 设置",
                MB_YESNO | MB_ICONERROR,
            ) != IDYES
            {
                return Ok(());
            }
            Settings::default()
        }
    };

    // SAFETY: The executable module handle is used only to register and create
    // this process's settings window. The cursor is the shared system arrow.
    let instance = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map(HINSTANCE::from)
        .map_err(|error| format!("无法获取设置程序模块：{error}"))?;
    let cursor = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }
        .map_err(|error| format!("无法加载窗口光标：{error}"))?;
    let background = unsafe { GetSysColorBrush(COLOR_BTNFACE) };
    // Shared module resources live for the lifetime of the settings process.
    let icon = |metric| unsafe {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let size = GetSystemMetrics(metric);
        LoadImageW(
            instance,
            PCWSTR(crate::registration::FLOWER_ICON_RESOURCE_ID as usize as *const u16),
            IMAGE_ICON,
            size,
            size,
            LR_SHARED,
        )
        .map(|handle| HICON(handle.0))
        .unwrap_or_default()
    };
    let window_class = WNDCLASSEXW {
        hIcon: icon(windows::Win32::UI::WindowsAndMessaging::SM_CXICON),
        hIconSm: icon(windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON),
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(settings_window_proc),
        hInstance: instance,
        hCursor: cursor,
        hbrBackground: background,
        lpszClassName: WINDOW_CLASS_NAME,
        ..Default::default()
    };

    // SAFETY: `window_class` is fully initialized and points only to static
    // names and this module's window procedure.
    if unsafe { RegisterClassExW(&window_class) } == 0 {
        return Err(format!(
            "无法注册设置窗口类：{}",
            WindowsError::from_win32()
        ));
    }

    let dictionary_store = match DictionaryStore::for_current_user() {
        Ok(store) => store,
        Err(error) => {
            let _ = unsafe { UnregisterClassW(WINDOW_CLASS_NAME, instance) };
            return Err(format!("无法确定当前用户词典路径：{error}"));
        }
    };
    let state = Box::new(RefCell::new(SettingsUiState {
        store,
        dictionary_store,
        settings,
        controls: SettingsControls::default(),
        fonts: Vec::new(),
        saving: false,
        creation_error: None,
        domain_names: Vec::new(),
        dictionary_ready: false,
        initial_dictionary: None,
        initial_started: false,
        foreground_hook: None,
        #[cfg(test)]
        initial_loader: None,
    }));
    let state_pointer = state_pointer(state.as_ref());
    let dpi = unsafe { GetDpiForSystem() }.max(BASE_DPI);
    let style = WS_OVERLAPPED
        | WS_CAPTION
        | WS_SYSMENU
        | WS_MINIMIZEBOX
        | windows::Win32::UI::WindowsAndMessaging::WS_SIZEBOX
        | windows::Win32::UI::WindowsAndMessaging::WS_HSCROLL
        | WS_VSCROLL;
    let mut window_rect = RECT {
        left: 0,
        top: 0,
        right: scaled(CLIENT_WIDTH, dpi),
        bottom: scaled(CLIENT_HEIGHT, dpi),
    };
    let adjusted = unsafe {
        AdjustWindowRectExForDpi(&mut window_rect, style, FALSE, WS_EX_CONTROLPARENT, dpi)
    };
    if let Err(error) = adjusted {
        drop(state);
        let _ = unsafe { UnregisterClassW(WINDOW_CLASS_NAME, instance) };
        return Err(format!("无法计算设置窗口尺寸：{error}"));
    }
    let mut work_area = RECT::default();
    if unsafe {
        windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETWORKAREA,
            0,
            Some((&mut work_area as *mut RECT).cast()),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
    {
        window_rect.right = window_rect.left
            + (window_rect.right - window_rect.left)
                .min((work_area.right - work_area.left - 24).max(240));
        window_rect.bottom = window_rect.top
            + (window_rect.bottom - window_rect.top)
                .min((work_area.bottom - work_area.top - 24).max(200));
    }

    // SAFETY: The class is registered, the create parameter points to `state`
    // for the duration of the message loop, and the window starts hidden.
    let window_title = wide_null("Flower 设置");
    let created = unsafe {
        CreateWindowExW(
            WS_EX_CONTROLPARENT,
            WINDOW_CLASS_NAME,
            PCWSTR(window_title.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            window_rect.right - window_rect.left,
            window_rect.bottom - window_rect.top,
            HWND::default(),
            HMENU::default(),
            instance,
            Some(state_pointer),
        )
    };
    let hwnd = match created {
        Ok(hwnd) => hwnd,
        Err(error) => {
            let detail = state
                .try_borrow_mut()
                .ok()
                .and_then(|mut state| state.creation_error.take())
                .unwrap_or_else(|| format!("{error}"));
            delete_all_fonts(state.as_ref());
            drop(state);
            let _ = unsafe { UnregisterClassW(WINDOW_CLASS_NAME, instance) };
            return Err(format!("无法创建设置窗口：{detail}"));
        }
    };

    unsafe {
        // ShowWindow reports the previous visibility state, not success.
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);
    }
    let page_edit = state
        .try_borrow()
        .ok()
        .map(|state| state.controls.page_edit)
        .unwrap_or_default();
    if !page_edit.is_invalid() {
        let _ = unsafe { SetFocus(page_edit) };
    }

    let mut message = MSG::default();
    let loop_result = loop {
        // SAFETY: `message` is writable storage for the thread message queue.
        let result = unsafe { GetMessageW(&mut message, HWND::default(), 0, 0) };
        if result.0 == -1 {
            break Err("读取设置窗口消息失败".to_owned());
        }
        if result.0 == 0 {
            break Ok(());
        }

        // Owner-draw buttons do not advertise DLGC_DEFPUSHBUTTON. Route
        // Enter/Esc before IsDialogMessage can synthesize the default IDOK.
        if preprocess_settings_key(hwnd, state.as_ref(), &message) {
            ensure_settings_focus_visible(hwnd, state.as_ref());
            continue;
        }
        // SAFETY: Both the dialog and message belong to this thread.
        // Tab/Shift+Tab, Space and all remaining dialog keys stay native.
        if unsafe { IsDialogMessageW(hwnd, &message) }.as_bool() {
            ensure_settings_focus_visible(hwnd, state.as_ref());
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        ensure_settings_focus_visible(hwnd, state.as_ref());
    };

    let cleanup = cleanup_window(hwnd, state.as_ref());
    let creation_error = state
        .try_borrow_mut()
        .ok()
        .and_then(|mut state| state.creation_error.take());

    if matches!(
        cleanup,
        WindowCleanup::DetachFailed | WindowCleanup::UnattachedLiveWindow
    ) {
        // The window may still reference this state. Leaking the state and
        // its GDI handles is safer than freeing memory a WndProc can reach.
        let message = match cleanup {
            WindowCleanup::DetachFailed => "无法分离设置窗口状态，已停止释放设置状态".to_owned(),
            WindowCleanup::UnattachedLiveWindow => {
                "设置窗口句柄不再属于当前状态，未销毁可能是其他窗口的句柄".to_owned()
            }
            _ => unreachable!(),
        };
        let unregister = unsafe { UnregisterClassW(WINDOW_CLASS_NAME, instance) };
        std::mem::forget(state);
        return Err(match unregister {
            Ok(()) => message,
            Err(error) => format!("{message}；注销窗口类也失败：{error}"),
        });
    }

    if matches!(
        cleanup,
        WindowCleanup::Destroyed | WindowCleanup::AlreadyGone
    ) {
        delete_all_fonts(state.as_ref());
    }

    drop(state);
    let unregister = unsafe { UnregisterClassW(WINDOW_CLASS_NAME, instance) };
    match (creation_error, unregister, cleanup, loop_result) {
        (Some(error), _, _, _) => Err(error),
        (None, Err(error), _, _) => Err(format!("无法注销设置窗口类：{error}")),
        (None, Ok(()), WindowCleanup::DestroyedFailed, _) => {
            Err("设置窗口状态已分离，但销毁窗口失败".to_owned())
        }
        (None, Ok(()), _, result) => result,
    }
}

fn initialize_standard_controls() -> Result<(), String> {
    use windows::Win32::UI::Controls::{
        InitCommonControlsEx, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
    };
    let controls = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_STANDARD_CLASSES,
    };
    // Called only by the standalone settings entry point and owned fixtures,
    // never by TSF activation or DLL initialization.
    if unsafe { InitCommonControlsEx(&controls) }.as_bool() {
        Ok(())
    } else {
        Err("无法初始化设置窗口的标准控件。".to_owned())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SettingsKeyRoute {
    Dialog,
    NativeDropdown,
    Command(i32),
}

fn settings_key_route(
    hwnd: HWND,
    state: &RefCell<SettingsUiState>,
    message: &MSG,
) -> SettingsKeyRoute {
    use windows::Win32::UI::WindowsAndMessaging::IsChild;
    if message.message != WM_KEYDOWN
        || !matches!(message.wParam.0 as u16, key if key == VK_RETURN.0 || key == VK_ESCAPE.0)
        || !window_is_owned(hwnd, state)
        || (message.hwnd != hwnd && !unsafe { IsChild(hwnd, message.hwnd) }.as_bool())
    {
        return SettingsKeyRoute::Dialog;
    }
    // Bypass IsDialogMessage as well: the open combo must consume Enter/Esc
    // itself, not let the dialog turn them into save/close commands.
    if theme_dropdown_open(state) {
        return SettingsKeyRoute::NativeDropdown;
    }
    let command = if message.wParam.0 == VK_ESCAPE.0 as usize {
        CANCEL_BUTTON_ID
    } else {
        // WM_KEYDOWN's HWND is its focus target; no global focus lookup or
        // handle from another window may determine a settings action.
        match unsafe { GetDlgCtrlID(message.hwnd) } {
            WORD_EDIT_ID | WORD_ACTION_ID | WORD_APPLY_ID => WORD_APPLY_ID,
            id @ (CANCEL_BUTTON_ID | CLEAR_LEARNING_ID | LEARNING_ID | PAUSE_HISTORY_ID
            | DOMAIN_ENABLED_ID | BACKUP_ID | RESTORE_ID | IMPORT_DOMAIN_ID
            | EXPORT_DOMAIN_ID | UPDATE_LEXICON_ID) => id,
            id @ (390
            | 391
            | 392
            | DRAFT_SHORTCUT_ID
            | 411
            | EXPAND_SHORTCUT_ID
            | SYMBOL_SHORTCUT_ID
            | RESET_SHORTCUTS_ID
            | SYMBOL_PREV_ID
            | SYMBOL_NEXT_ID
            | SYMBOL_CELL_ID_BASE..=SYMBOL_CELL_ID_LAST
            | 400..=404) => id,
            _ => SAVE_BUTTON_ID,
        }
    };
    SettingsKeyRoute::Command(command)
}

fn restore_shortcut_hints(c: SettingsControls) {
    use windows::Win32::UI::WindowsAndMessaging::SetWindowTextW;
    unsafe {
        let _ = SetWindowTextW(c.shortcut_hint, WRITING_SHORTCUT_HINT);
        let _ = SetWindowTextW(c.symbol_hint, SYMBOL_SHORTCUT_HINT);
    }
}

fn shortcut_error(
    index: usize,
    value: WritingShortcut,
    writing: WritingShortcuts,
    symbol: Option<WritingShortcut>,
) -> String {
    let bindings = [
        Some(writing.draft),
        Some(writing.polish),
        writing.expand,
        symbol,
    ];
    if let Some((other, _)) = bindings
        .into_iter()
        .enumerate()
        .find(|(i, v)| *i != index && *v == Some(value))
    {
        format!(
            "{} 已分配给「{}」，原值未更改。",
            value.label(),
            SHORTCUT_LABELS[other]
        )
    } else if value == WritingShortcut::new(0x46, 5) {
        "Ctrl+Shift+F 已用于简繁切换，原值未更改。".into()
    } else if value.modifiers == crate::settings::SHORTCUT_CTRL {
        "单独的 Ctrl 组合留给当前应用，原值未更改。".into()
    } else {
        "组合不支持或已由系统保留，原值未更改。".into()
    }
}

fn capture_shortcut(hwnd: HWND, state: &RefCell<SettingsUiState>, message: &MSG) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState};
    use windows::Win32::UI::WindowsAndMessaging::{WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP};
    let c = state.borrow().controls;
    let Some(index) = c.recording else {
        return false;
    };
    if !window_is_owned(hwnd, state) {
        return false;
    }
    let restore = || {
        state.borrow_mut().controls.recording = None;
        if let Ok(values) = read_shortcuts(c) {
            select_shortcuts(c, values);
        }
        if let Ok(symbol) = read_symbol_shortcut(c) {
            select_symbol_shortcut(c, symbol);
        }
    };
    if unsafe { GetFocus() } != c.shortcuts[index] {
        restore();
        return false;
    }
    if !matches!(
        message.message,
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
    ) {
        return false;
    }
    if message.hwnd != c.shortcuts[index] {
        return false;
    }
    let key = message.wParam.0 as u16;
    let down = matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if key == 0x09 || key == 0x1b || key == 0x0d {
        restore();
        return key != 0x09;
    }
    if down && message.lParam.0 & (1 << 30) != 0 {
        return true;
    }
    let mods = [(0x11, 1), (0x12, 2), (0x10, 4), (0x5b, 8), (0x5c, 8)]
        .into_iter()
        .fold(0, |mask, (vk, bit)| {
            mask | if unsafe { GetKeyState(vk) } < 0 {
                bit
            } else {
                0
            }
        });
    let modifier = matches!(key, 0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5);
    if modifier && down {
        state.borrow_mut().controls.pending_modifiers |= mods;
        return true;
    }
    // Only a bare key clears an optional chord. Modified keys still go
    // through the normal collision and reserved-key checks below.
    if matches!(index, 2 | 3) && down && mods == 0 && matches!(key, 0x08 | 0x2e) {
        restore();
        show_shortcut_control(c.shortcuts[index], None);
        return true;
    }
    let value = if modifier && !down && mods == 0 && c.pending_modifiers != 0 {
        Some(WritingShortcut::new(0, c.pending_modifiers))
    } else if !modifier && down {
        Some(WritingShortcut::new(key, mods))
    } else {
        None
    };
    if let Some(value) = value {
        let Ok(mut values) = read_shortcuts(c) else {
            restore();
            return true;
        };
        let Ok(mut symbol) = read_symbol_shortcut(c) else {
            restore();
            return true;
        };
        restore();
        match index {
            0 => values.draft = value,
            1 => values.polish = value,
            2 => values.expand = Some(value),
            3 => symbol = Some(value),
            _ => return true,
        }
        if values.is_valid()
            && values.allows_symbol(symbol)
            && value.modifiers != crate::settings::SHORTCUT_CTRL
        {
            select_shortcuts(c, values);
            select_symbol_shortcut(c, symbol);
        } else {
            let text = wide_null(&shortcut_error(index, value, values, symbol));
            let hint = if index == 3 {
                c.symbol_hint
            } else {
                c.shortcut_hint
            };
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                    hint,
                    PCWSTR(text.as_ptr()),
                );
            }
        }
    }
    true
}

fn preprocess_settings_key(hwnd: HWND, state: &RefCell<SettingsUiState>, message: &MSG) -> bool {
    if capture_shortcut(hwnd, state, message) {
        return true;
    }
    match settings_key_route(hwnd, state, message) {
        SettingsKeyRoute::Dialog => false,
        SettingsKeyRoute::NativeDropdown => {
            unsafe {
                let _ = TranslateMessage(message);
                DispatchMessageW(message);
            }
            true
        }
        SettingsKeyRoute::Command(LEARNING_ID | PAUSE_HISTORY_ID | DOMAIN_ENABLED_ID) => {
            // An auto-checkbox toggles itself before it notifies the parent.
            // Sending only WM_COMMAND would save the original check state.
            unsafe {
                if windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(message.hwnd)
                    .as_bool()
                {
                    SendMessageW(
                        message.hwnd,
                        windows::Win32::UI::WindowsAndMessaging::BM_CLICK,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            true
        }
        SettingsKeyRoute::Command(command) => {
            let _ = unsafe {
                PostMessageW(
                    hwnd,
                    WM_COMMAND,
                    WPARAM(command as usize | ((BN_CLICKED as usize) << 16)),
                    LPARAM(0),
                )
            };
            true
        }
    }
}

struct SettingsUiState {
    store: SettingsStore,
    dictionary_store: DictionaryStore,
    settings: Settings,
    controls: SettingsControls,
    fonts: Vec<HFONT>,
    saving: bool,
    creation_error: Option<String>,
    domain_names: Vec<String>,
    dictionary_ready: bool,
    initial_dictionary: Option<InitialDictionaryLoad>,
    initial_started: bool,
    foreground_hook: Option<HWINEVENTHOOK>,
    #[cfg(test)]
    initial_loader: Option<Box<dyn FnOnce() -> DictionaryResult + Send>>,
}

#[derive(Clone, Copy)]
struct SettingsControls {
    recording: Option<usize>,
    pending_modifiers: u8,
    category: usize,
    scroll_x: i32,
    scroll_y: i32,
    categories: [HWND; 5],
    maintenance: [HWND; 2],
    shortcut_title: HWND,
    shortcuts: [HWND; 4],
    shortcut_labels: [HWND; 4],
    reset_shortcuts: HWND,
    shortcut_hint: HWND,
    symbol_hint: HWND,
    symbol_category_label: HWND,
    symbol_category: HWND,
    symbol_prev: HWND,
    symbol_next: HWND,
    symbol_page_label: HWND,
    symbol_cells: [HWND; SYMBOL_CELLS],
    symbols: SymbolGrid,
    online_settings: HWND,
    online_ai: HWND,
    online_ai_hint: HWND,
    model_api_settings: HWND,
    restore_send_confirmation: HWND,
    script_combo: HWND,
    page_edit: HWND,
    skin_label: HWND,
    skin_combo: HWND,
    skin_preview: HWND,
    enter_literal: HWND,
    arrows_edit: HWND,
    script_shortcut: HWND,
    theme_combo: HWND,
    save_button: HWND,
    cancel_button: HWND,
    notice: HWND,
    labels: [HWND; 4],
    learning: HWND,
    pause_history: HWND,
    clear_learning: HWND,
    backup: HWND,
    restore: HWND,
    emoji_candidates: HWND,
    update_lexicon: HWND,
    domain_combo: HWND,
    domain_enabled: HWND,
    import_domain: HWND,
    export_domain: HWND,
    dictionary_status: HWND,
    word_label: HWND,
    word_edit: HWND,
    word_action: HWND,
    word_apply: HWND,
    ai_correction: HWND,
    ai_scope_compatibility: HWND,
    ai_correction_hint: HWND,
    learning_hint: HWND,
    headings: [HWND; 7],
}

impl Default for SettingsControls {
    fn default() -> Self {
        // An array of forty handles has no derived `Default`.
        Self {
            recording: None,
            pending_modifiers: 0,
            category: 0,
            scroll_x: 0,
            scroll_y: 0,
            categories: [HWND::default(); 5],
            maintenance: [HWND::default(); 2],
            shortcut_title: HWND::default(),
            shortcuts: [HWND::default(); 4],
            shortcut_labels: [HWND::default(); 4],
            reset_shortcuts: HWND::default(),
            shortcut_hint: HWND::default(),
            symbol_hint: HWND::default(),
            symbol_category_label: HWND::default(),
            symbol_category: HWND::default(),
            symbol_prev: HWND::default(),
            symbol_next: HWND::default(),
            symbol_page_label: HWND::default(),
            symbol_cells: [HWND::default(); SYMBOL_CELLS],
            symbols: SymbolGrid::default(),
            online_settings: HWND::default(),
            online_ai: HWND::default(),
            online_ai_hint: HWND::default(),
            model_api_settings: HWND::default(),
            restore_send_confirmation: HWND::default(),
            script_combo: HWND::default(),
            page_edit: HWND::default(),
            skin_label: HWND::default(),
            skin_combo: HWND::default(),
            skin_preview: HWND::default(),
            enter_literal: HWND::default(),
            arrows_edit: HWND::default(),
            script_shortcut: HWND::default(),
            theme_combo: HWND::default(),
            save_button: HWND::default(),
            cancel_button: HWND::default(),
            notice: HWND::default(),
            labels: [HWND::default(); 4],
            learning: HWND::default(),
            pause_history: HWND::default(),
            clear_learning: HWND::default(),
            backup: HWND::default(),
            restore: HWND::default(),
            emoji_candidates: HWND::default(),
            update_lexicon: HWND::default(),
            domain_combo: HWND::default(),
            domain_enabled: HWND::default(),
            import_domain: HWND::default(),
            export_domain: HWND::default(),
            dictionary_status: HWND::default(),
            word_label: HWND::default(),
            word_edit: HWND::default(),
            word_action: HWND::default(),
            word_apply: HWND::default(),
            ai_correction: HWND::default(),
            ai_scope_compatibility: HWND::default(),
            ai_correction_hint: HWND::default(),
            learning_hint: HWND::default(),
            headings: [HWND::default(); 7],
        }
    }
}

unsafe extern "system" fn settings_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Windows invokes this procedure only for a live settings
        // window whose user-data slot refers to the owner's Box.
        unsafe { handle_settings_message(hwnd, message, wparam, lparam) }
    })) {
        Ok(result) => result,
        Err(_) => {
            if message == WM_DESTROY {
                unsafe { PostQuitMessage(0) };
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
    }
}

unsafe fn handle_settings_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        windows::Win32::UI::WindowsAndMessaging::WM_SIZE
        | windows::Win32::UI::WindowsAndMessaging::WM_HSCROLL
        | windows::Win32::UI::WindowsAndMessaging::WM_VSCROLL => {
            if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                scroll_settings(hwnd, state, message, wparam);
            }
            LRESULT(0)
        }
        WM_NCCREATE => {
            if lparam.0 != 0 {
                let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
                unsafe {
                    SetWindowLongPtrW(
                        hwnd,
                        GWLP_USERDATA,
                        create.lpCreateParams as crate::platform::WindowLong,
                    );
                }
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_CREATE => {
            let Some(state) = (unsafe { settings_state_pointer(hwnd).as_ref() }) else {
                return LRESULT(-1);
            };
            match initialize_controls(hwnd, state) {
                Ok(()) => LRESULT(0),
                Err(error) => {
                    if let Ok(mut state) = state.try_borrow_mut() {
                        state.creation_error = Some(error);
                    }
                    LRESULT(-1)
                }
            }
        }
        WM_COMMAND => {
            let control_id = (wparam.0 & 0xffff) as i32;
            let notification = ((wparam.0 >> 16) & 0xffff) as u32;
            if matches!(control_id, SET_DEFAULT_ID | UPDATE_ID) && notification == BN_CLICKED {
                let arg = if control_id == SET_DEFAULT_ID {
                    if message_box(hwnd,"为当前用户启用 Flower，并设为默认输入法？\n\nWindows 将在各应用间共用输入法，不再按窗口分别记忆。", "设为默认输入法",MB_YESNO)!=IDYES {return LRESULT(0);}
                    "--set-default"
                } else {
                    "--check-update"
                };
                let launch = std::env::current_exe()
                    .and_then(|exe| std::process::Command::new(exe).arg(arg).spawn());
                if launch.is_err() {
                    message_box(
                        hwnd,
                        "操作无法启动，请重新打开设置。",
                        "Flower",
                        MB_OK | MB_ICONERROR,
                    );
                }
            } else if control_id == UPDATE_LEXICON_ID && notification == BN_CLICKED {
                // 词库包只写入当前用户数据目录，不需要管理员，也不重新安装程序。
                let launch = std::env::current_exe().and_then(|exe| {
                    std::process::Command::new(exe)
                        .arg("--update-lexicon")
                        .spawn()
                });
                if launch.is_err() {
                    message_box(
                        hwnd,
                        "词库更新无法启动，请重新打开设置。",
                        "Flower",
                        MB_OK | MB_ICONERROR,
                    );
                }
            } else if (CATEGORY_ID..CATEGORY_ID + 5).contains(&control_id)
                && notification == BN_CLICKED
            {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    show_category(state, (control_id - CATEGORY_ID) as usize);
                }
            } else if SHORTCUT_IDS.contains(&control_id) && notification == BN_CLICKED {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    let index = SHORTCUT_IDS
                        .iter()
                        .position(|id| *id == control_id)
                        .unwrap();
                    let c = state.borrow().controls;
                    restore_shortcut_hints(c);
                    if let Ok(values) = read_shortcuts(c) {
                        select_shortcuts(c, values);
                    }
                    if let Ok(symbol) = read_symbol_shortcut(c) {
                        select_symbol_shortcut(c, symbol);
                    }
                    state.borrow_mut().controls.recording = Some(index);
                    state.borrow_mut().controls.pending_modifiers = 0;
                    let text = wide_null("正在录制… Esc取消 / Tab离开");
                    unsafe {
                        let _ = SetFocus(c.shortcuts[index]);
                        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                            c.shortcuts[index],
                            PCWSTR(text.as_ptr()),
                        );
                    }
                }
            } else if control_id == RESET_SHORTCUTS_ID && notification == BN_CLICKED {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    state.borrow_mut().controls.recording = None;
                    let c = state.borrow().controls;
                    select_shortcuts(c, WritingShortcuts::default());
                    select_symbol_shortcut(c, Some(crate::settings::DEFAULT_SYMBOL_SHORTCUT));
                    restore_shortcut_hints(c);
                }
            } else if control_id == 392 && notification == BN_CLICKED {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    let store = state.borrow().store.clone();
                    if let Err(error) = super::model_api_ui::show_model_api_settings(hwnd, store) {
                        message_box(hwnd, &error, "模型 API 设置", MB_OK | MB_ICONERROR);
                    }
                }
            } else if control_id == 390 && notification == BN_CLICKED {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    let store = state.borrow().store.clone();
                    match super::online_settings_ui::show_online_settings(hwnd, store) {
                        Ok(Some(saved)) => state.borrow_mut().settings.online_polish = saved,
                        Ok(None) => {}
                        Err(error) => {
                            message_box(hwnd, &error, "写作偏好", MB_OK | MB_ICONERROR);
                        }
                    }
                }
            } else if control_id == SAVE_BUTTON_ID && notification == BN_CLICKED {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    save_settings(hwnd, state);
                }
            } else if control_id == 391 && notification == BN_CLICKED {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    let store = state.borrow().store.clone();
                    match crate::writing::consent::remember(&store, false) {
                        Ok(()) => {
                            state.borrow_mut().settings.writing_send_consent = None;
                            message_box(hwnd, "已恢复帮写发送确认。", "Flower 设置", MB_OK);
                        }
                        Err(error) => {
                            message_box(hwnd, &error, "Flower 设置", MB_OK | MB_ICONERROR);
                        }
                    }
                }
            } else if control_id == CANCEL_BUTTON_ID {
                let _ = unsafe { DestroyWindow(hwnd) };
            } else if matches!(
                control_id,
                LEARNING_ID
                    | PAUSE_HISTORY_ID
                    | BACKUP_ID
                    | RESTORE_ID
                    | IMPORT_DOMAIN_ID
                    | EXPORT_DOMAIN_ID
                    | CLEAR_LEARNING_ID
                    | DOMAIN_ENABLED_ID
                    | WORD_APPLY_ID
            ) && notification == BN_CLICKED
            {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    dictionary_action(hwnd, state, control_id);
                }
            } else if matches!(control_id, SKIN_COMBO_ID | THEME_COMBO_ID)
                && notification == windows::Win32::UI::WindowsAndMessaging::CBN_SELCHANGE
            {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    let preview = state.borrow().controls.skin_preview;
                    unsafe {
                        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(preview, None, FALSE);
                    }
                }
            } else if control_id == DOMAIN_COMBO_ID
                && notification == windows::Win32::UI::WindowsAndMessaging::CBN_SELCHANGE
            {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    if state.borrow().dictionary_ready {
                        refresh_dictionary(hwnd, state);
                    }
                }
            } else if control_id == SYMBOL_CATEGORY_ID
                && notification == windows::Win32::UI::WindowsAndMessaging::CBN_SELCHANGE
            {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    refresh_symbol_grid(state);
                }
            } else if matches!(control_id, SYMBOL_PREV_ID | SYMBOL_NEXT_ID)
                && notification == BN_CLICKED
            {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    turn_symbol_page(state, control_id == SYMBOL_NEXT_ID);
                }
            } else if (SYMBOL_CELL_ID_BASE..=SYMBOL_CELL_ID_LAST).contains(&control_id)
                && notification == BN_CLICKED
            {
                if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                    click_symbol_cell(hwnd, state, (control_id - SYMBOL_CELL_ID_BASE) as usize);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_PAINT => {
            paint_settings(hwnd);
            if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                start_initial_dictionary(hwnd, state);
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == DICTIONARY_TIMER => {
            if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                poll_initial_dictionary(hwnd, state);
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_PRINTCLIENT => {
            let mut rect = RECT::default();
            let _ =
                unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect) };
            paint_canvas(hwnd, HDC(wparam.0 as *mut c_void), &rect);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DRAWITEM => {
            if lparam.0 != 0 {
                let item =
                    unsafe { &*(lparam.0 as *const windows::Win32::UI::Controls::DRAWITEMSTRUCT) };
                if item.CtlID == SKIN_PREVIEW_ID as u32 {
                    if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                        let controls = state.try_borrow().ok().map(|s| s.controls);
                        if let Some((theme, skin)) =
                            controls.and_then(|c| selected_appearance(c).ok())
                        {
                            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(BASE_DPI);
                            super::popup::paint_skin_preview(
                                item.hDC,
                                item.rcItem,
                                dpi,
                                theme,
                                skin,
                            );
                        }
                    }
                } else if (SYMBOL_CELL_ID_BASE as u32..=SYMBOL_CELL_ID_LAST as u32)
                    .contains(&item.CtlID)
                {
                    let cell = (item.CtlID as i32 - SYMBOL_CELL_ID_BASE) as usize;
                    let selected = settings_state_pointer(hwnd)
                        .as_ref()
                        .and_then(|state| {
                            state
                                .try_borrow()
                                .ok()
                                .map(|state| state.controls.symbols.selected == Some(cell))
                        })
                        .unwrap_or(false);
                    paint_symbol_cell(item, selected);
                } else {
                    paint_button(item);
                }
                return LRESULT(1);
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | windows::Win32::UI::WindowsAndMessaging::WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let id = unsafe { GetDlgCtrlID(HWND(lparam.0 as *mut c_void)) };
            let background =
                if matches!(id, 200 | 201) || (CATEGORY_ID..=CATEGORY_ID + 4).contains(&id) {
                    BACKGROUND
                } else {
                    WHITE
                };
            unsafe {
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(
                    hdc,
                    if matches!(
                        id,
                        PAGE_HINT_ID
                            | NOTICE_ID
                            | AI_CORRECTION_HINT_ID
                            | DICTIONARY_STATUS_ID
                            | LEARNING_HINT_ID
                            | 201
                    ) {
                        MUTED
                    } else {
                        TEXT
                    },
                );
                windows::Win32::Graphics::Gdi::SetDCBrushColor(hdc, background);
            }
            LRESULT(
                unsafe {
                    windows::Win32::Graphics::Gdi::GetStockObject(
                        windows::Win32::Graphics::Gdi::DC_BRUSH,
                    )
                }
                .0 as isize,
            )
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xffff) as u32;
            if lparam.0 != 0 {
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                let _ = unsafe {
                    MoveWindow(
                        hwnd,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        TRUE,
                    )
                };
            }
            if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                apply_layout(state, new_dpi.max(BASE_DPI));
            }
            LRESULT(0)
        }
        WM_SYSCOLORCHANGE => {
            // SAFETY: The live top-level window can repaint its system-colored
            // background after the user changes system colors.
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, TRUE);
                if let Some(state) = settings_state_pointer(hwnd).as_ref() {
                    let preview = state.borrow().controls.skin_preview;
                    if !preview.is_invalid() {
                        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(preview, None, FALSE);
                    }
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(state) = unsafe { settings_state_pointer(hwnd).as_ref() } {
                unsafe {
                    let _ =
                        windows::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, DICTIONARY_TIMER);
                }
                stop_foreground_tracker(state);
                state.borrow_mut().dictionary_ready = false;
                state.borrow_mut().initial_dictionary.take();
            }
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn initialize_controls(hwnd: HWND, state: &RefCell<SettingsUiState>) -> Result<(), String> {
    let instance = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map(HINSTANCE::from)
        .map_err(|error| format!("无法获取设置程序模块：{error}"))?;
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(BASE_DPI);
    let online = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("写作偏好"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        390,
    )?;
    update_controls(state, |controls| controls.online_settings = online)?;
    let model_api = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("模型与连接"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        392,
    )?;
    update_controls(state, |controls| controls.model_api_settings = model_api)?;
    let restore = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("恢复帮写发送确认"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        391,
    )?;
    update_controls(state, |controls| {
        controls.restore_send_confirmation = restore
    })?;
    let settings = state
        .try_borrow()
        .map(|state| state.settings.clone())
        .map_err(|_| "设置窗口状态正忙，无法初始化".to_owned())?;

    for (index, caption) in [
        "Flower".to_owned(),
        format!("版本  {}", env!("CARGO_PKG_VERSION")),
        "输入与外观".to_owned(),
        "AI 功能".to_owned(),
        "词库与学习".to_owned(),
        "专业词库".to_owned(),
        "特殊符号".to_owned(),
    ]
    .iter()
    .enumerate()
    {
        let text = wide_null(caption);
        let control = create_control(
            hwnd,
            instance,
            windows::core::w!("STATIC"),
            PCWSTR(text.as_ptr()),
            WS_CHILD.0 | WS_VISIBLE.0,
            200 + index as i32,
        )?;
        update_controls(state, |controls| controls.headings[index] = control)?;
    }
    let label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("每页候选数"),
        WS_CHILD.0 | WS_VISIBLE.0,
        PAGE_LABEL_ID,
    )?;
    update_controls(state, |controls| controls.labels[0] = label)?;

    let page_edit = create_control(
        hwnd,
        instance,
        windows::core::w!("EDIT"),
        PCWSTR::null(),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::WS_BORDER.0
            | ES_NUMBER as u32
            | ES_AUTOHSCROLL as u32,
        PAGE_EDIT_ID,
    )?;
    update_controls(state, |controls| controls.page_edit = page_edit)?;

    let label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("1–99 项，前 9 项可按数字，其余用上下键或点击。"),
        WS_CHILD.0 | WS_VISIBLE.0,
        PAGE_HINT_ID,
    )?;
    update_controls(state, |controls| controls.labels[1] = label)?;

    let skin_label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("皮肤"),
        WS_CHILD.0 | WS_VISIBLE.0,
        SKIN_LABEL_ID,
    )?;
    let skin_combo = create_control(
        hwnd,
        instance,
        windows::core::w!("COMBOBOX"),
        PCWSTR::null(),
        WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
        SKIN_COMBO_ID,
    )?;
    for (index, (skin, label)) in Skin::CHOICES.into_iter().enumerate() {
        let text = wide_null(label);
        unsafe {
            if SendMessageW(
                skin_combo,
                CB_ADDSTRING,
                WPARAM::default(),
                LPARAM(text.as_ptr() as isize),
            )
            .0 != index as isize
            {
                return Err("无法初始化皮肤列表".into());
            }
            if skin == settings.skin {
                SendMessageW(skin_combo, CB_SETCURSEL, WPARAM(index), LPARAM::default());
            }
        }
    }
    const SS_OWNERDRAW: u32 = 0x000d;
    let skin_preview = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("候选窗预览"),
        WS_CHILD.0 | WS_VISIBLE.0 | SS_OWNERDRAW,
        SKIN_PREVIEW_ID,
    )?;
    update_controls(state, |controls| {
        controls.skin_label = skin_label;
        controls.skin_combo = skin_combo;
        controls.skin_preview = skin_preview;
    })?;

    let label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("明暗模式"),
        WS_CHILD.0 | WS_VISIBLE.0,
        THEME_LABEL_ID,
    )?;
    update_controls(state, |controls| controls.labels[2] = label)?;

    let theme_combo = create_control(
        hwnd,
        instance,
        windows::core::w!("COMBOBOX"),
        PCWSTR::null(),
        WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
        THEME_COMBO_ID,
    )?;
    update_controls(state, |controls| controls.theme_combo = theme_combo)?;

    let label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("输出字形"),
        WS_CHILD.0 | WS_VISIBLE.0,
        SCRIPT_LABEL_ID,
    )?;
    update_controls(state, |controls| controls.labels[3] = label)?;

    let script_combo = create_control(
        hwnd,
        instance,
        windows::core::w!("COMBOBOX"),
        PCWSTR::null(),
        WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
        SCRIPT_COMBO_ID,
    )?;
    update_controls(state, |controls| controls.script_combo = script_combo)?;
    for (id, caption, checked) in [
        (124, "回车提交原文，保持中文模式", settings.enter_literal),
        (125, "左右键只移动拼音光标", settings.arrows_edit),
        (126, "Ctrl+Shift+F 简繁切换", settings.script_shortcut),
    ] {
        let text = wide_null(caption);
        let control = create_control(
            hwnd,
            instance,
            windows::core::w!("BUTTON"),
            PCWSTR(text.as_ptr()),
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_TABSTOP.0
                | windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
            id,
        )?;
        set_checked(control, checked);
        update_controls(state, |controls| {
            if id == 124 {
                controls.enter_literal = control;
            } else if id == 125 {
                controls.arrows_edit = control;
            } else {
                controls.script_shortcut = control;
            }
        })?;
    }
    for text in ["简体", "通用繁体"] {
        let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        unsafe {
            SendMessageW(
                script_combo,
                CB_ADDSTRING,
                WPARAM::default(),
                LPARAM(text.as_ptr() as isize),
            );
        }
    }
    unsafe {
        SendMessageW(
            script_combo,
            CB_SETCURSEL,
            WPARAM(usize::from(
                settings.chinese_script == crate::ChineseScript::Traditional,
            )),
            LPARAM::default(),
        );
    }
    let online_ai = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("在线写作"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
        423,
    )?;
    update_controls(state, |controls| controls.online_ai = online_ai)?;
    set_checked(online_ai, settings.online_ai_enabled);
    let online_ai_hint = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("帮写、润色与扩写将发送内容至所选模型服务，可能产生费用。"),
        WS_CHILD.0 | WS_VISIBLE.0,
        424,
    )?;
    update_controls(state, |controls| controls.online_ai_hint = online_ai_hint)?;
    let ai_correction = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("启用离线 AI 纠错"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
        AI_CORRECTION_ID,
    )?;
    update_controls(state, |controls| controls.ai_correction = ai_correction)?;
    set_checked(ai_correction, settings.ai_correction_enabled);
    let ai_scope_compatibility = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("兼容未声明范围的应用"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
        AI_SCOPE_COMPATIBILITY_ID,
    )?;
    update_controls(state, |controls| {
        controls.ai_scope_compatibility = ai_scope_compatibility
    })?;
    set_checked(
        ai_scope_compatibility,
        settings.ai_undeclared_scope_compatibility,
    );
    let ai_correction_hint = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!(
            "纠错在本机完成，建议需手动选择。首次加载最多 5 秒。\n兼容模式也用于排序学习和文档写作。应用未标明的私密框可能无法识别。"
        ),
        WS_CHILD.0 | WS_VISIBLE.0,
        AI_CORRECTION_HINT_ID,
    )?;
    update_controls(state, |controls| {
        controls.ai_correction_hint = ai_correction_hint
    })?;
    let learning_hint = create_control(
        hwnd, instance, windows::core::w!("STATIC"),
        windows::core::w!("关闭记忆后仍可用已有自动词。\n暂停时隐藏自动词，保留手工词。\n切换输入法后生效，可随时恢复。"),
        WS_CHILD.0 | WS_VISIBLE.0, LEARNING_HINT_ID,
    )?;
    update_controls(state, |controls| controls.learning_hint = learning_hint)?;

    let emoji_candidates = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("显示表情符号候选"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
        435,
    )?;
    set_checked(emoji_candidates, settings.emoji_candidates);
    update_controls(state, |controls| {
        controls.emoji_candidates = emoji_candidates
    })?;
    // 独立词库包写入当前用户数据目录，不需要管理员，也不重新安装程序。
    let update_lexicon = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("更新词库"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        UPDATE_LEXICON_ID,
    )?;
    update_controls(state, |controls| controls.update_lexicon = update_lexicon)?;

    let notice = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("保存后重新切换 Flower 生效。在线开关即时生效。"),
        WS_CHILD.0 | WS_VISIBLE.0,
        NOTICE_ID,
    )?;
    update_controls(state, |controls| controls.notice = notice)?;

    let save_button = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("保存"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        SAVE_BUTTON_ID,
    )?;
    update_controls(state, |controls| controls.save_button = save_button)?;

    let cancel_button = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("关闭"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        CANCEL_BUTTON_ID,
    )?;
    update_controls(state, |controls| controls.cancel_button = cancel_button)?;

    let label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("个人词条   例如   xiao yu 小宇"),
        WS_CHILD.0 | WS_VISIBLE.0,
        WORD_LABEL_ID,
    )?;
    let edit = create_control(
        hwnd,
        instance,
        windows::core::w!("EDIT"),
        PCWSTR::null(),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::WS_BORDER.0
            | ES_AUTOHSCROLL as u32,
        WORD_EDIT_ID,
    )?;
    let action = create_control(
        hwnd,
        instance,
        windows::core::w!("COMBOBOX"),
        PCWSTR::null(),
        WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0,
        WORD_ACTION_ID,
    )?;
    let apply = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("应用"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        WORD_APPLY_ID,
    )?;
    update_controls(state, |c| {
        c.word_label = label;
        c.word_edit = edit;
        c.word_action = action;
        c.word_apply = apply;
    })?;
    for (index, (name, _)) in WORD_ACTIONS.iter().enumerate() {
        let wide = wide_null(name);
        if unsafe {
            SendMessageW(
                action,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide.as_ptr() as isize),
            )
        }
        .0 != index as isize
        {
            return Err("无法初始化个人词操作".to_owned());
        }
    }
    unsafe {
        SendMessageW(action, CB_SETCURSEL, WPARAM(0), LPARAM(0));
    }
    for (id, class, caption, extra_style) in [
        (
            LEARNING_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("记住选词顺序 · 仅保存在本机"),
            windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
        ),
        (
            PAUSE_HISTORY_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("暂停学习并隐藏历史"),
            windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
        ),
        (
            BACKUP_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("备份词典…"),
            windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        ),
        (
            RESTORE_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("恢复词典…"),
            windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        ),
        (
            CLEAR_LEARNING_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("清空学习记录…"),
            windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        ),
        (
            DOMAIN_COMBO_ID,
            windows::core::w!("COMBOBOX"),
            PCWSTR::null(),
            CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0,
        ),
        (
            DOMAIN_ENABLED_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("启用选中专业词库（立即保存）"),
            windows::Win32::UI::WindowsAndMessaging::BS_AUTOCHECKBOX as u32,
        ),
        (
            IMPORT_DOMAIN_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("导入 TSV…"),
            windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        ),
        (
            EXPORT_DOMAIN_ID,
            windows::core::w!("BUTTON"),
            windows::core::w!("导出所选…"),
            windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        ),
        (
            DICTIONARY_STATUS_ID,
            windows::core::w!("STATIC"),
            PCWSTR::null(),
            0,
        ),
    ] {
        let control = create_control(
            hwnd,
            instance,
            class,
            caption,
            WS_CHILD.0
                | WS_VISIBLE.0
                | (if id == DICTIONARY_STATUS_ID {
                    0
                } else {
                    WS_TABSTOP.0
                })
                | extra_style,
            id,
        )?;
        update_controls(state, |controls| match id {
            LEARNING_ID => controls.learning = control,
            PAUSE_HISTORY_ID => controls.pause_history = control,
            CLEAR_LEARNING_ID => controls.clear_learning = control,
            BACKUP_ID => controls.backup = control,
            RESTORE_ID => controls.restore = control,
            DOMAIN_COMBO_ID => controls.domain_combo = control,
            DOMAIN_ENABLED_ID => controls.domain_enabled = control,
            IMPORT_DOMAIN_ID => controls.import_domain = control,
            EXPORT_DOMAIN_ID => controls.export_domain = control,
            _ => controls.dictionary_status = control,
        })?;
    }
    for control in {
        let c = state.borrow().controls;
        [
            c.learning,
            c.pause_history,
            c.clear_learning,
            c.backup,
            c.restore,
            c.domain_combo,
            c.domain_enabled,
            c.import_domain,
            c.export_domain,
            c.word_edit,
            c.word_action,
            c.word_apply,
        ]
    } {
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(control, FALSE);
        }
    }
    set_control_text(hwnd, DICTIONARY_STATUS_ID, "正在读取用户词典…")?;

    set_control_text(
        hwnd,
        PAGE_EDIT_ID,
        &settings.candidate_page_size.to_string(),
    )?;
    for (index, label) in ["系统颜色", "浅色", "深色"].iter().enumerate() {
        let text = wide_null(label);
        let result = unsafe {
            SendMessageW(
                theme_combo,
                CB_ADDSTRING,
                WPARAM::default(),
                LPARAM(text.as_ptr() as isize),
            )
        };
        if result.0 == CB_ERR as isize {
            return Err("无法初始化主题选项".to_owned());
        }
        if index == theme_index(settings.theme) {
            unsafe {
                SendMessageW(theme_combo, CB_SETCURSEL, WPARAM(index), LPARAM::default());
            }
        }
    }

    for (index, caption) in CATEGORY_CAPTIONS.into_iter().enumerate() {
        let text = wide_null(caption);
        let control = create_control(
            hwnd,
            instance,
            windows::core::w!("BUTTON"),
            PCWSTR(text.as_ptr()),
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_TABSTOP.0
                | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
            CATEGORY_ID + index as i32,
        )?;
        state.borrow_mut().controls.categories[index] = control;
    }
    for (index, (label, id)) in MAINTENANCE.into_iter().enumerate() {
        let text = wide_null(label);
        let control = create_control(
            hwnd,
            instance,
            windows::core::w!("BUTTON"),
            PCWSTR(text.as_ptr()),
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_TABSTOP.0
                | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
            id,
        )?;
        state.borrow_mut().controls.maintenance[index] = control;
    }
    let title = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("写作快捷键"),
        WS_CHILD.0 | WS_VISIBLE.0,
        433,
    )?;
    state.borrow_mut().controls.shortcut_title = title;
    for (index, caption) in SHORTCUT_LABELS.into_iter().enumerate() {
        let text = wide_null(caption);
        let label = create_control(
            hwnd,
            instance,
            windows::core::w!("STATIC"),
            PCWSTR(text.as_ptr()),
            WS_CHILD.0 | WS_VISIBLE.0,
            [420, 421, 423, SYMBOL_SHORTCUT_LABEL_ID][index],
        )?;
        let combo = create_control(
            hwnd,
            instance,
            windows::core::w!("BUTTON"),
            PCWSTR::null(),
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_TABSTOP.0
                | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
            SHORTCUT_IDS[index],
        )?;
        state.borrow_mut().controls.shortcuts[index] = combo;
        state.borrow_mut().controls.shortcut_labels[index] = label;
    }
    let reset = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("恢复默认快捷键"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        RESET_SHORTCUTS_ID,
    )?;
    state.borrow_mut().controls.reset_shortcuts = reset;
    let hint = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        WRITING_SHORTCUT_HINT,
        WS_CHILD.0 | WS_VISIBLE.0,
        422,
    )?;
    state.borrow_mut().controls.shortcut_hint = hint;
    select_shortcuts(state.borrow().controls, settings.writing_shortcuts);
    // 「特殊符号」页：快捷键录制 + 分类下拉 + 可直接点击的 8 x 5 符号网格。
    let symbol_hint = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        SYMBOL_SHORTCUT_HINT,
        WS_CHILD.0 | WS_VISIBLE.0,
        SYMBOL_HINT_ID,
    )?;
    update_controls(state, |controls| controls.symbol_hint = symbol_hint)?;
    let symbol_category_label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("符号分类"),
        WS_CHILD.0 | WS_VISIBLE.0,
        SYMBOL_CATEGORY_LABEL_ID,
    )?;
    update_controls(state, |controls| {
        controls.symbol_category_label = symbol_category_label
    })?;
    let symbol_category = create_control(
        hwnd,
        instance,
        windows::core::w!("COMBOBOX"),
        PCWSTR::null(),
        WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
        SYMBOL_CATEGORY_ID,
    )?;
    update_controls(state, |controls| controls.symbol_category = symbol_category)?;
    let symbol_prev = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("上一页"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        SYMBOL_PREV_ID,
    )?;
    update_controls(state, |controls| controls.symbol_prev = symbol_prev)?;
    let symbol_next = create_control(
        hwnd,
        instance,
        windows::core::w!("BUTTON"),
        windows::core::w!("下一页"),
        WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
        SYMBOL_NEXT_ID,
    )?;
    update_controls(state, |controls| controls.symbol_next = symbol_next)?;
    let symbol_page_label = create_control(
        hwnd,
        instance,
        windows::core::w!("STATIC"),
        windows::core::w!("1/1"),
        WS_CHILD.0 | WS_VISIBLE.0,
        SYMBOL_PAGE_LABEL_ID,
    )?;
    update_controls(state, |controls| {
        controls.symbol_page_label = symbol_page_label
    })?;
    for cell in 0..SYMBOL_CELLS {
        let button = create_control(
            hwnd,
            instance,
            windows::core::w!("BUTTON"),
            PCWSTR::null(),
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_TABSTOP.0
                | windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32,
            SYMBOL_CELL_ID_BASE + cell as i32,
        )?;
        update_controls(state, |controls| controls.symbol_cells[cell] = button)?;
    }
    select_symbol_shortcut(state.borrow().controls, settings.symbol_shortcut);
    fill_symbol_categories(state)?;
    // Remembers the window the user was last editing so a clicked symbol can
    // be typed into it from this separate settings process.
    state.borrow_mut().foreground_hook = start_foreground_tracker();
    replace_font(state, dpi).map_err(|error| format!("无法创建设置窗口字体：{error}"))?;
    layout_controls(state, dpi);
    show_category(state, 0);
    Ok(())
}

fn update_controls(
    state: &RefCell<SettingsUiState>,
    update: impl FnOnce(&mut SettingsControls),
) -> Result<(), String> {
    let mut state = state
        .try_borrow_mut()
        .map_err(|_| "设置窗口状态正忙，无法保存控件句柄".to_owned())?;
    update(&mut state.controls);
    Ok(())
}

fn create_control(
    parent: HWND,
    instance: HINSTANCE,
    class_name: PCWSTR,
    text: PCWSTR,
    style: u32,
    control_id: i32,
) -> Result<HWND, String> {
    let menu = HMENU(control_id as isize as *mut c_void);
    unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            text,
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(style),
            0,
            0,
            1,
            1,
            parent,
            menu,
            instance,
            None,
        )
    }
    .map_err(|error| format!("无法创建设置控件：{error}"))
}

fn apply_layout(state: &RefCell<SettingsUiState>, dpi: u32) {
    let _ = replace_font(state, dpi);
    layout_controls(state, dpi);
}

fn layout_controls(state: &RefCell<SettingsUiState>, dpi: u32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetParent, GWL_STYLE};
    let Ok(controls) = state.try_borrow().map(|state| state.controls) else {
        return;
    };
    // Keyboard traversal cannot reveal both sides of a control wider than
    // the viewport. Keep noninteractive labels on the scrollable canvas.
    let mut client = RECT::default();
    let available = unsafe { GetParent(controls.save_button) }
        .and_then(|hwnd| unsafe { GetClientRect(hwnd, &mut client) })
        .map(|_| client.right - 2 * scaled(8, dpi))
        .ok()
        .filter(|width| *width > 0)
        .unwrap_or(i32::MAX);
    for (control, rect) in control_layout(controls) {
        if control.is_invalid() {
            continue;
        }
        let mut width = scaled(rect[2], dpi);
        if width > available
            && unsafe { GetWindowLongPtrW(control, GWL_STYLE) } as u32 & WS_TABSTOP.0 != 0
        {
            width = available;
        }
        let _ = unsafe {
            MoveWindow(
                control,
                scaled(rect[0], dpi) - controls.scroll_x,
                scaled(rect[1], dpi) - controls.scroll_y,
                width,
                scaled(rect[3], dpi),
                TRUE,
            )
        };
    }
}

fn ensure_settings_focus_visible(hwnd: HWND, state: &RefCell<SettingsUiState>) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, IsChild, IsWindowVisible, WM_SIZE,
    };
    if !window_is_owned(hwnd, state) {
        return;
    }
    let focused = unsafe { GetFocus() };
    if !unsafe { IsChild(hwnd, focused) }.as_bool()
        || !unsafe { IsWindowVisible(focused) }.as_bool()
    {
        return;
    }
    let mut rect = RECT::default();
    let mut client = RECT::default();
    if unsafe { GetWindowRect(focused, &mut rect) }.is_err()
        || unsafe { GetClientRect(hwnd, &mut client) }.is_err()
    {
        return;
    }
    let mut origin = POINT {
        x: rect.left,
        y: rect.top,
    };
    if !unsafe { ScreenToClient(hwnd, &mut origin) }.as_bool() {
        return;
    }
    let margin = scaled(8, unsafe { GetDpiForWindow(hwnd) }.max(BASE_DPI));
    let delta = |start: i32, length: i32, extent: i32| {
        if start < margin {
            start - margin
        } else if start + length > extent - margin {
            start + length - extent + margin
        } else {
            0
        }
    };
    let dx = delta(origin.x, rect.right - rect.left, client.right);
    let dy = delta(origin.y, rect.bottom - rect.top, client.bottom);
    if dx == 0 && dy == 0 {
        return;
    }
    {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        state.controls.scroll_x = state.controls.scroll_x.saturating_add(dx);
        state.controls.scroll_y = state.controls.scroll_y.saturating_add(dy);
    }
    // Clamp/update both scrollbars and move children only after releasing state.
    scroll_settings(hwnd, state, WM_SIZE, WPARAM(0));
}

fn scroll_settings(hwnd: HWND, state: &RefCell<SettingsUiState>, message: u32, wparam: WPARAM) {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(BASE_DPI);
    for (bar, extent, page, horizontal) in [
        (SB_HORZ, scaled(CLIENT_WIDTH, dpi), client.right, true),
        (SB_VERT, scaled(CLIENT_HEIGHT, dpi), client.bottom, false),
    ] {
        let old = state.borrow().controls;
        let mut position = if horizontal {
            old.scroll_x
        } else {
            old.scroll_y
        };
        let relevant = if horizontal { WM_HSCROLL } else { WM_VSCROLL };
        if message == relevant {
            let mut info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_TRACKPOS,
                ..Default::default()
            };
            unsafe {
                let _ = GetScrollInfo(hwnd, bar, &mut info);
            }
            position = match (wparam.0 & 0xffff) as u32 {
                0 => position - scaled(32, dpi),
                1 => position + scaled(32, dpi),
                2 => position - page,
                3 => position + page,
                4 | 5 => info.nTrackPos,
                6 => 0,
                7 => extent,
                _ => position,
            };
        }
        position = position.clamp(0, (extent - page).max(0));
        {
            let mut s = state.borrow_mut();
            if horizontal {
                s.controls.scroll_x = position;
            } else {
                s.controls.scroll_y = position;
            }
        }
        let info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            nMin: 0,
            nMax: extent - 1,
            nPage: page.max(1) as u32,
            nPos: position,
            ..Default::default()
        };
        unsafe {
            windows::Win32::UI::Controls::SetScrollInfo(hwnd, bar, &info, TRUE);
        }
    }
    layout_controls(state, dpi);
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, TRUE);
    }
}

fn control_layout(c: SettingsControls) -> Vec<(HWND, [i32; 4])> {
    let mut layout = vec![
        (c.headings[0], [36, 28, 136, 36]),
        (c.headings[1], [36, 464, 136, 26]),
        (c.categories[0], [28, 94, 132, 42]),
        (c.categories[1], [28, 146, 132, 42]),
        (c.categories[2], [28, 198, 132, 42]),
        (c.categories[3], [28, 250, 132, 42]),
        (c.categories[4], [28, 302, 132, 42]),
        (c.maintenance[0], [28, 352, 132, 38]),
        (c.maintenance[1], [28, 404, 132, 38]),
        (c.shortcut_title, [216, 30, 440, 34]),
        (c.headings[2], [216, 30, 440, 34]),
        (c.headings[3], [216, 30, 440, 34]),
        (c.headings[4], [216, 30, 440, 34]),
        (c.headings[6], [216, 30, 440, 34]),
        (c.shortcut_labels[0], [218, 110, 150, 30]),
        (c.shortcut_labels[1], [218, 170, 150, 30]),
        (c.shortcut_labels[2], [218, 230, 150, 30]),
        (c.shortcuts[0], [402, 102, 428, 40]),
        (c.shortcuts[1], [402, 162, 428, 40]),
        (c.shortcuts[2], [402, 222, 428, 40]),
        (c.reset_shortcuts, [630, 288, 200, 38]),
        (c.shortcut_hint, [218, 340, 612, 108]),
        (c.online_ai, [216, 98, 220, 28]),
        (c.online_ai_hint, [216, 138, 610, 44]),
        (c.model_api_settings, [216, 190, 164, 38]),
        (c.online_settings, [394, 190, 164, 38]),
        (c.restore_send_confirmation, [580, 190, 248, 38]),
        (c.ai_correction, [216, 270, 250, 30]),
        (c.ai_scope_compatibility, [512, 270, 310, 30]),
        (c.ai_correction_hint, [216, 320, 606, 110]),
        (c.labels[0], [216, 102, 242, 24]),
        (c.page_edit, [216, 134, 70, 32]),
        (c.labels[1], [300, 132, 198, 48]),
        (c.skin_label, [544, 102, 250, 24]),
        (c.skin_combo, [544, 134, 286, 176]),
        (c.labels[2], [216, 190, 270, 24]),
        (c.theme_combo, [216, 222, 282, 130]),
        (c.labels[3], [544, 190, 270, 24]),
        (c.script_combo, [544, 222, 286, 130]),
        (c.enter_literal, [216, 280, 296, 28]),
        (c.arrows_edit, [544, 280, 280, 28]),
        (c.script_shortcut, [216, 322, 400, 28]),
        (c.skin_preview, [216, 356, 614, 88]),
        (c.learning, [216, 98, 294, 30]),
        (c.pause_history, [216, 132, 294, 30]),
        (c.learning_hint, [216, 166, 294, 66]),
        (c.backup, [216, 236, 141, 34]),
        (c.restore, [369, 236, 141, 34]),
        (c.clear_learning, [216, 278, 294, 34]),
        (c.emoji_candidates, [216, 320, 182, 28]),
        (c.update_lexicon, [408, 318, 120, 32]),
        (c.headings[5], [536, 98, 290, 30]),
        (c.domain_combo, [536, 146, 292, 144]),
        (c.domain_enabled, [536, 192, 292, 28]),
        (c.dictionary_status, [536, 222, 292, 54]),
        (c.import_domain, [536, 278, 140, 34]),
        (c.export_domain, [688, 278, 140, 34]),
        (c.word_label, [216, 360, 606, 28]),
        (c.word_edit, [216, 398, 304, 36]),
        (c.word_action, [536, 398, 182, 130]),
        (c.word_apply, [734, 396, 94, 38]),
        (c.shortcut_labels[3], [218, 84, 150, 30]),
        (c.shortcuts[3], [402, 80, 428, 40]),
        (c.symbol_hint, [218, 126, 612, 40]),
        (c.symbol_category_label, [218, 176, 110, 26]),
        (c.symbol_category, [402, 172, 240, 112]),
        (c.symbol_prev, [648, 176, 58, 28]),
        (c.symbol_page_label, [712, 176, 56, 26]),
        (c.symbol_next, [774, 176, 62, 28]),
    ];
    for (cell, control) in c.symbol_cells.iter().enumerate() {
        layout.push((*control, symbol_cell_rect(cell)));
    }
    // The footer stays the last three entries of the layout table.
    layout.extend([
        (c.notice, [216, 478, 378, 50]),
        (c.cancel_button, [612, 474, 100, 38]),
        (c.save_button, [728, 474, 100, 38]),
    ]);
    layout
}

const SYMBOL_GRID_LEFT: i32 = 218;
const SYMBOL_GRID_TOP: i32 = 210;
const SYMBOL_CELL_WIDTH: i32 = 73;
const SYMBOL_CELL_HEIGHT: i32 = 45;
const SYMBOL_CELL_GAP: i32 = 4;

/// Logical rect of one page-local symbol cell at 96 DPI: the same 8 x 5 page
/// the picker panel uses, fitted into the settings content column.
fn symbol_cell_rect(cell: usize) -> [i32; 4] {
    let column = (cell % SYMBOL_COLUMNS) as i32;
    let row = (cell / SYMBOL_COLUMNS) as i32;
    [
        SYMBOL_GRID_LEFT + column * (SYMBOL_CELL_WIDTH + SYMBOL_CELL_GAP),
        SYMBOL_GRID_TOP + row * (SYMBOL_CELL_HEIGHT + SYMBOL_CELL_GAP),
        SYMBOL_CELL_WIDTH,
        SYMBOL_CELL_HEIGHT,
    ]
}

fn replace_font(state: &RefCell<SettingsUiState>, dpi: u32) -> Result<(), WindowsError> {
    let old_count = state
        .try_borrow()
        .map(|state| state.fonts.len())
        .unwrap_or(0);
    let font = create_ui_font(dpi)?;
    let controls = match state.try_borrow_mut() {
        Ok(mut state) => {
            state.fonts.push(font);
            state.controls
        }
        Err(_) => {
            unsafe {
                let _ = DeleteObject(HGDIOBJ::from(font));
            }
            return Err(WindowsError::from_hresult(
                windows::Win32::Foundation::E_UNEXPECTED,
            ));
        }
    };
    for control in [
        controls.maintenance[0],
        controls.maintenance[1],
        controls.categories[0],
        controls.categories[1],
        controls.categories[2],
        controls.categories[3],
        controls.categories[4],
        controls.shortcuts[0],
        controls.shortcuts[1],
        controls.shortcuts[2],
        controls.shortcuts[3],
        controls.shortcut_labels[0],
        controls.shortcut_labels[1],
        controls.shortcut_labels[2],
        controls.shortcut_labels[3],
        controls.reset_shortcuts,
        controls.shortcut_hint,
        controls.symbol_hint,
        controls.symbol_category_label,
        controls.symbol_category,
        controls.symbol_prev,
        controls.symbol_next,
        controls.online_settings,
        controls.online_ai,
        controls.online_ai_hint,
        controls.model_api_settings,
        controls.restore_send_confirmation,
        controls.labels[0],
        controls.page_edit,
        controls.labels[1],
        controls.labels[2],
        controls.labels[3],
        controls.skin_label,
        controls.enter_literal,
        controls.arrows_edit,
        controls.script_shortcut,
        controls.skin_combo,
        controls.theme_combo,
        controls.script_combo,
        controls.notice,
        controls.save_button,
        controls.cancel_button,
        controls.learning,
        controls.pause_history,
        controls.clear_learning,
        controls.backup,
        controls.restore,
        controls.emoji_candidates,
        controls.update_lexicon,
        controls.domain_combo,
        controls.domain_enabled,
        controls.import_domain,
        controls.export_domain,
        controls.dictionary_status,
        controls.word_label,
        controls.word_edit,
        controls.word_action,
        controls.word_apply,
        controls.ai_correction,
        controls.ai_scope_compatibility,
        controls.ai_correction_hint,
        controls.learning_hint,
    ] {
        if !control.is_invalid() {
            unsafe {
                SendMessageW(
                    control,
                    windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                    WPARAM(font.0 as usize),
                    LPARAM(TRUE.0 as isize),
                );
            }
        }
    }
    for (index, control) in controls
        .headings
        .into_iter()
        .chain([controls.shortcut_title])
        .enumerate()
    {
        let heading = create_sized_font(
            dpi,
            if index == 0 {
                24
            } else if index == 1 {
                13
            } else {
                if index == 5 {
                    18
                } else {
                    21
                }
            },
        )?;
        if let Ok(mut current) = state.try_borrow_mut() {
            current.fonts.push(heading);
        } else {
            let _ = unsafe { DeleteObject(HGDIOBJ::from(heading)) };
            continue;
        }
        unsafe {
            SendMessageW(
                control,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                WPARAM(heading.0 as usize),
                LPARAM(1),
            );
        }
    }
    let hint_font = create_sized_font(dpi, 13)?;
    if let Ok(mut current) = state.try_borrow_mut() {
        current.fonts.push(hint_font);
    } else {
        let _ = unsafe { DeleteObject(HGDIOBJ::from(hint_font)) };
        return Ok(());
    }
    for control in [
        controls.labels[1],
        controls.notice,
        controls.ai_correction_hint,
        controls.learning_hint,
        controls.dictionary_status,
        controls.symbol_page_label,
    ] {
        unsafe {
            SendMessageW(
                control,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                WPARAM(hint_font.0 as usize),
                LPARAM(1),
            );
        }
    }
    for control in controls.symbol_cells {
        if control.is_invalid() {
            continue;
        }
        unsafe {
            SendMessageW(
                control,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                WPARAM(hint_font.0 as usize),
                LPARAM(1),
            );
        }
    }
    let retired: Vec<_> = state
        .try_borrow_mut()
        .ok()
        .map(|mut state| state.fonts.drain(..old_count).collect())
        .unwrap_or_default();
    for font in retired {
        let _ = unsafe { DeleteObject(HGDIOBJ::from(font)) };
    }
    Ok(())
}

fn create_ui_font(dpi: u32) -> Result<HFONT, WindowsError> {
    create_sized_font(dpi, 15)
}

fn create_sized_font(dpi: u32, size: i32) -> Result<HFONT, WindowsError> {
    let height = -scaled(size, dpi);
    let font = unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            if size >= 18 { 600 } else { FW_NORMAL.0 as i32 },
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
        Err(WindowsError::from_win32())
    } else {
        Ok(font)
    }
}

fn delete_all_fonts(state: &RefCell<SettingsUiState>) {
    let fonts = state
        .try_borrow_mut()
        .ok()
        .map(|mut state| std::mem::take(&mut state.fonts))
        .unwrap_or_default();
    for font in fonts {
        if font.is_invalid() {
            continue;
        }
        unsafe {
            let _ = DeleteObject(HGDIOBJ::from(font));
        }
    }
}

fn theme_dropdown_open(state: &RefCell<SettingsUiState>) -> bool {
    let Ok(controls) = state.try_borrow().map(|state| state.controls) else {
        return false;
    };
    [
        controls.shortcuts[0],
        controls.shortcuts[1],
        controls.shortcuts[2],
        controls.theme_combo,
        controls.skin_combo,
        controls.domain_combo,
        controls.word_action,
        controls.script_combo,
    ]
    .iter()
    .any(|&combo| {
        !combo.is_invalid()
            && unsafe {
                SendMessageW(
                    combo,
                    CB_GETDROPPEDSTATE,
                    WPARAM::default(),
                    LPARAM::default(),
                )
            }
            .0 != 0
    })
}

fn selected_domain(state: &RefCell<SettingsUiState>, combo: HWND) -> Option<String> {
    let selected = unsafe {
        SendMessageW(
            combo,
            windows::Win32::UI::WindowsAndMessaging::CB_GETCURSEL,
            WPARAM::default(),
            LPARAM::default(),
        )
    }
    .0;
    usize::try_from(selected)
        .ok()
        .and_then(|index| state.try_borrow().ok()?.domain_names.get(index).cloned())
}

fn set_checked(control: HWND, checked: bool) {
    unsafe {
        SendMessageW(
            control,
            windows::Win32::UI::WindowsAndMessaging::BM_SETCHECK,
            WPARAM(usize::from(checked)),
            LPARAM::default(),
        );
    }
}

fn is_checked(control: HWND) -> bool {
    unsafe {
        SendMessageW(
            control,
            windows::Win32::UI::WindowsAndMessaging::BM_GETCHECK,
            WPARAM::default(),
            LPARAM::default(),
        )
    }
    .0 == 1
}

/// Re-read rather than treating a failed load as an empty/default dictionary.
/// No RefCell borrow is held across a Win32 call (which can re-enter WndProc).
fn refresh_dictionary(hwnd: HWND, state: &RefCell<SettingsUiState>) {
    let store = state.borrow().dictionary_store.clone();
    render_dictionary(hwnd, state, store.load().map_err(|error| error.to_string()));
}

fn start_initial_dictionary(hwnd: HWND, state: &RefCell<SettingsUiState>) {
    if state.borrow().initial_started || state.borrow().controls.category != 3 {
        return;
    }
    state.borrow_mut().initial_started = true;
    // Flush child controls too before allowing the worker to start disk I/O.
    for control in {
        let c = state.borrow().controls;
        [
            c.dictionary_status,
            c.learning,
            c.pause_history,
            c.clear_learning,
            c.backup,
            c.restore,
        ]
    } {
        unsafe {
            let _ = UpdateWindow(control);
        }
    }
    let timer = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, DICTIONARY_TIMER, 30, None)
    };
    if timer == 0 {
        render_dictionary(hwnd, state, Err("无法创建词典读取定时器".into()));
        return;
    }
    let store = state.borrow().dictionary_store.clone();
    #[cfg(test)]
    let injected = state.borrow_mut().initial_loader.take();
    let load = move || {
        #[cfg(test)]
        if let Some(load) = injected {
            return load();
        }
        store.load().map_err(|error| error.to_string())
    };
    match InitialDictionaryLoad::start(load) {
        Ok(worker) => state.borrow_mut().initial_dictionary = Some(worker),
        Err(error) => {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, DICTIONARY_TIMER);
            }
            render_dictionary(hwnd, state, Err(error));
        }
    }
}

fn poll_initial_dictionary(hwnd: HWND, state: &RefCell<SettingsUiState>) {
    if !window_is_owned(hwnd, state) {
        return;
    }
    let result = state
        .borrow()
        .initial_dictionary
        .as_ref()
        .map(|load| load.result.try_recv());
    let result = match result {
        Some(Ok(result)) => result,
        Some(Err(mpsc::TryRecvError::Disconnected)) => Err("词典读取线程已停止".into()),
        _ => return,
    };
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, DICTIONARY_TIMER);
    }
    state.borrow_mut().initial_dictionary.take();
    render_dictionary(hwnd, state, result);
}

fn render_dictionary(hwnd: HWND, state: &RefCell<SettingsUiState>, result: DictionaryResult) {
    render_dictionary_selection(hwnd, state, result, None)
}

fn render_dictionary_selection(
    hwnd: HWND,
    state: &RefCell<SettingsUiState>,
    result: DictionaryResult,
    preferred: Option<String>,
) {
    let Ok(controls) = state.try_borrow().map(|state| state.controls) else {
        return;
    };
    let selected = preferred.or_else(|| selected_domain(state, controls.domain_combo));
    state.borrow_mut().dictionary_ready = result.is_ok();
    for control in [
        controls.word_edit,
        controls.word_action,
        controls.word_apply,
        controls.backup,
        controls.restore,
        controls.import_domain,
    ] {
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                control,
                windows::Win32::Foundation::BOOL::from(result.is_ok()),
            );
        }
    }
    match result {
        Ok(data) => {
            let names: Vec<_> = data.domains.iter().map(|item| item.name.clone()).collect();
            let selected_index = selected
                .as_ref()
                .and_then(|name| names.iter().position(|item| item == name))
                .unwrap_or(0);
            if let Ok(mut state) = state.try_borrow_mut() {
                state.domain_names = names;
            }
            unsafe {
                SendMessageW(
                    controls.domain_combo,
                    windows::Win32::UI::WindowsAndMessaging::CB_RESETCONTENT,
                    WPARAM::default(),
                    LPARAM::default(),
                );
            }
            for item in &data.domains {
                let caption = wide_null(&format!("{}（{} 条）", item.name, item.entries.len()));
                unsafe {
                    SendMessageW(
                        controls.domain_combo,
                        CB_ADDSTRING,
                        WPARAM::default(),
                        LPARAM(caption.as_ptr() as isize),
                    );
                }
            }
            if data.domains.is_empty() {
                unsafe {
                    SendMessageW(
                        controls.domain_combo,
                        CB_ADDSTRING,
                        WPARAM(0),
                        LPARAM(windows::core::w!("暂无专业词库").as_ptr() as isize),
                    );
                }
            }
            unsafe {
                SendMessageW(
                    controls.domain_combo,
                    CB_SETCURSEL,
                    WPARAM(selected_index),
                    LPARAM::default(),
                );
            }
            set_checked(controls.learning, data.adaptive_ranking_enabled);
            set_checked(controls.pause_history, data.history_paused);
            set_checked(
                controls.domain_enabled,
                data.domains
                    .get(selected_index)
                    .is_some_and(|item| item.enabled),
            );
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    controls.learning,
                    windows::Win32::Foundation::BOOL::from(!data.history_paused),
                );
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    controls.pause_history,
                    TRUE,
                );
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    controls.clear_learning,
                    TRUE,
                );
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    controls.domain_combo,
                    windows::Win32::Foundation::BOOL::from(!data.domains.is_empty()),
                );
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    controls.domain_enabled,
                    windows::Win32::Foundation::BOOL::from(!data.domains.is_empty()),
                );
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    controls.export_domain,
                    windows::Win32::Foundation::BOOL::from(!data.domains.is_empty()),
                );
            }
            let status = format!(
                "手工 {} · 自动词 {} · 排序 {}\n专业库 {} 个 · 当前{}",
                data.entries.len(),
                data.auto_phrases.len(),
                data.rankings.len(),
                data.domains.len(),
                data.domains
                    .get(selected_index)
                    .map(|item| if item.enabled {
                        "已启用"
                    } else {
                        "已停用"
                    })
                    .unwrap_or("无选择")
            );
            let _ = set_control_text(hwnd, DICTIONARY_STATUS_ID, &status);
        }
        Err(error) => {
            if let Ok(mut current) = state.try_borrow_mut() {
                current.domain_names.clear();
            }
            unsafe {
                SendMessageW(
                    controls.domain_combo,
                    windows::Win32::UI::WindowsAndMessaging::CB_RESETCONTENT,
                    WPARAM(0),
                    LPARAM(0),
                );
                SendMessageW(
                    controls.domain_combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(windows::core::w!("词典读取失败").as_ptr() as isize),
                );
                SendMessageW(controls.domain_combo, CB_SETCURSEL, WPARAM(0), LPARAM(0));
            }
            set_checked(controls.learning, false);
            set_checked(controls.pause_history, false);
            set_checked(controls.domain_enabled, false);
            for control in [
                controls.learning,
                controls.pause_history,
                controls.clear_learning,
                controls.domain_combo,
                controls.domain_enabled,
                controls.export_domain,
            ] {
                let _ = unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(control, FALSE)
                };
            }
            let _ = set_control_text(
                hwnd,
                DICTIONARY_STATUS_ID,
                &format!("用户词典读取失败，文件未改写。\n{error}"),
            );
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DictionaryFile {
    Backup,
    Restore,
    Import,
    Export,
}

// Domain names can also come from the CLI. Never treat a stored name as a
// directory, drive, device name or alternate stream in a native save dialog.
fn export_file_name(name: &str) -> Option<String> {
    let stem = name.split('.').next()?.trim().to_ascii_uppercase();
    if stem.is_empty()
        || matches!(stem.as_str(), "CON" | "PRN" | "NUL" | "AUX")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(*prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
        || name.encode_utf16().count() > 240
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
    {
        return None;
    }
    Some(format!("{name}.tsv"))
}

fn select_dictionary_file(
    hwnd: HWND,
    action: DictionaryFile,
    export_name: Option<&str>,
) -> Result<Option<std::path::PathBuf>, String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::PWSTR;
    use windows::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_DONTADDTORECENT,
        OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_NODEREFERENCELINKS,
        OFN_NOTESTFILECREATE, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut buffer = vec![0u16; 32768];
    let mut flags = OFN_EXPLORER
        | OFN_NOCHANGEDIR
        | OFN_HIDEREADONLY
        | OFN_PATHMUSTEXIST
        | OFN_DONTADDTORECENT
        | OFN_NODEREFERENCELINKS;
    let opening = matches!(action, DictionaryFile::Restore | DictionaryFile::Import);
    let (extension, filter) = match action {
        DictionaryFile::Backup | DictionaryFile::Restore => (
            "flowerbak",
            windows::core::w!("Flower 词典备份 (*.flowerbak)\0*.flowerbak\0"),
        ),
        DictionaryFile::Import | DictionaryFile::Export => {
            ("tsv", windows::core::w!("UTF-8 词条表格 (*.tsv)\0*.tsv\0"))
        }
    };
    let title = match action {
        DictionaryFile::Restore => windows::core::w!("选择要恢复的 Flower 词典备份"),
        DictionaryFile::Backup => {
            windows::core::w!("备份 Flower 词典到新文件（含未加密的学习历史）")
        }
        DictionaryFile::Import => windows::core::w!("导入专业词库（使用文件名作为词库名）"),
        DictionaryFile::Export => windows::core::w!("导出选中的专业词库到新文件"),
    };
    if opening {
        flags |= OFN_FILEMUSTEXIST;
    } else {
        // The store alone creates files, and never replaces an existing one.
        flags |= OFN_NOTESTFILECREATE;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let title = export_name
            .and_then(export_file_name)
            .unwrap_or_else(|| format!("Flower-{stamp}.{extension}"));
        let name = wide_null(&title);
        buffer[..name.len()].copy_from_slice(&name);
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrTitle: title,
        lpstrFilter: filter,
        nFilterIndex: 1,
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        Flags: flags,
        ..Default::default()
    };
    // SAFETY: both dialogs are modal. All strings, the owner and the writable
    // UTF-16 buffer remain live until the native call returns.
    let ok = unsafe {
        if opening {
            GetOpenFileNameW(&mut dialog)
        } else {
            GetSaveFileNameW(&mut dialog)
        }
    }
    .as_bool();
    if !ok {
        return if unsafe { CommDlgExtendedError() }.0 == 0 {
            Ok(None)
        } else {
            Err("无法打开词典文件选择窗口。".into())
        };
    }
    let count = buffer
        .iter()
        .position(|ch| *ch == 0)
        .filter(|n| *n != 0)
        .ok_or("未选择有效文件。")?;
    let mut path = std::path::PathBuf::from(OsString::from_wide(&buffer[..count]));
    if !opening
        && !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
    {
        let mut name = path.into_os_string();
        name.push(".");
        name.push(extension);
        path = name.into();
    }
    Ok(Some(path))
}

fn dictionary_file_error(error: crate::user_dictionary::DictionaryError) -> String {
    use crate::user_dictionary::DictionaryError::*;
    match error {
        InvalidTsv { .. } | EmptyTsv | StaleImport => return error.to_string(),
        UnknownDomain => "未找到选中的专业词库，请重新选择。",
        BackupMismatch => "文件校验失败，请使用完整、未损坏的词典备份。",
        InvalidData | UnsupportedVersion => "词典或备份内容无效，或格式版本不受支持。",
        MissingDictionary => "还没有已保存的用户词典，请先添加个人词或保存学习设置。",
        Io(ref e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            "文件已存在。请选择一个新文件名。"
        }
        UnsafePath => "请选择本机磁盘上的普通文件。",
        LimitExceeded => "词表或合并后的词典超过容量上限。",
        _ => "操作失败，请检查词典是否被占用，以及文件访问权限和剩余磁盘空间。",
    }
    .to_owned()
}

fn restore_after_confirmation(
    store: &DictionaryStore,
    source: &std::path::Path,
    confirm: impl FnOnce(&str) -> bool,
) -> Result<Option<String>, String> {
    let snapshot = DictionaryStore::inspect_backup(source).map_err(dictionary_file_error)?;
    let prompt = format!(
        "已校验备份。个人词 {} 条，专业词库 {} 个，自动词 {} 条，排序记录 {} 条。\n\n\
         将替换整份用户词典，包括学习历史、偏好和开关。已有词典会先保存为恢复副本。\n\n\
         请仅使用可信文件。确定恢复吗？",
        snapshot.entries.len(),
        snapshot.domains.len(),
        snapshot.auto_phrases.len(),
        snapshot.rankings.len()
    );
    if !confirm(&prompt) {
        return Ok(None);
    }
    let recovery = store
        .restore_snapshot(snapshot)
        .map_err(dictionary_file_error)?;
    let mut result = String::from("已恢复词典。请重新切换到 Flower。");
    if let Some(path) = recovery {
        result.push_str(&format!("\n\n恢复前的词典保存在\n{}", path.display()));
    }
    Ok(Some(result))
}

fn import_domain_after_confirmation(
    store: &DictionaryStore,
    source: &std::path::Path,
    confirm: impl FnOnce(&str) -> bool,
) -> Result<Option<(String, String)>, String> {
    let name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| {
            !s.is_empty() && s.trim() == *s && s.len() <= 256 && !s.chars().any(char::is_control)
        })
        .ok_or("请先使用简短且不含首尾空格的文件名作为词库名。")?;
    let preview = store
        .preview_import(source, Some(name))
        .map_err(dictionary_file_error)?;
    let report = preview.report();
    if !report.changed() {
        return Ok(Some((
            name.to_owned(),
            format!("「{name}」的词条没有变化，未写入。\n{report}"),
        )));
    }
    let operation = match preview.existing_domain_enabled() {
        Some(true) => "合并到已有词库，保持启用。",
        Some(false) => "合并到已有词库，保持停用。",
        None => "新建专业词库，默认停用。",
    };
    let prompt = format!("专业词库「{name}」\n{operation}\n\n{report}\n同一读音和词语以文件中最后一行的权重为准。\n\n确定导入吗？");
    if !confirm(&prompt) {
        return Ok(None);
    }
    store.apply_import(preview).map_err(dictionary_file_error)?;
    Ok(Some((
        name.to_owned(),
        format!("已导入「{name}」。{operation}\n{report}\n启用后请重新切换到 Flower。"),
    )))
}

fn dictionary_file_action(hwnd: HWND, state: &RefCell<SettingsUiState>, action: DictionaryFile) {
    let result = (|| {
        let export_name = if action == DictionaryFile::Export {
            let combo = state.borrow().controls.domain_combo;
            Some(selected_domain(state, combo).ok_or("请先选择专业词库。")?)
        } else {
            None
        };
        let Some(path) = select_dictionary_file(hwnd, action, export_name.as_deref())? else {
            return Ok(None);
        };
        if !window_is_owned(hwnd, state) {
            return Ok(None);
        }
        let store = state.borrow().dictionary_store.clone();
        match action {
            DictionaryFile::Import => {
                let imported = import_domain_after_confirmation(&store, &path, |prompt| {
                    message_box(
                        hwnd,
                        prompt,
                        "导入专业词库",
                        MB_YESNO | windows::Win32::UI::WindowsAndMessaging::MB_DEFBUTTON2,
                    ) == IDYES
                        && window_is_owned(hwnd, state)
                })?;
                if let Some((name, message)) = imported {
                    render_dictionary_selection(
                        hwnd,
                        state,
                        store.load().map_err(|e| e.to_string()),
                        Some(name),
                    );
                    Ok(Some(message))
                } else {
                    Ok(None)
                }
            }
            DictionaryFile::Export => {
                let name = export_name.ok_or("请先选择专业词库。")?;
                store
                    .export_tsv(&path, Some(&name))
                    .map_err(dictionary_file_error)?;
                Ok(Some(format!("已导出「{name}」。\n\n{}", path.display())))
            }
            DictionaryFile::Restore => restore_after_confirmation(&store, &path, |prompt| {
                message_box(
                    hwnd,
                    prompt,
                    "恢复 Flower 词典",
                    MB_YESNO | windows::Win32::UI::WindowsAndMessaging::MB_DEFBUTTON2,
                ) == IDYES
                    && window_is_owned(hwnd, state)
            }),
            DictionaryFile::Backup => {
                store.backup(&path).map_err(dictionary_file_error)?;
                Ok(Some(format!(
                    "已备份完整词典。文件含未加密的学习历史，请妥善保管。\n\n{}",
                    path.display()
                )))
            }
        }
    })();
    if !window_is_owned(hwnd, state) {
        return;
    }
    match result {
        Ok(Some(message)) => {
            if action == DictionaryFile::Restore {
                refresh_dictionary(hwnd, state);
                let _ =
                    set_control_text(hwnd, NOTICE_ID, "已恢复用户词典，重新切换 Flower 后生效。");
            }
            message_box(hwnd, &message, "Flower 词典", MB_OK);
        }
        Err(error) => {
            message_box(hwnd, &error, "Flower 词典", MB_OK | MB_ICONERROR);
        }
        Ok(None) => {}
    }
}

fn dictionary_action(hwnd: HWND, state: &RefCell<SettingsUiState>, id: i32) {
    if !state.try_borrow().is_ok_and(|state| state.dictionary_ready) {
        return;
    }
    let Some(_guard) = SaveGuard::acquire(state) else {
        return;
    };
    let Ok(controls) = state.try_borrow().map(|state| state.controls) else {
        return;
    };
    let file_action = match id {
        BACKUP_ID => Some(DictionaryFile::Backup),
        RESTORE_ID => Some(DictionaryFile::Restore),
        IMPORT_DOMAIN_ID => Some(DictionaryFile::Import),
        EXPORT_DOMAIN_ID => Some(DictionaryFile::Export),
        _ => None,
    };
    if let Some(action) = file_action {
        dictionary_file_action(hwnd, state, action);
        return;
    }
    if id == WORD_APPLY_ID {
        use crate::user_dictionary::WordAction::{Delete, Forget};
        let result = (|| -> Result<bool, String> {
            let mut buffer = [0u16; 321];
            let n = unsafe { GetWindowTextW(controls.word_edit, &mut buffer) };
            if !(1..320).contains(&n) {
                return Err("请输入拼音和词语，例如 xiao yu 小宇。".into());
            }
            let input =
                String::from_utf16(&buffer[..n as usize]).map_err(|_| "词条包含无效字符。")?;
            let (pinyin, text) = input
                .trim()
                .rsplit_once(' ')
                .ok_or("拼音和汉字之间请留一个空格，例如 xiao yu 小宇。")?;
            let index = unsafe {
                SendMessageW(
                    controls.word_action,
                    windows::Win32::UI::WindowsAndMessaging::CB_GETCURSEL,
                    WPARAM(0),
                    LPARAM(0),
                )
            }
            .0;
            let &(_, action) = WORD_ACTIONS
                .get(index as usize)
                .ok_or("请选择个人词操作。")?;
            let prompt = match action {
                Delete => {
                    Some("确定删除此读音下的个人词条、偏好和学习记录？内置和专业词库仍会保留。")
                }
                Forget => {
                    Some("仅忘记此读音和词语的学习记录？手工词条、置顶、降权和隐藏设置都会保留。")
                }
                _ => None,
            };
            if let Some(prompt) = prompt {
                if message_box(hwnd, prompt, "Flower 设置", MB_YESNO) != IDYES
                    || !window_is_owned(hwnd, state)
                {
                    return Ok(false);
                }
            }
            let store = state
                .try_borrow()
                .map_err(|_| "词典状态正忙")?
                .dictionary_store
                .clone();
            store
                .manage_word(&pinyin.to_ascii_lowercase(), text, action)
                .map_err(|e| format!("无法更新个人词，请检查每个字的读音和分隔空格。\n{e}"))?;
            Ok(true)
        })();
        if window_is_owned(hwnd, state) {
            match result {
                Ok(true) => {
                    refresh_dictionary(hwnd, state);
                    let _ = set_control_text(hwnd, WORD_EDIT_ID, "");
                    let _ = set_control_text(
                        hwnd,
                        NOTICE_ID,
                        "个人词操作已保存，重新切换 Flower 后生效。",
                    );
                }
                Err(message) => {
                    message_box(hwnd, &message, "Flower 设置", MB_OK | MB_ICONERROR);
                }
                Ok(false) => {}
            }
        }
        return;
    }
    // Capture the explicit checkbox action before refreshing from disk.
    let checked = is_checked(match id {
        LEARNING_ID => controls.learning,
        PAUSE_HISTORY_ID => controls.pause_history,
        _ => controls.domain_enabled,
    });
    let name = selected_domain(state, controls.domain_combo);
    if id == CLEAR_LEARNING_ID
        && (message_box(
            hwnd,
            "确定清空全部本地学习记录和自动记忆词语？\n\n保留手工个人词条和专业词库。此操作不可撤销。",
            "Flower 设置",
            MB_YESNO,
        ) != IDYES
            || !window_is_owned(hwnd, state))
    {
        return;
    }
    let result = (|| -> Result<(), String> {
        let store = state
            .try_borrow()
            .map_err(|_| "词典状态正忙".to_owned())?
            .dictionary_store
            .clone();
        // Fail closed on corruption. The store also validates again under its write lock.
        store.load().map_err(|e| e.to_string())?;
        match id {
            LEARNING_ID => store.set_learning_enabled(checked),
            PAUSE_HISTORY_ID => store.set_history_paused(checked),
            CLEAR_LEARNING_ID => store.clear_learning(),
            DOMAIN_ENABLED_ID => store.set_domain_enabled(
                name.as_deref()
                    .ok_or_else(|| "请先导入并选择一个专业词库。".to_owned())?,
                checked,
            ),
            _ => return Ok(()),
        }
        .map_err(|e| e.to_string())
    })();
    if let Err(error) = result {
        message_box(
            hwnd,
            &format!("词典操作失败：{error}\n未使用默认词典覆盖文件。"),
            "Flower 设置",
            MB_OK | MB_ICONERROR,
        );
    }
    if window_is_owned(hwnd, state) {
        refresh_dictionary(hwnd, state);
    }
}

fn save_settings(hwnd: HWND, state: &RefCell<SettingsUiState>) {
    let Some(_saving_guard) = SaveGuard::acquire(state) else {
        return;
    };

    let mut settings = match read_form(state) {
        Ok(settings) => settings,
        Err(error) => {
            message_box(hwnd, &error, "Flower 设置", MB_OK | MB_ICONERROR);
            if let Ok(page_edit) = state.try_borrow().map(|state| state.controls.page_edit) {
                if !page_edit.is_invalid() && window_is_owned(hwnd, state) {
                    let _ = unsafe { SetFocus(page_edit) };
                }
            }
            return;
        }
    };

    let Some(store) = state.try_borrow().ok().map(|state| state.store.clone()) else {
        return;
    };
    let saved = save_with_latest_consent(&store, &mut settings);
    if let Err(error) = saved {
        let message = format!(
            "保存设置失败：{error}\n\n路径：{}\n\n原设置文件未被替换，\
             请检查目录权限后重试。",
            store.path().display()
        );
        message_box(hwnd, &message, "Flower 设置", MB_OK | MB_ICONERROR);
        return;
    }

    let synced = SettingsStore::for_current_user().as_ref().ok() != Some(&store)
        || super::shared_appearance::publish(&settings).is_ok();
    if let Ok(mut state) = state.try_borrow_mut() {
        state.settings = settings;
    }
    if window_is_owned(hwnd, state) {
        message_box(
            hwnd,
            if synced {
                "设置已保存。\n\n皮肤、明暗模式和在线AI总开关立即生效。\n模型、快捷键及其他设置仍需重新切换 Flower。"
            } else {
                "设置已保存，但无法同步搜索框的皮肤。请检查当前用户注册表写入权限后重新保存。"
            },
            "Flower 设置",
            MB_OK,
        );
        // The confirmation dialog pumped messages. Re-check ownership before
        // destroying a handle that may no longer belong to this window.
        if window_is_owned(hwnd, state) {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }
}

fn save_with_latest_consent(
    store: &SettingsStore,
    settings: &mut Settings,
) -> Result<(), crate::settings::SettingsError> {
    let latest = store.load()?;
    settings.writing_send_consent = latest.writing_send_consent;
    settings.model_api = latest.model_api;
    settings.online_polish = latest.online_polish;
    store.save(settings)
}

#[test]
#[ignore = "isolated file store; explicit session scratch directory required"]
fn save_form_preserves_latest_send_consent() {
    let directory = std::path::PathBuf::from(std::env::var_os("FLOWER_CONSENT_TEST_DIR").unwrap());
    std::fs::create_dir_all(&directory).unwrap();
    let store = SettingsStore::new(directory.join("stale-form.json"));
    let mut stale = Settings::default();
    store.save(&stale).unwrap();
    crate::writing::consent::remember(&store, true).unwrap();
    let mut latest = store.load().unwrap();
    latest.model_api.profiles[0].model = "owned-model".into();
    latest.online_polish.style = crate::writing::PolishStyle::Formal;
    store.save(&latest).unwrap();
    stale.writing_shortcuts.draft.key = 0x34;
    stale.online_polish.enabled = true;
    stale.online_ai_enabled = true;
    save_with_latest_consent(&store, &mut stale).unwrap();
    let actual = store.load().unwrap();
    assert_eq!(actual, stale);
    assert_eq!(actual.model_api, latest.model_api);
    assert_eq!(actual.online_polish, latest.online_polish);
    assert!(actual.online_ai_enabled);
    assert_eq!(
        actual.writing_send_consent.as_deref(),
        Some(crate::writing::consent::SCOPE)
    );
    crate::writing::consent::remember(&store, false).unwrap();
    stale.online_ai_enabled = false;
    save_with_latest_consent(&store, &mut stale).unwrap();
    let actual = store.load().unwrap();
    assert_eq!(actual.writing_send_consent, None);
    assert!(!actual.online_ai_enabled);
    assert_eq!(actual.model_api, latest.model_api);
    assert_eq!(actual.online_polish, latest.online_polish);
}

fn selected_appearance(controls: SettingsControls) -> Result<(Theme, Skin), String> {
    let selected = unsafe {
        SendMessageW(
            controls.theme_combo,
            windows::Win32::UI::WindowsAndMessaging::CB_GETCURSEL,
            WPARAM::default(),
            LPARAM::default(),
        )
    }
    .0;
    let theme = match selected {
        0 => Theme::System,
        1 => Theme::Light,
        2 => Theme::Dark,
        _ => return Err("请选择明暗模式。".to_owned()),
    };
    let index = unsafe {
        SendMessageW(
            controls.skin_combo,
            windows::Win32::UI::WindowsAndMessaging::CB_GETCURSEL,
            WPARAM::default(),
            LPARAM::default(),
        )
    }
    .0;
    let &(skin, _) = Skin::CHOICES.get(index as usize).ok_or("请选择皮肤。")?;
    Ok((theme, skin))
}

fn read_form(state: &RefCell<SettingsUiState>) -> Result<Settings, String> {
    let controls = state
        .try_borrow()
        .map(|state| state.controls)
        .map_err(|_| "设置窗口状态正忙，无法读取设置".to_owned())?;
    let page_text = read_control_text(controls.page_edit)?;
    let page_size = parse_candidate_page_size_input(&page_text).ok_or_else(|| {
        format!(
            "候选页大小必须是 {MIN_CANDIDATE_PAGE_SIZE} 到 {MAX_CANDIDATE_PAGE_SIZE} 之间的整数。"
        )
    })?;
    let (theme, skin) = selected_appearance(controls)?;
    let settings = Settings {
        online_ai_enabled: is_checked(controls.online_ai),
        candidate_layout_version: 1,
        writing_send_consent: state.borrow().settings.writing_send_consent.clone(),
        writing_shortcuts: read_shortcuts(controls)?,
        symbol_shortcut: read_symbol_shortcut(controls)?,
        online_polish: state.borrow().settings.online_polish.clone(),
        model_api: state.borrow().settings.model_api.clone(),
        chinese_script: match unsafe {
            SendMessageW(
                controls.script_combo,
                windows::Win32::UI::WindowsAndMessaging::CB_GETCURSEL,
                WPARAM::default(),
                LPARAM::default(),
            )
        }
        .0
        {
            0 => crate::ChineseScript::Simplified,
            1 => crate::ChineseScript::Traditional,
            _ => return Err("请选择输出字形。".to_owned()),
        },
        candidate_page_size: page_size,
        theme,
        skin,
        enter_literal: is_checked(controls.enter_literal),
        arrows_edit: is_checked(controls.arrows_edit),
        script_shortcut: is_checked(controls.script_shortcut),
        emoji_candidates: is_checked(controls.emoji_candidates),
        ai_correction_enabled: is_checked(controls.ai_correction),
        ai_undeclared_scope_compatibility: is_checked(controls.ai_scope_compatibility),
    };
    settings
        .validate()
        .map_err(|error| format!("设置值无效：{error}"))?;
    Ok(settings)
}

fn read_shortcuts(controls: SettingsControls) -> Result<WritingShortcuts, String> {
    let selected: Vec<_> = controls
        .shortcuts
        .into_iter()
        .map(|control| {
            let raw = unsafe { GetWindowLongPtrW(control, GWLP_USERDATA) };
            WritingShortcut::new((raw & 0xffff) as u16, ((raw >> 16) & 0xff) as u8)
        })
        .collect();
    let shortcuts = WritingShortcuts {
        draft: selected[0],
        polish: selected[1],
        expand: (selected[2] != WritingShortcut::new(0, 0)).then_some(selected[2]),
    };
    if !shortcuts.is_valid() {
        return Err("帮写、润色与AI扩写不能使用相同快捷键，且不能使用保留组合。".into());
    }
    Ok(shortcuts)
}

fn read_symbol_shortcut(controls: SettingsControls) -> Result<Option<WritingShortcut>, String> {
    let raw = unsafe { GetWindowLongPtrW(controls.shortcuts[3], GWLP_USERDATA) };
    let value = WritingShortcut::new((raw & 0xffff) as u16, ((raw >> 16) & 0xff) as u8);
    if value == WritingShortcut::new(0, 0) {
        return Ok(None);
    }
    if !value.is_supported() {
        return Err("特殊符号快捷键的组合为系统保留或不支持。".into());
    }
    Ok(Some(value))
}

fn symbol_categories() -> Vec<crate::platform::symbol_ui::SymbolCategory> {
    crate::platform::symbol_ui::categories()
}

/// Category index the symbol dropdown currently shows.
fn selected_symbol_category(combo: HWND, category_count: usize) -> usize {
    if combo.is_invalid() {
        return 0;
    }
    let selected =
        unsafe { SendMessageW(combo, CB_GETCURSEL, WPARAM::default(), LPARAM::default()) }.0;
    usize::try_from(selected)
        .ok()
        .filter(|index| *index < category_count)
        .unwrap_or(0)
}

/// Category index and item list behind the symbol grid.
fn symbol_items(categories: &[SymbolCategory], controls: SettingsControls) -> (usize, &[String]) {
    let category = selected_symbol_category(controls.symbol_category, categories.len());
    (
        category,
        categories
            .get(category)
            .map(|category| category.items.as_slice())
            .unwrap_or(&[]),
    )
}

/// Fills the category dropdown with the built-in table and shows the first category.
fn fill_symbol_categories(state: &RefCell<SettingsUiState>) -> Result<(), String> {
    let controls = state
        .try_borrow()
        .map(|state| state.controls)
        .map_err(|_| "设置窗口状态正忙，无法初始化符号栏".to_owned())?;
    let categories = symbol_categories();
    for category in &categories {
        let text = wide_null(&category.name);
        unsafe {
            SendMessageW(
                controls.symbol_category,
                CB_ADDSTRING,
                WPARAM::default(),
                LPARAM(text.as_ptr() as isize),
            );
        }
    }
    unsafe {
        SendMessageW(
            controls.symbol_category,
            CB_SETCURSEL,
            WPARAM(0),
            LPARAM::default(),
        );
    }
    refresh_symbol_grid(state);
    Ok(())
}

/// Rebuilds one page of the symbol grid: cell captions, visible cell count,
/// page buttons and the page counter, all from the shared paging rule.
fn refresh_symbol_grid(state: &RefCell<SettingsUiState>) {
    let Ok(controls) = state.try_borrow().map(|state| state.controls) else {
        return;
    };
    if controls.symbol_cells[0].is_invalid() || controls.symbol_category.is_invalid() {
        return;
    }
    let categories = symbol_categories();
    let (category, items) = symbol_items(&categories, controls);
    let mut grid = controls.symbols;
    grid.select_category(category);
    grid.clamp(items.len());
    if let Ok(mut state) = state.try_borrow_mut() {
        state.controls.symbols = grid;
    }
    let paging = grid.paging(items.len());
    for (cell, control) in controls.symbol_cells.into_iter().enumerate() {
        if control.is_invalid() {
            continue;
        }
        let symbol = if cell < paging.visible() {
            items
                .get(paging.item_index(cell))
                .map_or("", String::as_str)
        } else {
            ""
        };
        let text = wide_null(symbol);
        unsafe {
            let _ = SetWindowTextW(control, PCWSTR(text.as_ptr()));
            // Unfilled slots are hidden so they neither paint nor take Tab.
            let _ = ShowWindow(control, if symbol.is_empty() { SW_HIDE } else { SW_SHOW });
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(control, None, FALSE);
        }
    }
    let label = wide_null(&format!("{}/{}", paging.page + 1, paging.page_count));
    unsafe {
        let _ = SetWindowTextW(controls.symbol_page_label, PCWSTR(label.as_ptr()));
        let _ = EnableWindow(controls.symbol_prev, paging.previous().is_some());
        let _ = EnableWindow(controls.symbol_next, paging.next().is_some());
    }
}

/// Turns the symbol grid one page and repaints the cells.
fn turn_symbol_page(state: &RefCell<SettingsUiState>, forward: bool) {
    let Ok(controls) = state.try_borrow().map(|state| state.controls) else {
        return;
    };
    let categories = symbol_categories();
    let (_, items) = symbol_items(&categories, controls);
    let mut grid = controls.symbols;
    if grid.turn_page(items.len(), forward) {
        if let Ok(mut state) = state.try_borrow_mut() {
            state.controls.symbols = grid;
        }
    }
    refresh_symbol_grid(state);
}

fn redraw_symbol_cells(controls: SettingsControls) {
    for control in controls.symbol_cells {
        if control.is_invalid() {
            continue;
        }
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::RedrawWindow(
                control,
                None,
                None,
                windows::Win32::Graphics::Gdi::RDW_INVALIDATE
                    | windows::Win32::Graphics::Gdi::RDW_UPDATENOW,
            );
        }
    }
}

/// Handles a click on one symbol cell: highlight it, then type the symbol into
/// the window the user was editing before the settings window opened.
fn click_symbol_cell(hwnd: HWND, state: &RefCell<SettingsUiState>, cell: usize) {
    let Some(control) = state.borrow().controls.symbol_cells.get(cell).copied() else {
        return;
    };
    if control.is_invalid() || !unsafe { IsWindowVisible(control) }.as_bool() {
        return;
    }
    let Ok(symbol) = read_control_text(control) else {
        return;
    };
    if symbol.is_empty() {
        return;
    }
    let controls = state.borrow().controls;
    let categories = symbol_categories();
    let (_, items) = symbol_items(&categories, controls);
    let mut grid = controls.symbols;
    if !grid.select_cell(items.len(), cell) {
        return;
    }
    if let Ok(mut state) = state.try_borrow_mut() {
        state.controls.symbols = grid;
    }
    redraw_symbol_cells(controls);
    insert_symbol_at_cursor(hwnd, &symbol);
}

/// Most recent foreground window that belongs to another process. The TSF DLL
/// has no cross-process insertion entry point, so this separate settings
/// process types the chosen symbol into the window the user was editing.
static SYMBOL_TARGET: AtomicIsize = AtomicIsize::new(0);
static SYMBOL_INSERTING: AtomicBool = AtomicBool::new(false);

/// How long the remembered window has to take the foreground before typing,
/// and how long the symbol is left to reach its message queue afterwards.
const FOREGROUND_WAIT: Duration = Duration::from_millis(200);
const INSERT_DWELL: Duration = Duration::from_millis(50);

/// Foreground classes that never accept typed text: desktop and taskbar shell.
const SHELL_CLASSES: [&str; 5] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
];

/// Pure filter behind the hook: another process, visible, a normal top-level
/// window, not minimized and not part of the desktop shell.
fn acceptable_insert_target(
    own_process: bool,
    visible: bool,
    tool_window: bool,
    minimized: bool,
    class: &str,
) -> bool {
    !own_process
        && visible
        && !tool_window
        && !minimized
        && !SHELL_CLASSES
            .iter()
            .any(|shell| shell.eq_ignore_ascii_case(class))
}

/// Reads the Win32 facts behind [`acceptable_insert_target`] for one window.
fn window_accepts_insert(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut class = [0u16; 64];
        let length = GetClassNameW(hwnd, &mut class).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        let tool_window = (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) != 0;
        acceptable_insert_target(
            pid == std::process::id(),
            IsWindowVisible(hwnd).as_bool(),
            tool_window,
            IsIconic(hwnd).as_bool(),
            &class,
        )
    }
}

/// Out-of-context foreground hook: only atomic state is touched, so it stays
/// safe while the UI thread dispatches messages.
unsafe extern "system" fn foreground_hook(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND || id_object != 0 || hwnd.is_invalid() {
        return;
    }
    if window_accepts_insert(hwnd) {
        SYMBOL_TARGET.store(hwnd.0 as isize, Ordering::Release);
    }
}

fn start_foreground_tracker() -> Option<HWINEVENTHOOK> {
    // SAFETY: the callback lives for the process lifetime and the hook is
    // removed by `stop_foreground_tracker` when this settings window dies.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None::<&HMODULE>,
            Some(foreground_hook),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    (!hook.0.is_null()).then_some(hook)
}

fn stop_foreground_tracker(state: &RefCell<SettingsUiState>) {
    SYMBOL_TARGET.store(0, Ordering::Release);
    let hook = state
        .try_borrow_mut()
        .ok()
        .and_then(|mut state| state.foreground_hook.take());
    if let Some(hook) = hook {
        unsafe {
            let _ = UnhookWinEvent(hook);
        }
    }
}

/// One press and one release per UTF-16 code unit, so surrogate pairs and
/// single symbols take the same path.
fn unicode_inputs(units: &[u16]) -> Vec<INPUT> {
    let mut inputs = Vec::with_capacity(units.len() * 2);
    for unit in units {
        for flags in [KEYEVENTF_UNICODE.0, KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0] {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: *unit,
                        dwFlags: KEYBD_EVENT_FLAGS(flags),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
    }
    inputs
}

/// Pumps only this window's queued messages, so the short dwell after typing
/// keeps the settings window alive without consuming a posted WM_QUIT.
fn pump_own_messages(hwnd: HWND, duration: Duration) {
    let deadline = Instant::now() + duration;
    loop {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, hwnd, 0, 0, PM_REMOVE) }.as_bool() {
            if message.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                unsafe { PostQuitMessage(message.wParam.0 as i32) };
                return;
            }
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_foreground(hwnd: HWND, target: HWND, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    loop {
        if unsafe { GetForegroundWindow() } == target {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        pump_own_messages(hwnd, Duration::from_millis(5));
    }
}

/// Hides the settings window, types `symbol` into the remembered window, and
/// brings the settings window back. Nothing is typed when the target vanished
/// or never took the foreground, so text cannot land in another application.
fn insert_symbol_at_cursor(settings: HWND, symbol: &str) {
    let units: Vec<u16> = symbol.encode_utf16().collect();
    let target = HWND(SYMBOL_TARGET.load(Ordering::Acquire) as *mut c_void);
    if units.is_empty() || !window_accepts_insert(target) {
        return;
    }
    if SYMBOL_INSERTING.swap(true, Ordering::AcqRel) {
        return;
    }
    unsafe {
        let _ = ShowWindow(settings, SW_HIDE);
        let _ = SetForegroundWindow(target);
        if wait_for_foreground(settings, target, FOREGROUND_WAIT) {
            let inputs = unicode_inputs(&units);
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            pump_own_messages(settings, INSERT_DWELL);
        }
        let _ = ShowWindow(settings, SW_SHOW);
        let _ = SetForegroundWindow(settings);
    }
    SYMBOL_INSERTING.store(false, Ordering::Release);
}

fn read_control_text(control: HWND) -> Result<String, String> {
    if control.is_invalid() {
        return Err("无法读取候选页大小输入框。".to_owned());
    }
    let length = unsafe { GetWindowTextLengthW(control) };
    if length <= 0 {
        return Err(format!(
            "请输入 {MIN_CANDIDATE_PAGE_SIZE} 到 {MAX_CANDIDATE_PAGE_SIZE} 之间的候选页大小。"
        ));
    }
    if length > 64 {
        return Err("候选页大小输入过长，请输入 1 到 99 之间的整数。".to_owned());
    }

    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(control, &mut buffer) };
    if copied <= 0 {
        return Err(format!(
            "请输入 {MIN_CANDIDATE_PAGE_SIZE} 到 {MAX_CANDIDATE_PAGE_SIZE} 之间的候选页大小。"
        ));
    }
    buffer.truncate(copied as usize);
    String::from_utf16(&buffer).map_err(|_| "候选页大小包含无效字符。".to_owned())
}

struct SaveGuard<'a> {
    state: &'a RefCell<SettingsUiState>,
}

impl<'a> SaveGuard<'a> {
    fn acquire(state: &'a RefCell<SettingsUiState>) -> Option<Self> {
        let mut current = state.try_borrow_mut().ok()?;
        if current.saving {
            None
        } else {
            current.saving = true;
            let button = current.controls.save_button;
            drop(current);
            if !button.is_invalid() {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                        button,
                        windows::core::w!("保存中…"),
                    );
                    let _ =
                        windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(button, FALSE);
                }
            }
            Some(Self { state })
        }
    }
}

impl Drop for SaveGuard<'_> {
    fn drop(&mut self) {
        let button = if let Ok(mut state) = self.state.try_borrow_mut() {
            state.saving = false;
            state.controls.save_button
        } else {
            return;
        };
        let parent = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(button) }
            .unwrap_or_default();
        if !button.is_invalid() && window_is_owned(parent, self.state) {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                    button,
                    windows::core::w!("保存"),
                );
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(button, TRUE);
            }
        }
    }
}

fn theme_index(theme: Theme) -> usize {
    match theme {
        Theme::System => 0,
        Theme::Light => 1,
        Theme::Dark => 2,
    }
}

fn set_control_text(hwnd: HWND, control_id: i32, text: &str) -> Result<(), String> {
    let text = wide_null(text);
    unsafe { SetDlgItemTextW(hwnd, control_id, PCWSTR::from_raw(text.as_ptr())) }
        .map_err(|error| format!("无法设置控件文本：{error}"))
}

fn message_box(
    owner: HWND,
    message: &str,
    caption: &str,
    style: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE,
) -> windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_RESULT {
    let message = wide_null(message);
    let caption = wide_null(caption);
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR::from_raw(message.as_ptr()),
            PCWSTR::from_raw(caption.as_ptr()),
            style,
        )
    }
}

fn state_pointer(state: &RefCell<SettingsUiState>) -> *const c_void {
    (state as *const RefCell<SettingsUiState>).cast::<c_void>()
}

fn settings_state_pointer(hwnd: HWND) -> *mut RefCell<SettingsUiState> {
    unsafe {
        GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA)
            as *mut RefCell<SettingsUiState>
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowCleanup {
    AlreadyGone,
    Destroyed,
    DestroyedFailed,
    DetachFailed,
    UnattachedLiveWindow,
}

fn window_is_owned(hwnd: HWND, state: &RefCell<SettingsUiState>) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    if !unsafe { IsWindow(hwnd) }.as_bool() {
        return false;
    }
    let expected = state_pointer(state) as crate::platform::WindowLong;
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) == expected }
}

fn cleanup_window(hwnd: HWND, state: &RefCell<SettingsUiState>) -> WindowCleanup {
    if hwnd.is_invalid() {
        return WindowCleanup::AlreadyGone;
    }
    if !unsafe { IsWindow(hwnd) }.as_bool() {
        return WindowCleanup::AlreadyGone;
    }

    let expected = state_pointer(state) as crate::platform::WindowLong;
    let current = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if current != expected {
        return WindowCleanup::UnattachedLiveWindow;
    }

    let previous = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
    if previous != expected {
        return WindowCleanup::DetachFailed;
    }
    state.borrow_mut().dictionary_ready = false;
    state.borrow_mut().initial_dictionary.take();

    match unsafe { DestroyWindow(hwnd) } {
        Ok(()) => WindowCleanup::Destroyed,
        Err(_) => WindowCleanup::DestroyedFailed,
    }
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn scaled(value: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { BASE_DPI } else { dpi.min(480) };
    ((i64::from(value) * i64::from(dpi) + i64::from(BASE_DPI / 2)) / i64::from(BASE_DPI)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // The library test executable has no settings-only manifest. Activate a
    // private v6 context on this fixture thread, never in the production DLL.
    // Raw declarations keep this test from adding a new Cargo feature.
    #[repr(C)]
    struct TestActCtx {
        size: u32,
        flags: u32,
        source: *const u16,
        architecture: u16,
        language: u16,
        assembly_directory: *const u16,
        resource: *const u16,
        application: *const u16,
        module: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateActCtxW(context: *const TestActCtx) -> *mut c_void;
        fn ActivateActCtx(context: *mut c_void, cookie: *mut usize) -> i32;
        fn DeactivateActCtx(flags: u32, cookie: usize) -> i32;
        fn ReleaseActCtx(context: *mut c_void);
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    struct TestVisualStyles {
        context: *mut c_void,
        cookie: usize,
        controls_module: *mut c_void,
    }

    impl TestVisualStyles {
        fn activate(directory: &Path) -> Self {
            let path = directory.join("fixture-v6.manifest");
            std::fs::write(&path, r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<assemblyIdentity name="Flower.SettingsFixture" version="1.0.0.0" type="win32"/>
<dependency><dependentAssembly>
<assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
</dependentAssembly></dependency></assembly>"#).unwrap();
            let source = wide_null(path.to_str().unwrap());
            let description = TestActCtx {
                size: std::mem::size_of::<TestActCtx>() as u32,
                flags: 0,
                source: source.as_ptr(),
                architecture: 0,
                language: 0,
                assembly_directory: std::ptr::null(),
                resource: std::ptr::null(),
                application: std::ptr::null(),
                module: std::ptr::null_mut(),
            };
            let context = unsafe { CreateActCtxW(&description) };
            assert_ne!(context as isize, -1, "fixture v6 context creation failed");
            let mut cookie = 0;
            let activated = unsafe { ActivateActCtx(context, &mut cookie) };
            if activated == 0 {
                unsafe { ReleaseActCtx(context) };
                panic!("fixture v6 context activation failed");
            }
            // The test executable's import table already bound ComCtl32 v5
            // before this thread activated v6. Resolve v6's export inside the
            // private context instead of testing that unrelated v5 import.
            let controls_module =
                unsafe { LoadLibraryW(windows::core::w!("comctl32.dll").as_ptr()) };
            assert!(!controls_module.is_null());
            let styles = Self {
                context,
                cookie,
                controls_module,
            };
            styles.initialize_controls();
            styles
        }

        fn initialize_controls(&self) {
            use windows::Win32::UI::Controls::{ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX};
            let address =
                unsafe { GetProcAddress(self.controls_module, b"InitCommonControlsEx\0".as_ptr()) };
            assert!(!address.is_null());
            let initialize: unsafe extern "system" fn(*const INITCOMMONCONTROLSEX) -> i32 =
                unsafe { std::mem::transmute(address) };
            let controls = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_STANDARD_CLASSES,
            };
            assert_ne!(unsafe { initialize(&controls) }, 0);
        }
    }

    impl Drop for TestVisualStyles {
        fn drop(&mut self) {
            unsafe {
                let _ = FreeLibrary(self.controls_module);
                let _ = DeactivateActCtx(0, self.cookie);
                ReleaseActCtx(self.context);
            }
        }
    }

    fn test_state(directory: &Path) -> RefCell<SettingsUiState> {
        RefCell::new(SettingsUiState {
            store: SettingsStore::new(directory.join("settings.json")),
            dictionary_store: DictionaryStore::new(directory.join("dictionary.json")),
            settings: Settings::default(),
            controls: SettingsControls::default(),
            fonts: Vec::new(),
            saving: false,
            creation_error: None,
            domain_names: Vec::new(),
            dictionary_ready: false,
            initial_dictionary: None,
            initial_started: false,
            foreground_hook: None,
            initial_loader: None,
        })
    }

    #[test]
    fn settings_initial_loader_cancel_joins_and_discards_late_result() {
        let (entered, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let mut load = InitialDictionaryLoad::start(move || {
            entered.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(UserDictionary::default())
        })
        .unwrap();
        ready.recv().unwrap();
        load.cancelled.store(true, Ordering::Release);
        release.send(()).unwrap();
        load.worker.take().unwrap().join().unwrap();
        assert!(matches!(
            load.result.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        drop(load);
    }

    #[test]
    fn settings_initial_loader_reports_failure_without_default_data() {
        let mut load = InitialDictionaryLoad::start(|| Err("fixture failure".into())).unwrap();
        load.worker.take().unwrap().join().unwrap();
        assert_eq!(load.result.recv().unwrap().unwrap_err(), "fixture failure");
    }

    #[test]
    fn settings_domain_preview_merge_cancel_and_export_use_only_the_named_domain() {
        let dir = std::env::temp_dir().join(format!(
            "flower-domain-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let store = DictionaryStore::new(dir.join("dictionary.json"));
        let tsv = dir.join("技术 1.tsv");
        std::fs::write(&tsv, "shu'ju\t数据\t1\nshu ju\t数据\t8\n").unwrap();
        assert_eq!(
            import_domain_after_confirmation(&store, &tsv, |prompt| {
                assert!(prompt.contains("新建专业词库"));
                assert!(prompt.contains("重复 1 行"));
                false
            })
            .unwrap(),
            None
        );
        assert!(!store.path().exists());
        let (name, _) = import_domain_after_confirmation(&store, &tsv, |_| true)
            .unwrap()
            .unwrap();
        assert_eq!(name, "技术 1");
        assert!(!store.load().unwrap().domains[0].enabled);
        assert!(
            import_domain_after_confirmation(&store, &tsv, |_| panic!("unchanged"))
                .unwrap()
                .unwrap()
                .1
                .contains("未写入")
        );
        store.set_domain_enabled(&name, true).unwrap();
        std::fs::write(&tsv, "shu'ju\t数据\t10\n").unwrap();
        import_domain_after_confirmation(&store, &tsv, |prompt| {
            assert!(prompt.contains("保持启用") && prompt.contains("更新 1 条"));
            true
        })
        .unwrap();
        let data = store.load().unwrap();
        assert!(data.domains[0].enabled);
        assert!(data.entries.is_empty());
        store.set_domain_enabled(&name, false).unwrap();
        store
            .manage_word("xiao yu", "小宇", crate::user_dictionary::WordAction::Add)
            .unwrap();
        let dest = dir.join("export.tsv");
        store.export_tsv(&dest, Some(&name)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "shu'ju\t数据\t10\n"
        );
        std::fs::write(&tsv, "# header\ninvalid\n").unwrap();
        assert!(
            import_domain_after_confirmation(&store, &tsv, |_| panic!("invalid"))
                .unwrap_err()
                .contains("第 2 行")
        );
        assert_eq!(export_file_name(&name).as_deref(), Some("技术 1.tsv"));
        for unsafe_name in [
            "..",
            "con",
            "NUL.test",
            "C:drive",
            r"..\bad",
            "bad/folder",
            "a|b",
            "LPT1",
        ] {
            assert!(export_file_name(unsafe_name).is_none());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_restore_honors_cancel_and_applies_only_the_reviewed_backup() {
        let dir = std::env::temp_dir().join(format!(
            "flower-settings-restore-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let store = DictionaryStore::new(dir.join("dictionary.json"));
        let backup = dir.join("词典备份.flowerbak");
        store
            .manage_word("xiao yu", "小宇", crate::user_dictionary::WordAction::Add)
            .unwrap();
        store.backup(&backup).unwrap();
        store.set_history_paused(true).unwrap();
        let before = std::fs::read(store.path()).unwrap();
        let cancelled = restore_after_confirmation(&store, &backup, |prompt| {
            assert!(prompt.contains("个人词 1 条"));
            assert!(!prompt.contains("小宇"));
            false
        })
        .unwrap();
        assert_eq!(cancelled, None);
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
        let done = restore_after_confirmation(&store, &backup, |_| {
            // This path no longer refers to the archive that was previewed.
            std::fs::write(&backup, b"changed during preview").unwrap();
            true
        })
        .unwrap()
        .unwrap();
        assert!(done.contains("before-restore-"));
        assert!(!store.load().unwrap().history_paused);
        assert!(restore_after_confirmation(&store, &backup, |_| panic!(
            "invalid archive must not prompt"
        ))
        .is_err());
        assert!(dictionary_file_error(store.backup(&backup).unwrap_err()).contains("已存在"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_layout_stays_in_client_at_supported_dpis() {
        for dpi in [96, 120, 144, 192, 240, 480] {
            for (_, [x, y, width, height]) in control_layout(SettingsControls::default()) {
                // COMBOBOX height includes the popup, not just its closed field.
                assert!(x >= 28 && y >= 24 && width > 0 && height > 0);
                assert!(scaled(x + width, dpi) <= scaled(CLIENT_WIDTH, dpi));
                assert!(scaled(y + height, dpi) <= scaled(CLIENT_HEIGHT, dpi));
            }
        }
    }

    #[test]
    fn settings_navigation_and_footer_are_separate() {
        let c = SettingsControls::default();
        let layout = control_layout(c);
        for (_, r) in &layout[..9] {
            assert!(r[0] + r[2] < CONTENT_LEFT);
        }
        for (_, r) in &layout[9..] {
            assert!(r[0] >= CONTENT_LEFT + 32);
        }
        for (_, r) in &layout[9..layout.len() - 3] {
            assert!(r[1] + r[3].min(32) < 454);
        }
        for (_, r) in &layout[layout.len() - 3..] {
            assert!(r[1] > 454);
        }
        assert_eq!(scaled(24, 144), 36);
        assert_eq!(scaled(24, 0), 24);
        assert_eq!(scaled(24, 960), 120);
        let c = SettingsControls::default();
        assert_eq!(category_controls(c).len(), 5);
        assert!(!WritingShortcut::new(0x46, 5).is_supported());
    }

    #[test]
    fn shortcut_errors_identify_the_conflicting_action_and_reserved_keys() {
        let writing = WritingShortcuts::default();
        let symbol = crate::settings::DEFAULT_SYMBOL_SHORTCUT;
        for (owner, key) in [
            writing.draft,
            writing.polish,
            writing.expand.unwrap(),
            symbol,
        ]
        .into_iter()
        .enumerate()
        {
            for recording in 0..SHORTCUT_IDS.len() {
                if recording == owner {
                    continue;
                }
                let warning = shortcut_error(recording, key, writing, Some(symbol));
                assert!(warning.contains(SHORTCUT_LABELS[owner]));
                assert!(warning.contains(&key.label()));
            }
        }
        for (key, reason) in [
            (WritingShortcut::new(0x46, 5), "简繁切换"),
            (WritingShortcut::new(0x20, 1), "当前应用"),
            (WritingShortcut::new(0x73, 2), "系统保留"),
        ] {
            assert!(shortcut_error(0, key, writing, Some(symbol)).contains(reason));
        }
    }

    #[test]
    fn settings_symbol_grid_stays_inside_the_content_column() {
        let mut rects = Vec::new();
        for cell in 0..SYMBOL_CELLS {
            let rect = symbol_cell_rect(cell);
            assert!(rect[0] >= CONTENT_LEFT + 32, "cell {cell}: {rect:?}");
            assert!(rect[1] >= 24, "cell {cell}: {rect:?}");
            assert!(rect[1] + rect[3] < 454, "cell {cell}: {rect:?}");
            assert!(
                rect[0] + rect[2] <= CLIENT_WIDTH - 32,
                "cell {cell}: {rect:?}"
            );
            rects.push(rect);
        }
        for (index, a) in rects.iter().enumerate() {
            for b in &rects[index + 1..] {
                assert!(
                    a[0] + a[2] <= b[0]
                        || b[0] + b[2] <= a[0]
                        || a[1] + a[3] <= b[1]
                        || b[1] + b[3] <= a[1],
                    "cells overlap: {a:?} {b:?}"
                );
            }
        }
    }

    #[test]
    fn symbol_grid_highlights_only_visible_cells() {
        let mut grid = SymbolGrid::default();
        assert_eq!(grid.paging(24).visible(), 24);
        assert!(grid.select_cell(24, 3));
        assert_eq!(grid.selected, Some(3));
        assert!(
            !grid.select_cell(24, 24),
            "a hidden slot must not take the highlight"
        );
        assert_eq!(grid.selected, Some(3));
        // A shorter category drops a highlight that no longer exists.
        grid.clamp(2);
        assert_eq!(grid.selected, None);
    }

    #[test]
    fn symbol_grid_pages_long_categories_and_resets_on_category_change() {
        let mut grid = SymbolGrid::default();
        assert_eq!(grid.paging(90).page_count, 3);
        assert!(!grid.turn_page(90, false), "first page has no previous");
        assert!(grid.turn_page(90, true));
        assert_eq!(grid.page, 1);
        assert_eq!(grid.paging(90).item_index(0), SYMBOL_CELLS);
        assert!(grid.select_cell(90, 0));
        assert!(grid.turn_page(90, true));
        assert_eq!(grid.page, 2);
        assert_eq!(grid.selected, None, "paging drops the page-local highlight");
        assert!(!grid.turn_page(90, true), "last page has no next");
        assert_eq!(grid.paging(90).visible(), 10);
        grid.select_category(2);
        assert_eq!((grid.category, grid.page), (2, 0));
        assert_eq!(grid.selected, None);
        // Switching back to the same category keeps the open page.
        grid.turn_page(90, true);
        grid.select_category(2);
        assert_eq!(grid.page, 1);
    }

    #[test]
    fn remembered_target_must_be_a_normal_window_of_another_process() {
        assert!(acceptable_insert_target(
            false, true, false, false, "Notepad"
        ));
        assert!(!acceptable_insert_target(
            true,
            true,
            false,
            false,
            "Flower.SettingsWindow"
        ));
        assert!(!acceptable_insert_target(
            false, false, false, false, "Notepad"
        ));
        assert!(!acceptable_insert_target(
            false, true, true, false, "Notepad"
        ));
        assert!(!acceptable_insert_target(
            false, true, false, true, "Notepad"
        ));
        for shell in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "Windows.UI.Core.CoreWindow",
        ] {
            assert!(
                !acceptable_insert_target(false, true, false, false, shell),
                "{shell}"
            );
        }
    }

    #[test]
    fn unicode_input_presses_and_releases_every_utf16_unit() {
        assert!(unicode_inputs(&[]).is_empty());
        let single: Vec<u16> = "，".encode_utf16().collect();
        assert_eq!(single.len(), 1);
        let inputs = unicode_inputs(&single);
        assert_eq!(inputs.len(), 2);
        // An astral kaomoji/emoji is a surrogate pair: one press/release per
        // UTF-16 code unit, never a single truncated BMP event.
        let pair: Vec<u16> = "😀".encode_utf16().collect();
        assert_eq!(pair.len(), 2);
        let inputs = unicode_inputs(&pair);
        assert_eq!(inputs.len(), 4);
        for (index, chunk) in inputs.chunks(2).enumerate() {
            assert_eq!(chunk[0].r#type, INPUT_KEYBOARD);
            assert_eq!(chunk[1].r#type, INPUT_KEYBOARD);
            let down = unsafe { chunk[0].Anonymous.ki };
            let up = unsafe { chunk[1].Anonymous.ki };
            assert_eq!(down.wScan, pair[index]);
            assert_eq!(down.wScan, up.wScan);
            assert_eq!(down.wVk, VIRTUAL_KEY(0));
            assert_eq!(down.dwFlags.0, KEYEVENTF_UNICODE.0);
            assert_eq!(up.dwFlags.0, KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0);
        }
    }

    #[test]
    fn settings_save_guard_is_exclusive_and_releases_on_drop() {
        let state = test_state(Path::new("unused-settings-test"));
        let guard = SaveGuard::acquire(&state).unwrap();
        assert!(state.borrow().saving);
        assert!(SaveGuard::acquire(&state).is_none());
        drop(guard);
        assert!(!state.borrow().saving);
        assert!(SaveGuard::acquire(&state).is_some());
    }

    #[test]
    fn settings_state_retains_both_injected_paths() {
        let directory = Path::new("injected-settings-test");
        let state = test_state(directory);
        assert_eq!(state.borrow().store.path(), directory.join("settings.json"));
        assert_eq!(
            state.borrow().dictionary_store.path(),
            directory.join("dictionary.json")
        );
        assert_eq!(theme_index(Theme::System), 0);
        assert_eq!(theme_index(Theme::Light), 1);
        assert_eq!(theme_index(Theme::Dark), 2);
    }

    // Explicit opt-in only. The caller supplies a session-owned artifacts
    // directory. Neither store can resolve to a real user profile, and there
    // is no message loop, global input, save click, or interactive close wait.
    #[test]
    #[ignore = "requires FLOWER_SETTINGS_PREVIEW_DIR pointing to owned session artifacts"]
    fn settings_native_preview_fixture() {
        owned_settings_fixture(false);
    }

    #[test]
    #[ignore = "requires FLOWER_SETTINGS_PREVIEW_DIR pointing to owned session artifacts"]
    fn settings_owned_window_keyboard_route() {
        owned_settings_fixture(true);
    }

    fn owned_settings_fixture(check_route: bool) {
        static OWNED_WINDOW_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = OWNED_WINDOW_LOCK.lock().unwrap();
        let root = std::env::var_os("FLOWER_SETTINGS_PREVIEW_DIR")
            .expect("explicit session artifact directory required");
        let root = std::path::PathBuf::from(root);
        assert!(root.is_absolute(), "preview directory must be absolute");
        assert!(
            root.is_dir(),
            "caller must create the owned artifact directory"
        );
        let directory = root.join(format!(
            "settings-{}-{}",
            if check_route { "route" } else { "preview" },
            std::process::id()
        ));
        std::fs::create_dir(&directory).expect("preview must use a new exclusive directory");
        let _visual_styles = TestVisualStyles::activate(&directory);
        let state = Box::new(test_state(&directory));
        let instance = HINSTANCE::from(unsafe { GetModuleHandleW(PCWSTR::null()) }.unwrap());
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(settings_window_proc),
            hInstance: instance,
            lpszClassName: WINDOW_CLASS_NAME,
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassExW(&class) }, 0);
        struct Preview {
            hwnd: HWND,
            instance: HINSTANCE,
            state: Box<RefCell<SettingsUiState>>,
        }
        impl Drop for Preview {
            fn drop(&mut self) {
                let outcome = cleanup_window(self.hwnd, self.state.as_ref());
                if matches!(
                    outcome,
                    WindowCleanup::Destroyed | WindowCleanup::AlreadyGone
                ) {
                    delete_all_fonts(self.state.as_ref());
                } else if matches!(
                    outcome,
                    WindowCleanup::DetachFailed | WindowCleanup::UnattachedLiveWindow
                ) {
                    let retained = std::mem::replace(
                        &mut self.state,
                        Box::new(test_state(Path::new("unused-retained-preview"))),
                    );
                    std::mem::forget(retained);
                }
                let _ = unsafe { UnregisterClassW(WINDOW_CLASS_NAME, self.instance) };
            }
        }
        let mut preview = Preview {
            hwnd: HWND::default(),
            instance,
            state,
        };
        let dpi = unsafe { GetDpiForSystem() }.max(BASE_DPI);
        let style = WS_OVERLAPPED
            | WS_CAPTION
            | WS_SYSMENU
            | WS_MINIMIZEBOX
            | windows::Win32::UI::WindowsAndMessaging::WS_SIZEBOX
            | windows::Win32::UI::WindowsAndMessaging::WS_HSCROLL
            | WS_VSCROLL;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scaled(CLIENT_WIDTH, dpi),
            bottom: scaled(CLIENT_HEIGHT, dpi),
        };
        unsafe { AdjustWindowRectExForDpi(&mut rect, style, FALSE, WS_EX_CONTROLPARENT, dpi) }
            .unwrap();
        preview.hwnd = unsafe {
            CreateWindowExW(
                WS_EX_CONTROLPARENT,
                WINDOW_CLASS_NAME,
                windows::core::w!("Flower · 原生设置预览"),
                style,
                32,
                32,
                rect.right - rect.left,
                rect.bottom - rect.top,
                HWND::default(),
                HMENU::default(),
                instance,
                Some(state_pointer(preview.state.as_ref())),
            )
        }
        .unwrap();
        let (release, blocked) = mpsc::channel();
        let fixture_store = preview.state.borrow().dictionary_store.clone();
        preview.state.borrow_mut().initial_loader = Some(Box::new(move || {
            blocked
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            fixture_store.load().map_err(|error| error.to_string())
        }));
        let first_paint = std::time::Instant::now();
        unsafe {
            let _ = ShowWindow(
                preview.hwnd,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
            let _ = UpdateWindow(preview.hwnd);
        }
        assert!(
            unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(preview.hwnd) }
                .as_bool()
        );
        assert!(!preview.state.borrow().initial_started);
        assert!(!preview.state.borrow().dictionary_ready);
        for control in {
            let c = preview.state.borrow().controls;
            [
                c.learning,
                c.pause_history,
                c.clear_learning,
                c.backup,
                c.restore,
                c.domain_combo,
                c.domain_enabled,
                c.import_domain,
                c.export_domain,
            ]
        } {
            assert!(!unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(control)
            }
            .as_bool());
        }
        assert!(
            read_control_text(preview.state.borrow().controls.dictionary_status)
                .unwrap()
                .contains("正在读取")
        );
        for id in [
            LEARNING_ID,
            PAUSE_HISTORY_ID,
            CLEAR_LEARNING_ID,
            BACKUP_ID,
            RESTORE_ID,
            IMPORT_DOMAIN_ID,
            EXPORT_DOMAIN_ID,
            DOMAIN_ENABLED_ID,
        ] {
            dictionary_action(preview.hwnd, preview.state.as_ref(), id);
        }
        assert!(!directory.join("dictionary.json").exists());
        write_preview_bitmap(preview.hwnd, &directory.join("settings-loading.bmp"));
        println!(
            "owned fixture first paint before release: {:?}",
            first_paint.elapsed()
        );
        let online_ai = preview.state.borrow().controls.online_ai;
        assert!(!is_checked(online_ai), "online AI must default to opt-out");
        set_checked(online_ai, true);
        release.send(()).unwrap();
        assert!(!preview.state.borrow().initial_started);
        show_category(preview.state.as_ref(), 3);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !preview.state.borrow().dictionary_ready {
            assert!(std::time::Instant::now() < deadline);
            let mut message = MSG::default();
            unsafe {
                while windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                    &mut message,
                    preview.hwnd,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::PM_REMOVE,
                )
                .as_bool()
                {
                    let _ = DispatchMessageW(&message);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            read_form(preview.state.as_ref()).unwrap().online_ai_enabled,
            "late dictionary load must not overwrite an edited online AI switch"
        );
        show_category(preview.state.as_ref(), 0);
        set_checked(online_ai, false);
        for (label, expected) in [
            (preview.state.borrow().controls.skin_label, "皮肤"),
            (preview.state.borrow().controls.labels[2], "明暗模式"),
            (preview.state.borrow().controls.labels[3], "输出字形"),
        ] {
            assert_eq!(read_control_text(label).unwrap(), expected);
            assert!(
                unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(label) }
                    .as_bool()
            );
        }
        if check_route {
            assert_owned_keyboard_route(preview.hwnd, preview.state.as_ref(), &directory);
            return;
        }
        // PrintWindow renders only this owned HWND, including its native child
        // controls. No screen or other application's DC is ever acquired.
        write_preview_bitmap(preview.hwnd, &directory.join("settings.bmp"));
        show_category(preview.state.as_ref(), 4);
        write_preview_bitmap(preview.hwnd, &directory.join("settings-symbols.bmp"));
        // A click must highlight the cell. With no remembered other-process
        // window there is nothing to type into, so the owned preview window
        // must stay visible and no input may be synthesized.
        SYMBOL_TARGET.store(0, Ordering::Release);
        let first_cell = preview.state.borrow().controls.symbol_cells[0];
        unsafe {
            SendMessageW(
                preview.hwnd,
                WM_COMMAND,
                WPARAM((SYMBOL_CELL_ID_BASE as usize) | ((BN_CLICKED as usize) << 16)),
                LPARAM(first_cell.0 as isize),
            );
        }
        assert_eq!(preview.state.borrow().controls.symbols.selected, Some(0));
        assert!(
            unsafe { IsWindowVisible(preview.hwnd) }.as_bool(),
            "a missing target must not hide the settings window"
        );
        write_preview_bitmap(
            preview.hwnd,
            &directory.join("settings-symbols-selected.bmp"),
        );
        show_category(preview.state.as_ref(), 0);
        assert_eq!(
            read_form(preview.state.as_ref()).unwrap(),
            Settings::default()
        );
        let controls = preview.state.borrow().controls;
        set_checked(controls.enter_literal, true);
        set_checked(controls.arrows_edit, true);
        let edited = read_form(preview.state.as_ref()).unwrap();
        assert!(edited.enter_literal && edited.arrows_edit);
        set_checked(controls.enter_literal, false);
        set_checked(controls.arrows_edit, false);
        for (i, (skin, name)) in Skin::CHOICES.into_iter().enumerate() {
            unsafe {
                SendMessageW(
                    controls.skin_combo,
                    CB_SETCURSEL,
                    WPARAM(i),
                    LPARAM::default(),
                );
                SendMessageW(
                    preview.hwnd,
                    WM_COMMAND,
                    WPARAM(
                        SKIN_COMBO_ID as usize
                            | ((windows::Win32::UI::WindowsAndMessaging::CBN_SELCHANGE as usize)
                                << 16),
                    ),
                    LPARAM(controls.skin_combo.0 as isize),
                );
                let _ = UpdateWindow(controls.skin_preview);
            }
            assert_eq!(read_form(preview.state.as_ref()).unwrap().skin, skin);
            write_preview_bitmap(preview.hwnd, &directory.join(format!("skin-{name}.bmp")));
        }
        unsafe {
            SendMessageW(
                controls.skin_combo,
                CB_SETCURSEL,
                WPARAM(0),
                LPARAM::default(),
            );
        }
        assert_owned_shortcuts_and_categories(preview.hwnd, preview.state.as_ref(), &directory);
        // A saved modal value must survive subsequent main-form assembly.
        let online = crate::settings::OnlinePolishSettings {
            enabled: true,
            style: crate::writing::PolishStyle::Concise,
            script: Some(crate::ChineseScript::Traditional),
        };
        preview.state.borrow_mut().settings.online_polish = online.clone();
        assert_eq!(
            read_form(preview.state.as_ref()).unwrap().online_polish,
            online
        );
        assert!(preview.state.borrow().domain_names.is_empty());
        assert!(!directory.join("settings.json").exists());
        assert!(!directory.join("dictionary.json").exists());
        let compatibility = preview.state.borrow().controls.ai_scope_compatibility;
        assert!(is_checked(compatibility));
        set_checked(compatibility, false);
        let strict = read_form(preview.state.as_ref()).unwrap();
        assert!(!strict.ai_undeclared_scope_compatibility);
        assert!(strict.ai_correction_enabled);
        set_checked(compatibility, true);
        let original_font_count = preview.state.borrow().fonts.len();
        replace_font(preview.state.as_ref(), dpi).unwrap();
        assert_eq!(preview.state.borrow().fonts.len(), original_font_count);
        let guard = SaveGuard::acquire(preview.state.as_ref()).unwrap();
        let save_button = preview.state.borrow().controls.save_button;
        assert_eq!(read_control_text(save_button).unwrap(), "保存中…");
        drop(guard);
        assert_eq!(read_control_text(save_button).unwrap(), "保存");

        // The immediate-save action is exercised only against the injected
        // disposable dictionary; refresh must read it back, not a user path.
        let learning = preview.state.borrow().controls.learning;
        set_checked(learning, false);
        dictionary_action(preview.hwnd, preview.state.as_ref(), LEARNING_ID);
        let dictionary = preview.state.borrow().dictionary_store.clone();
        assert!(!dictionary.load().unwrap().adaptive_ranking_enabled);
        assert!(!is_checked(learning));
        show_category(preview.state.as_ref(), 3);
        let pause = preview.state.borrow().controls.pause_history;
        for paused in [true, false] {
            let enter = MSG {
                hwnd: pause,
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_RETURN.0 as usize),
                ..Default::default()
            };
            assert!(preprocess_settings_key(
                preview.hwnd,
                preview.state.as_ref(),
                &enter
            ));
            assert_eq!(is_checked(pause), paused);
            assert_eq!(dictionary.load().unwrap().history_paused, paused);
            assert!(!is_checked(learning));
            assert_eq!(
                unsafe { windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(learning) }
                    .as_bool(),
                !paused
            );
        }
        let controls = preview.state.borrow().controls;
        assert!(!unsafe {
            windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(controls.export_domain)
        }
        .as_bool());
        for group in ["办公", "技术"] {
            let path = directory.join(format!("{group}.tsv"));
            std::fs::write(&path, "shu'ju\t数据\t300\n").unwrap();
            let (name, _) = import_domain_after_confirmation(&dictionary, &path, |_| true)
                .unwrap()
                .unwrap();
            render_dictionary_selection(
                preview.hwnd,
                preview.state.as_ref(),
                Ok(dictionary.load().unwrap()),
                Some(name),
            );
            assert_eq!(
                selected_domain(preview.state.as_ref(), controls.domain_combo).as_deref(),
                Some(group)
            );
            assert!(!is_checked(controls.domain_enabled));
            assert!(unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(controls.export_domain)
            }
            .as_bool());
        }
        write_preview_bitmap(preview.hwnd, &directory.join("settings-imported.bmp"));
        std::fs::write(dictionary.path(), b"invalid fixture json").unwrap();
        refresh_dictionary(preview.hwnd, preview.state.as_ref());
        assert!(!is_checked(learning));
        assert!(
            !unsafe { windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(learning) }
                .as_bool()
        );
        for id in [
            LEARNING_ID,
            PAUSE_HISTORY_ID,
            CLEAR_LEARNING_ID,
            BACKUP_ID,
            RESTORE_ID,
            IMPORT_DOMAIN_ID,
            EXPORT_DOMAIN_ID,
            DOMAIN_ENABLED_ID,
        ] {
            dictionary_action(preview.hwnd, preview.state.as_ref(), id);
        }
        write_preview_bitmap(preview.hwnd, &directory.join("settings-error.bmp"));
        assert_eq!(
            std::fs::read(dictionary.path()).unwrap(),
            b"invalid fixture json"
        );
        assert!(!directory.join("settings.json").exists());
        // Re-enter the initial path with corrupt owned bytes. Poll the same
        // completion channel as production, rather than treating failure as
        // an empty dictionary.
        show_category(preview.state.as_ref(), 3);
        preview.state.borrow_mut().initial_started = false;
        start_initial_dictionary(preview.hwnd, preview.state.as_ref());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while preview.state.borrow().initial_dictionary.is_some() {
            assert!(std::time::Instant::now() < deadline);
            poll_initial_dictionary(preview.hwnd, preview.state.as_ref());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(!preview.state.borrow().dictionary_ready);
        assert_eq!(
            std::fs::read(dictionary.path()).unwrap(),
            b"invalid fixture json"
        );

        // Destroy while the loader is inside a simulated blocking read. The
        // release helper owns only a channel, not the HWND or UI state.
        let (entered, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        preview.state.borrow_mut().initial_started = false;
        preview.state.borrow_mut().initial_loader = Some(Box::new(move || {
            entered.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(UserDictionary::default())
        }));
        start_initial_dictionary(preview.hwnd, preview.state.as_ref());
        ready
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let token = preview
            .state
            .borrow()
            .initial_dictionary
            .as_ref()
            .unwrap()
            .cancelled
            .clone();
        let helper = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !token.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            release.send(()).unwrap();
        });
        unsafe {
            DestroyWindow(preview.hwnd).unwrap();
        }
        helper.join().unwrap();
        assert!(preview.state.borrow().initial_dictionary.is_none());
        assert!(!preview.state.borrow().dictionary_ready);
        // A retained old state must not apply anything after HWND detachment.
        poll_initial_dictionary(preview.hwnd, preview.state.as_ref());
        assert!(!preview.state.borrow().dictionary_ready);
        assert_eq!(
            std::fs::read(dictionary.path()).unwrap(),
            b"invalid fixture json"
        );
        println!("native preview: {}", directory.display());
    }

    fn assert_owned_shortcuts_and_categories(
        hwnd: HWND,
        state: &RefCell<SettingsUiState>,
        directory: &Path,
    ) {
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        let c = state.borrow().controls;
        for category in 0..5 {
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_COMMAND,
                    WPARAM((CATEGORY_ID + category as i32) as usize),
                    LPARAM(0),
                );
            }
            for (index, controls) in category_controls(c).iter().enumerate() {
                assert_eq!(
                    read_control_text(c.categories[index]).unwrap(),
                    CATEGORY_CAPTIONS[index]
                );
                for control in controls {
                    // Unfilled grid slots stay hidden so they neither paint
                    // nor join keyboard traversal.
                    let expected = if c.symbol_cells.contains(control) {
                        index == category
                            && !read_control_text(*control).unwrap_or_default().is_empty()
                    } else {
                        index == category
                    };
                    assert_eq!(
                        unsafe { IsWindowVisible(*control) }.as_bool(),
                        expected,
                        "category {category} control {}",
                        unsafe { GetDlgCtrlID(*control) }
                    );
                }
            }
            if category == SYMBOL_CATEGORY_INDEX {
                let cells: Vec<_> = c
                    .symbol_cells
                    .into_iter()
                    .filter(|cell| unsafe { IsWindowVisible(*cell) }.as_bool())
                    .collect();
                assert_eq!(cells.len(), 24, "first category fills 24 of 40 cells");
                assert_eq!(read_control_text(cells[0]).unwrap(), "，");
                assert_eq!(read_control_text(c.symbol_page_label).unwrap(), "1/1");
                assert!(!unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(c.symbol_prev)
                }
                .as_bool());
                assert!(!unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(c.symbol_next)
                }
                .as_bool());
            }
            for control in [c.online_ai, c.online_ai_hint] {
                assert_eq!(
                    unsafe { IsWindowVisible(control) }.as_bool(),
                    category == 1,
                    "online opt-in and cost notice belong exclusively to AI",
                );
            }
            let layout = control_layout(c);
            let mut visible: Vec<_> = layout
                .into_iter()
                .filter(|(control, _)| unsafe { IsWindowVisible(*control) }.as_bool())
                .collect();
            for (control, rect) in &mut visible {
                if [
                    c.theme_combo,
                    c.skin_combo,
                    c.script_combo,
                    c.domain_combo,
                    c.symbol_category,
                    c.word_action,
                    c.shortcuts[0],
                    c.shortcuts[1],
                    c.shortcuts[2],
                ]
                .contains(control)
                {
                    rect[3] = 32;
                }
            }
            for (index, (_, a)) in visible.iter().enumerate() {
                for (_, b) in &visible[index + 1..] {
                    assert!(
                        a[0] + a[2] <= b[0]
                            || b[0] + b[2] <= a[0]
                            || a[1] + a[3] <= b[1]
                            || b[1] + b[3] <= a[1],
                        "category {category}: overlapping {a:?} {b:?}"
                    );
                }
            }
            unsafe {
                let _ = UpdateWindow(hwnd);
            }
            write_preview_bitmap(
                hwnd,
                &directory.join(format!("settings-category-{category}.bmp")),
            );
        }
        assert_owned_recording(hwnd, state);
        let custom = WritingShortcuts {
            draft: WritingShortcut::new(0x41, 5),
            polish: WritingShortcut::new(0x7b, 5),
            ..WritingShortcuts::default()
        };
        select_shortcuts(c, custom);
        for (control, value) in
            c.shortcuts
                .into_iter()
                .zip([custom.draft, custom.polish, custom.expand.unwrap()])
        {
            assert_eq!(read_control_text(control).unwrap(), value.label());
        }
        let disabled = WritingShortcuts {
            expand: None,
            ..custom
        };
        select_shortcuts(c, disabled);
        assert_eq!(read_control_text(c.shortcuts[2]).unwrap(), "未设置");
        assert_eq!(read_form(state).unwrap().writing_shortcuts, disabled);
        for expand in [custom.draft, custom.polish] {
            select_shortcuts(
                c,
                WritingShortcuts {
                    expand: Some(expand),
                    ..custom
                },
            );
            assert!(read_form(state).is_err());
        }
        select_shortcuts(c, custom);
        let store = state.borrow().store.clone();
        for enabled in [true, false] {
            set_checked(c.online_ai, enabled);
            let mut form = read_form(state).unwrap();
            assert_eq!(form.online_ai_enabled, enabled);
            assert_eq!(form.candidate_layout_version, 1);
            save_with_latest_consent(&store, &mut form).unwrap();
            assert_eq!(store.load().unwrap().online_ai_enabled, enabled);
        }
        let form = read_form(state).unwrap();
        assert_eq!(form.writing_shortcuts, custom);
        store.save(&form).unwrap();
        let before = std::fs::read(store.path()).unwrap();
        select_shortcuts(
            c,
            WritingShortcuts {
                draft: custom.draft,
                polish: custom.draft,
                ..custom
            },
        );
        assert!(read_form(state).is_err());
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
        unsafe {
            SetWindowLongPtrW(c.shortcuts[0], GWLP_USERDATA, 0);
        }
        assert!(read_form(state).is_err());
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
        select_shortcuts(c, custom);
        let mut online = state.borrow().settings.online_polish.clone();
        online.enabled = true;
        state.borrow_mut().settings.online_polish = online.clone();
        let form = read_form(state).unwrap();
        assert_eq!(form.writing_shortcuts, custom);
        assert_eq!(form.online_polish, online);
        store.save(&form).unwrap();
        assert_eq!(store.load().unwrap(), form);
        unsafe {
            SendMessageW(
                hwnd,
                WM_COMMAND,
                WPARAM(RESET_SHORTCUTS_ID as usize),
                LPARAM(0),
            );
        }
        assert_eq!(
            read_form(state).unwrap().writing_shortcuts,
            WritingShortcuts::default()
        );
        assert_eq!(
            store.load().unwrap(),
            form,
            "reset must not immediately save"
        );
        let defaults = read_form(state).unwrap();
        store.save(&defaults).unwrap();
        assert_eq!(
            store.load().unwrap().writing_shortcuts,
            WritingShortcuts::default()
        );
        state.borrow_mut().settings.online_polish = Default::default();
        std::fs::remove_file(store.path()).unwrap();
        // Shrink only our own HWND and exercise both native scroll ranges.
        let mut original = RECT::default();
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut original).unwrap();
        }
        unsafe {
            MoveWindow(hwnd, original.left, original.top, 480, 360, TRUE).unwrap();
            SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_VSCROLL,
                WPARAM(7),
                LPARAM(0),
            );
            SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_HSCROLL,
                WPARAM(7),
                LPARAM(0),
            );
        }
        assert!(state.borrow().controls.scroll_y > 0);
        assert!(state.borrow().controls.scroll_x > 0);
        write_preview_bitmap(hwnd, &directory.join("settings-small-workarea.bmp"));
        unsafe {
            MoveWindow(
                hwnd,
                original.left,
                original.top,
                original.right - original.left,
                original.bottom - original.top,
                TRUE,
            )
            .unwrap();
        }
        unsafe {
            SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_VSCROLL,
                WPARAM(6),
                LPARAM(0),
            );
            SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_HSCROLL,
                WPARAM(6),
                LPARAM(0),
            );
        }
        assert_eq!(state.borrow().controls.scroll_y, 0);
        assert_eq!(state.borrow().controls.scroll_x, 0);
        show_category(state, 0);
    }

    fn assert_owned_recording(hwnd: HWND, state: &RefCell<SettingsUiState>) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState};
        use windows::Win32::UI::WindowsAndMessaging::WM_KEYUP;
        struct KeyboardRestore([u8; 256]);
        impl Drop for KeyboardRestore {
            fn drop(&mut self) {
                unsafe {
                    let _ = SetKeyboardState(&self.0);
                }
            }
        }
        let mut original = [0; 256];
        unsafe {
            GetKeyboardState(&mut original).unwrap();
        }
        let _restore = KeyboardRestore(original);
        show_category(state, 2);
        let c = state.borrow().controls;
        let send = |index: usize, key: u16, mods: u8, down: bool| {
            let mut keys = [0u8; 256];
            for (vk, bit) in [(0x11, 1), (0x12, 2), (0x10, 4), (0x5b, 8)] {
                if mods & bit != 0 {
                    keys[vk] = 0x80;
                }
            }
            unsafe {
                SetKeyboardState(&keys).unwrap();
            }
            let message = MSG {
                hwnd: c.shortcuts[index],
                message: if down { WM_KEYDOWN } else { WM_KEYUP },
                wParam: WPARAM(key as usize),
                ..Default::default()
            };
            preprocess_settings_key(hwnd, state, &message)
        };
        let begin = |index: usize| unsafe {
            SendMessageW(
                hwnd,
                WM_COMMAND,
                WPARAM(SHORTCUT_IDS[index] as usize),
                LPARAM(0),
            );
        };
        let text = |control| {
            let mut buffer = [0; 256];
            let len = unsafe { GetWindowTextW(control, &mut buffer) } as usize;
            String::from_utf16(&buffer[..len]).unwrap()
        };
        let reset = || unsafe {
            SendMessageW(
                hwnd,
                WM_COMMAND,
                WPARAM(RESET_SHORTCUTS_ID as usize),
                LPARAM(0),
            );
        };
        let writing_hint = text(c.shortcut_hint);
        let symbol_hint = text(c.symbol_hint);
        let defaults = WritingShortcuts::default();
        select_shortcuts(c, defaults);
        select_symbol_shortcut(c, Some(crate::settings::DEFAULT_SYMBOL_SHORTCUT));
        begin(0);
        assert!(send(0, 0x33, 5, true));
        assert_eq!(read_shortcuts(c).unwrap(), defaults);
        assert!(text(c.shortcut_hint).contains("AI 扩写"));
        assert_eq!(text(c.symbol_hint), symbol_hint);
        begin(2);
        assert_eq!(text(c.shortcut_hint), writing_hint);
        assert!(send(2, 0x08, 5, true));
        assert_eq!(
            read_shortcuts(c).unwrap().expand,
            Some(WritingShortcut::new(0x08, 5))
        );
        for key in [0x08, 0x2e] {
            begin(2);
            assert!(send(2, key, 0, true));
            assert_eq!(read_shortcuts(c).unwrap().expand, None);
            assert_eq!(text(c.shortcuts[2]), "未设置");
            begin(0);
            assert!(send(0, 0x33, 5, true));
            assert_eq!(read_shortcuts(c).unwrap().draft, defaults.expand.unwrap());
            assert_eq!(text(c.shortcut_hint), writing_hint);
            reset();
            assert_eq!(read_shortcuts(c).unwrap(), defaults);
        }
        show_category(state, SYMBOL_CATEGORY_INDEX);
        begin(3);
        assert!(send(3, 0x31, 5, true));
        assert!(text(c.symbol_hint).contains("AI 帮写"));
        assert_eq!(text(c.shortcut_hint), writing_hint);
        assert_eq!(
            read_symbol_shortcut(c).unwrap(),
            Some(crate::settings::DEFAULT_SYMBOL_SHORTCUT)
        );
        begin(3);
        assert_eq!(text(c.symbol_hint), symbol_hint);
        assert!(send(3, 0x2e, 5, true));
        assert_eq!(
            read_symbol_shortcut(c).unwrap(),
            Some(WritingShortcut::new(0x2e, 5))
        );
        begin(3);
        assert!(send(3, 0x2e, 0, true));
        assert_eq!(read_symbol_shortcut(c).unwrap(), None);
        begin(3);
        assert!(send(3, 0x46, 5, true));
        assert!(text(c.symbol_hint).contains("简繁切换"));
        show_category(state, 2);
        reset();
        assert_eq!(text(c.symbol_hint), symbol_hint);
        assert_eq!(
            read_symbol_shortcut(c).unwrap(),
            Some(crate::settings::DEFAULT_SYMBOL_SHORTCUT)
        );
        begin(2);
        assert!(send(2, 0x41, 5, true));
        assert_eq!(
            read_shortcuts(c).unwrap().expand,
            Some(WritingShortcut::new(0x41, 5))
        );
        let expanded = read_shortcuts(c).unwrap();
        // Neither direction of a collision may replace the previous chords.
        begin(0);
        assert!(send(0, 0x41, 5, true));
        assert_eq!(read_shortcuts(c).unwrap(), expanded);
        begin(2);
        assert!(send(2, 0x31, 5, true));
        assert_eq!(read_shortcuts(c).unwrap(), expanded);
        for cancel in [0x1b, 0x0d, 0x09] {
            begin(2);
            assert_eq!(send(2, cancel, 0, true), cancel != 0x09);
            assert!(state.borrow().controls.recording.is_none());
            assert_eq!(read_shortcuts(c).unwrap(), expanded);
            assert_eq!(text(c.shortcut_hint), writing_hint);
        }
        select_shortcuts(c, WritingShortcuts::default());
        begin(0);
        assert!(send(0, 0x11, 1, true));
        assert!(send(0, 0x12, 3, true));
        assert!(send(0, 0x12, 1, false));
        assert!(send(0, 0x11, 0, false));
        assert_eq!(read_shortcuts(c).unwrap().draft, WritingShortcut::new(0, 3));
        begin(1);
        assert!(send(1, 0x20, 1, true));
        assert_eq!(
            read_shortcuts(c).unwrap().polish,
            WritingShortcuts::default().polish
        );
        for (key, mods) in [(0x41, 9), (0xba, 6)] {
            begin(0);
            assert!(send(0, key, mods, true));
            assert_eq!(
                read_shortcuts(c).unwrap().draft,
                WritingShortcut::new(key, mods)
            );
        }
        let confirmed = read_shortcuts(c).unwrap();
        for (key, mods) in [(0x20, 1), (0x73, 2), (0x46, 5), (0x1b, 0), (0x0d, 0)] {
            begin(0);
            assert!(send(0, key, mods, true));
            assert_eq!(read_shortcuts(c).unwrap(), confirmed);
        }
        begin(0);
        assert!(!send(0, 0x09, 0, true));
        assert!(state.borrow().controls.recording.is_none());
        assert_eq!(read_shortcuts(c).unwrap(), confirmed);
        select_shortcuts(c, WritingShortcuts::default());
    }

    fn assert_owned_keyboard_route(hwnd: HWND, state: &RefCell<SettingsUiState>, directory: &Path) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, VK_SPACE, VK_TAB};
        use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, CB_SHOWDROPDOWN, PM_REMOVE};
        let controls = state.borrow().controls;
        assert_owned_small_window_focus(hwnd, state, directory);
        assert_owned_queued_recording(hwnd, state, directory);
        let key_message = |target, key: u16| MSG {
            hwnd: target,
            message: WM_KEYDOWN,
            wParam: WPARAM(key as usize),
            ..Default::default()
        };
        let pop_command = || {
            let mut command = MSG::default();
            assert!(
                unsafe { PeekMessageW(&mut command, hwnd, WM_COMMAND, WM_COMMAND, PM_REMOVE) }
                    .as_bool()
            );
            command
        };
        // Invoke the exact pre-dialog production helper, inspect its posted
        // WM_COMMAND without dispatching save or the destructive confirmation.
        for (target, expected) in [
            (controls.cancel_button, CANCEL_BUTTON_ID),
            (controls.clear_learning, CLEAR_LEARNING_ID),
            (controls.backup, BACKUP_ID),
            (controls.restore, RESTORE_ID),
            (controls.import_domain, IMPORT_DOMAIN_ID),
            (controls.export_domain, EXPORT_DOMAIN_ID),
            (controls.page_edit, SAVE_BUTTON_ID),
            (controls.save_button, SAVE_BUTTON_ID),
            (controls.categories[2], CATEGORY_ID + 2),
            (controls.reset_shortcuts, RESET_SHORTCUTS_ID),
            (controls.shortcuts[2], EXPAND_SHORTCUT_ID),
            (controls.online_settings, 390),
            (controls.model_api_settings, 392),
            (controls.restore_send_confirmation, 391),
        ] {
            if [
                controls.clear_learning,
                controls.backup,
                controls.restore,
                controls.import_domain,
                controls.export_domain,
            ]
            .contains(&target)
            {
                show_category(state, 3);
            } else if target == controls.reset_shortcuts || target == controls.shortcuts[2] {
                show_category(state, 2);
            } else if target == controls.online_settings
                || target == controls.model_api_settings
                || target == controls.restore_send_confirmation
            {
                show_category(state, 1);
            } else {
                show_category(state, 0);
            }
            let _ = unsafe { SetFocus(target) };
            let key = key_message(target, VK_RETURN.0);
            assert_eq!(
                settings_key_route(hwnd, state, &key),
                SettingsKeyRoute::Command(expected)
            );
            assert!(preprocess_settings_key(hwnd, state, &key));
            let command = pop_command();
            assert_eq!(command.wParam.0 & 0xffff, expected as usize);
            assert_eq!(command.wParam.0 >> 16, BN_CLICKED as usize);
            assert!(!directory.join("settings.json").exists());
            assert!(!directory.join("dictionary.json").exists());
        }
        for key in [VK_TAB.0, VK_SPACE.0] {
            let message = key_message(controls.page_edit, key);
            assert_eq!(
                settings_key_route(hwnd, state, &message),
                SettingsKeyRoute::Dialog
            );
            assert!(!preprocess_settings_key(hwnd, state, &message));
        }
        let foreign = key_message(HWND::default(), VK_RETURN.0);
        assert!(!preprocess_settings_key(hwnd, state, &foreign));
        // Both combos retain native Enter/Esc while expanded. Enable the
        // fixture's empty-domain combo only for exercising its native popup.
        for combo in [
            controls.theme_combo,
            controls.skin_combo,
            controls.domain_combo,
            controls.script_combo,
        ] {
            show_category(
                state,
                if combo == controls.domain_combo {
                    3
                } else if controls.shortcuts.contains(&combo) {
                    2
                } else {
                    0
                },
            );
            let _ = unsafe { EnableWindow(combo, TRUE) };
            for key in [VK_RETURN.0, VK_ESCAPE.0] {
                unsafe {
                    SendMessageW(combo, CB_SHOWDROPDOWN, WPARAM(1), LPARAM(0));
                }
                assert!(theme_dropdown_open(state));
                let message = key_message(combo, key);
                assert_eq!(
                    settings_key_route(hwnd, state, &message),
                    SettingsKeyRoute::NativeDropdown
                );
                assert!(preprocess_settings_key(hwnd, state, &message));
                let mut command = MSG::default();
                // Selection notifications are allowed, but never IDOK/IDCANCEL.
                while unsafe { PeekMessageW(&mut command, hwnd, WM_COMMAND, WM_COMMAND, PM_REMOVE) }
                    .as_bool()
                {
                    assert!(!matches!(
                        (command.wParam.0 & 0xffff) as i32,
                        SAVE_BUTTON_ID | CANCEL_BUTTON_ID | CLEAR_LEARNING_ID
                    ));
                }
                unsafe {
                    SendMessageW(combo, CB_SHOWDROPDOWN, WPARAM(0), LPARAM(0));
                }
            }
        }
        let escape = key_message(controls.page_edit, VK_ESCAPE.0);
        assert!(preprocess_settings_key(hwnd, state, &escape));
        assert_eq!(pop_command().wParam.0 & 0xffff, CANCEL_BUTTON_ID as usize);
        let close = key_message(controls.cancel_button, VK_RETURN.0);
        assert!(preprocess_settings_key(hwnd, state, &close));
        let close_command = pop_command();
        unsafe {
            DispatchMessageW(&close_command);
        }
        assert!(!window_is_owned(hwnd, state));
        assert!(!directory.join("settings.json").exists());
        assert!(!directory.join("dictionary.json").exists());
        assert!(!preprocess_settings_key(hwnd, state, &close));
    }

    fn assert_owned_queued_recording(
        hwnd: HWND,
        state: &RefCell<SettingsUiState>,
        directory: &Path,
    ) {
        use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, PM_REMOVE};
        show_category(state, 2);
        let c = state.borrow().controls;
        let original = read_shortcuts(c).unwrap();
        // Only post to our own HWNDs. Use the production loop's ordering:
        // recording/Enter routing first, native dialog navigation second.
        let pump = || {
            let mut message = MSG::default();
            let mut count = 0;
            while unsafe { PeekMessageW(&mut message, hwnd, 0, 0, PM_REMOVE) }.as_bool() {
                count += 1;
                assert!(count < 1000, "owned queue did not settle");
                if message.message == WM_COMMAND {
                    assert!(
                        !matches!(
                            (message.wParam.0 & 0xffff) as i32,
                            SAVE_BUTTON_ID | CANCEL_BUTTON_ID | CLEAR_LEARNING_ID
                        ),
                        "recording must not post a save, close or destructive command"
                    );
                }
                if !preprocess_settings_key(hwnd, state, &message)
                    && !unsafe { IsDialogMessageW(hwnd, &message) }.as_bool()
                {
                    unsafe {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                ensure_settings_focus_visible(hwnd, state);
            }
            assert!(count > 0, "queued recording selector must consume messages");
        };
        for activate_by_enter in [false, true] {
            for cancel in [0x1b, 0x0d, 0x09] {
                let _ = unsafe { SetFocus(c.shortcuts[0]) };
                unsafe {
                    if activate_by_enter {
                        PostMessageW(c.shortcuts[0], WM_KEYDOWN, WPARAM(0x0d), LPARAM(0)).unwrap();
                    } else {
                        PostMessageW(
                            hwnd,
                            WM_COMMAND,
                            WPARAM(DRAFT_SHORTCUT_ID as usize),
                            LPARAM(c.shortcuts[0].0 as isize),
                        )
                        .unwrap();
                    }
                }
                pump();
                assert_eq!(state.borrow().controls.recording, Some(0));
                unsafe {
                    PostMessageW(c.shortcuts[0], WM_KEYDOWN, WPARAM(cancel), LPARAM(0)).unwrap();
                }
                pump();
                assert!(state.borrow().controls.recording.is_none());
                assert_eq!(read_shortcuts(c).unwrap(), original);
                assert_eq!(
                    read_control_text(c.shortcuts[0]).unwrap(),
                    original.draft.label()
                );
                assert!(!directory.join("settings.json").exists());
                assert!(!directory.join("dictionary.json").exists());
            }
        }
    }

    fn assert_owned_small_window_focus(
        hwnd: HWND,
        state: &RefCell<SettingsUiState>,
        directory: &Path,
    ) {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::ScreenToClient;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetFocus, GetKeyboardState, SetKeyboardState, VK_SHIFT, VK_TAB,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, GetWindowRect, IsWindowVisible, PeekMessageW, PM_REMOVE,
        };
        struct KeyboardState([u8; 256]);
        impl Drop for KeyboardState {
            fn drop(&mut self) {
                // Thread-local state only: never synthesize or inject a system key.
                let _ = unsafe { SetKeyboardState(&self.0) };
            }
        }
        let mut keys = [0u8; 256];
        unsafe { GetKeyboardState(&mut keys).unwrap() };
        let _restore = KeyboardState(keys);
        let mut original = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut original).unwrap();
            MoveWindow(hwnd, original.left, original.top, 480, 360, TRUE).unwrap();
        }
        let c = state.borrow().controls;
        let mut visited = Vec::new();
        for (category, button) in c.categories.iter().enumerate() {
            show_category(state, category);
            let _ = unsafe { SetFocus(*button) };
            for backwards in [false, true] {
                keys[VK_SHIFT.0 as usize] = if backwards { 0x80 } else { 0 };
                unsafe { SetKeyboardState(&keys).unwrap() };
                for _ in 0..24 {
                    let message = MSG {
                        hwnd: unsafe { GetFocus() },
                        message: WM_KEYDOWN,
                        wParam: WPARAM(VK_TAB.0 as usize),
                        ..Default::default()
                    };
                    assert!(!preprocess_settings_key(hwnd, state, &message));
                    assert!(unsafe { IsDialogMessageW(hwnd, &message) }.as_bool());
                    ensure_settings_focus_visible(hwnd, state);
                    let focused = unsafe { GetFocus() };
                    assert!(unsafe { IsWindowVisible(focused) }.as_bool());
                    visited.push(focused);
                    let mut rect = RECT::default();
                    let mut client = RECT::default();
                    unsafe {
                        GetWindowRect(focused, &mut rect).unwrap();
                        GetClientRect(hwnd, &mut client).unwrap();
                    }
                    let mut origin = POINT {
                        x: rect.left,
                        y: rect.top,
                    };
                    assert!(unsafe { ScreenToClient(hwnd, &mut origin) }.as_bool());
                    assert!(
                        origin.x >= 0 && origin.y >= 0
                            && origin.x + rect.right - rect.left <= client.right
                            && origin.y + rect.bottom - rect.top <= client.bottom,
                        "category={category}, backwards={backwards}, focus={}, origin={origin:?}, rect={rect:?}, client={client:?}",
                        unsafe { GetDlgCtrlID(focused) }
                    );
                    let mut command = MSG::default();
                    while unsafe {
                        PeekMessageW(&mut command, hwnd, WM_COMMAND, WM_COMMAND, PM_REMOVE)
                    }
                    .as_bool()
                    {
                        assert!(
                            !matches!(
                                (command.wParam.0 & 0xffff) as i32,
                                SAVE_BUTTON_ID | CLEAR_LEARNING_ID
                            ),
                            "Tab must not save or clear"
                        );
                    }
                }
            }
        }
        for target in c.categories.into_iter().chain([
            c.online_ai,
            c.page_edit,
            c.skin_combo,
            c.theme_combo,
            c.script_combo,
            c.enter_literal,
            c.arrows_edit,
            c.script_shortcut,
            c.save_button,
            c.cancel_button,
            c.reset_shortcuts,
            c.shortcuts[0],
            c.shortcuts[1],
            c.shortcuts[2],
            c.backup,
            c.restore,
            c.import_domain,
            c.pause_history,
            c.online_settings,
            c.model_api_settings,
            c.ai_correction,
            c.ai_scope_compatibility,
            c.restore_send_confirmation,
        ]) {
            assert!(
                visited.contains(&target),
                "native traversal missed {}",
                unsafe { GetDlgCtrlID(target) }
            );
        }
        assert!(!directory.join("settings.json").exists());
        assert!(!directory.join("dictionary.json").exists());
        write_preview_bitmap(hwnd, &directory.join("settings-small-tab-focus.bmp"));
        unsafe {
            MoveWindow(
                hwnd,
                original.left,
                original.top,
                original.right - original.left,
                original.bottom - original.top,
                TRUE,
            )
            .unwrap();
        }
        show_category(state, 0);
    }

    fn write_preview_bitmap(hwnd: HWND, path: &Path) {
        use windows::Win32::Graphics::Gdi::*;
        #[link(name = "user32")]
        extern "system" {
            fn PrintWindow(hwnd: *mut c_void, dc: *mut c_void, flags: u32) -> i32;
        }
        unsafe {
            let mut rect = RECT::default();
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect).unwrap();
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let dc = CreateCompatibleDC(HDC::default());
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
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, HGDIOBJ::from(bitmap));
            let rendered = PrintWindow(hwnd.0, dc.0, 1); // PW_CLIENTONLY
            if path.file_name().is_some_and(|name| name == "settings.bmp") {
                let dpi = GetDpiForWindow(hwnd).max(BASE_DPI);
                for top in [352, 404] {
                    let left = scaled(28, dpi);
                    let y = scaled(top, dpi);
                    for x in [left, left + scaled(132, dpi) - 1] {
                        for corner in [y, y + scaled(38, dpi) - 1] {
                            assert_eq!(GetPixel(dc, x, corner), BACKGROUND);
                        }
                    }
                    assert_eq!(
                        GetPixel(dc, left + scaled(6, dpi), y + scaled(12, dpi)),
                        WHITE
                    );
                }
            }
            let byte_count = (width * height * 4) as usize;
            let mut bytes = Vec::with_capacity(54 + byte_count);
            bytes.extend_from_slice(b"BM");
            bytes.extend_from_slice(&((54 + byte_count) as u32).to_le_bytes());
            bytes.extend_from_slice(&[0; 4]);
            bytes.extend_from_slice(&54u32.to_le_bytes());
            bytes.extend_from_slice(std::slice::from_raw_parts(
                (&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(),
                40,
            ));
            bytes.extend_from_slice(std::slice::from_raw_parts(bits.cast::<u8>(), byte_count));
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ::from(bitmap));
            let _ = DeleteDC(dc);
            assert_ne!(rendered, 0, "PrintWindow failed");
            std::fs::write(path, bytes).unwrap();
        }
    }
}
