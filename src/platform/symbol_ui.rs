//! Special symbol (特殊符号) data, grid layout and the non-activating picker panel.
//!
//! The table lives in `data/symbols.tsv` (`category<TAB>symbol`), and the
//! emoticon (颜文字) category reuses the rows of `data/lexicon/kaomoji.tsv`
//! instead of duplicating them. Parsing and layout are platform independent so
//! they can be tested without a window station; only the panel itself is Win32.

/// Built-in table, embedded at compile time so the IME never reads data files
/// from disk during a key callback.
pub const SYMBOLS_TSV: &str = include_str!("../../data/symbols.tsv");
const KAOMOJI_TSV: &str = include_str!("../../data/lexicon/kaomoji.tsv");
/// Name of the emoticon category appended to the built-in table.
pub const KAOMOJI_CATEGORY: &str = "颜文字";

/// One named page of symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolCategory {
    pub name: String,
    pub items: Vec<String>,
}

/// Parses `category<TAB>symbol` rows, grouping by first appearance. Comment
/// lines (`#`) and blank lines are ignored, and duplicates within one category
/// are kept once.
pub fn parse_symbols(tsv: &str) -> Vec<SymbolCategory> {
    let mut categories: Vec<SymbolCategory> = Vec::new();
    for line in tsv.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let (Some(name), Some(symbol)) = (fields.next(), fields.next()) else {
            continue;
        };
        let name = name.trim();
        let symbol = symbol.trim();
        if name.is_empty() || symbol.is_empty() {
            continue;
        }
        match categories.iter_mut().position(|c| c.name == name) {
            Some(index) => {
                if !categories[index].items.iter().any(|item| item == symbol) {
                    categories[index].items.push(symbol.to_owned());
                }
            }
            None => categories.push(SymbolCategory {
                name: name.to_owned(),
                items: vec![symbol.to_owned()],
            }),
        }
    }
    categories
}

/// Extracts the emoticon texts from the `reading<TAB>text<TAB>weight` table.
pub fn parse_kaomoji(tsv: &str) -> Vec<String> {
    let mut items = Vec::new();
    for line in tsv.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let (Some(_reading), Some(text)) = (fields.next(), fields.next()) else {
            continue;
        };
        let text = text.trim();
        if !text.is_empty() && !items.iter().any(|item| item == text) {
            items.push(text.to_owned());
        }
    }
    items
}

/// Every category shown by the panel, emoticons last.
pub fn categories() -> Vec<SymbolCategory> {
    let mut categories = parse_symbols(SYMBOLS_TSV);
    let kaomoji = parse_kaomoji(KAOMOJI_TSV);
    if !kaomoji.is_empty() {
        categories.push(SymbolCategory {
            name: KAOMOJI_CATEGORY.to_owned(),
            items: kaomoji,
        });
    }
    categories
}

/// Integer rectangle in physical pixels, mirroring `RECT` for testability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl SymbolRect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

// Logical geometry at 96 DPI.
const PADDING: i32 = 12;
const TAB_TOP: i32 = 10;
const TAB_HEIGHT: i32 = 30;
const GRID_TOP: i32 = 50;
const CELL_WIDTH: i32 = 48;
const CELL_HEIGHT: i32 = 44;
const CELL_GAP: i32 = 6;
const COLUMNS: usize = 8;
const FOOTER_HEIGHT: i32 = 26;
const VISIBLE_ROWS: i32 = 5;

/// Preferred panel size at 96 DPI: eight columns, five rows, plus tabs/footer.
pub const PANEL_WIDTH: i32 =
    PADDING * 2 + COLUMNS as i32 * CELL_WIDTH + (COLUMNS as i32 - 1) * CELL_GAP;
pub const PANEL_HEIGHT: i32 =
    GRID_TOP + VISIBLE_ROWS * CELL_HEIGHT + (VISIBLE_ROWS - 1) * CELL_GAP + FOOTER_HEIGHT + PADDING;

/// Category tabs and the symbol cells of one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolLayout {
    pub width: i32,
    pub height: i32,
    pub dpi: i32,
    pub columns: usize,
    pub per_page: usize,
    pub page: usize,
    pub page_count: usize,
    pub item_count: usize,
    pub tabs: Vec<SymbolRect>,
    pub cells: Vec<SymbolRect>,
    pub footer_top: i32,
}

impl SymbolLayout {
    /// Category tab under a client point.
    pub fn tab_at(&self, x: i32, y: i32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.contains(x, y))
    }

    /// Page-local cell index under a client point; add `page * per_page` to get
    /// the index into the category's items.
    pub fn cell_at(&self, x: i32, y: i32) -> Option<usize> {
        self.cells.iter().position(|cell| cell.contains(x, y))
    }

    /// Index into the selected category's items for a page-local cell index.
    pub fn item_index(&self, cell: usize) -> usize {
        self.page * self.per_page + cell
    }
}

/// Page arithmetic shared by the picker panel and the settings symbol grid.
///
/// Both surfaces show a fixed number of cells per page and clamp an
/// out-of-range page to the last one, so the rule lives in one place that can
/// be tested without a window station.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolPaging {
    pub per_page: usize,
    pub page: usize,
    pub page_count: usize,
    pub item_count: usize,
}

impl SymbolPaging {
    pub fn new(item_count: usize, per_page: usize, page: usize) -> Self {
        let per_page = per_page.max(1);
        let page_count = item_count.div_ceil(per_page).max(1);
        Self {
            per_page,
            page: page.min(page_count - 1),
            page_count,
            item_count,
        }
    }

    /// Index of the first item shown on this page.
    pub fn first(&self) -> usize {
        self.page * self.per_page
    }

    /// Number of cells that carry an item on this page.
    pub fn visible(&self) -> usize {
        self.item_count
            .saturating_sub(self.first())
            .min(self.per_page)
    }

    /// Item index of a page-local cell.
    pub fn item_index(&self, cell: usize) -> usize {
        self.first() + cell
    }

    pub fn previous(&self) -> Option<usize> {
        self.page.checked_sub(1)
    }

    pub fn next(&self) -> Option<usize> {
        (self.page + 1 < self.page_count).then_some(self.page + 1)
    }
}

/// Computes the tab strip and the symbol grid of one page. The grid never
/// exceeds `columns * rows` cells, so a long category (emoticons) pages instead
/// of growing the window.
pub fn layout(
    width: i32,
    height: i32,
    dpi: i32,
    tab_count: usize,
    item_count: usize,
    page: usize,
) -> SymbolLayout {
    let dpi = if dpi <= 0 { 96 } else { dpi };
    let px = |value: i32| (value * dpi + 48) / 96;
    let width = width.max(1);
    let height = height.max(1);
    let pad = px(PADDING);
    let gap = px(CELL_GAP);
    let tab_top = px(TAB_TOP);
    let tab_height = px(TAB_HEIGHT);
    let grid_top = px(GRID_TOP);
    let footer = px(FOOTER_HEIGHT);
    let cell_height = px(CELL_HEIGHT).max(1);

    let tab_count = tab_count.max(1);
    let tab_area = (width - pad * 2).max(1);
    let tab_width = tab_area / tab_count as i32;
    let tabs = (0..tab_count)
        .map(|index| {
            let left = pad + index as i32 * tab_width;
            let right = if index + 1 == tab_count {
                pad + tab_area
            } else {
                left + tab_width
            };
            SymbolRect {
                left,
                top: tab_top,
                right,
                bottom: tab_top + tab_height,
            }
        })
        .collect::<Vec<_>>();

    let columns = COLUMNS;
    let cell_width = ((width - pad * 2 - gap * (columns as i32 - 1)) / columns as i32).max(1);
    let available = (height - grid_top - footer - pad + gap).max(1);
    let rows = (((available + gap) / (cell_height + gap)).max(1)) as usize;
    let paging = SymbolPaging::new(item_count, columns * rows, page);
    let per_page = paging.per_page;
    let page_count = paging.page_count;
    let page = paging.page;
    let visible = paging.visible();
    let cells = (0..visible)
        .map(|index| {
            let column = index % columns;
            let row = index / columns;
            let left = pad + column as i32 * (cell_width + gap);
            let top = grid_top + row as i32 * (cell_height + gap);
            SymbolRect {
                left,
                top,
                right: left + cell_width,
                bottom: top + cell_height,
            }
        })
        .collect();

    SymbolLayout {
        width,
        height,
        dpi,
        columns,
        per_page,
        page,
        page_count,
        item_count,
        tabs,
        cells,
        footer_top: height - footer,
    }
}

#[cfg(target_os = "windows")]
mod panel {
    use super::{categories, layout, SymbolCategory, SymbolLayout};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    use windows::{
        core::{w, PCWSTR},
        Win32::{
            Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM},
            Graphics::Gdi::*,
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                HiDpi::{GetDpiForSystem, GetDpiForWindow},
                Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
                WindowsAndMessaging::*,
            },
        },
    };

    /// Called once with the chosen symbol. Returning an error keeps the panel closed.
    pub type PickCallback = Box<dyn Fn(&str) -> Result<(), String>>;

    const CLASS: PCWSTR = w!("Flower.SymbolPanel.050");
    const BACKGROUND: COLORREF = COLORREF(0x00f5f9fb);
    const CELL_BACKGROUND: COLORREF = COLORREF(0x00ffffff);
    const TAB_BACKGROUND: COLORREF = COLORREF(0x00eceeea);
    const TEXT_COLOR: COLORREF = COLORREF(0x002c1b33);
    const MUTED: COLORREF = COLORREF(0x0065717b);
    const ACCENT: COLORREF = COLORREF(0x00135d69);
    const WHITE: COLORREF = COLORREF(0x00ffffff);
    const FONT_FACE: PCWSTR = w!("Microsoft YaHei UI");

    struct State {
        hwnd: Cell<HWND>,
        categories: Vec<SymbolCategory>,
        selected: Cell<usize>,
        page: Cell<usize>,
        pick: RefCell<Option<PickCallback>>,
        /// Page-local cell captured on mouse-down, picked on mouse-up.
        pressed: Cell<Option<usize>>,
        open: Cell<bool>,
        symbol_font: Cell<HFONT>,
        tab_font: Cell<HFONT>,
    }

    impl Drop for State {
        fn drop(&mut self) {
            unsafe {
                for font in [self.symbol_font.get(), self.tab_font.get()] {
                    if !font.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ::from(font));
                    }
                }
            }
        }
    }

    /// Thread-affine owner of the popup. Dropping it closes the window.
    pub struct SymbolPanel {
        state: Rc<State>,
    }

    impl SymbolPanel {
        pub fn hwnd(&self) -> HWND {
            self.state.hwnd.get()
        }

        pub fn is_open(&self) -> bool {
            self.state.open.get() && !self.hwnd().is_invalid()
        }

        pub fn close(&mut self) {
            close(&self.state);
        }

        /// Re-shows and re-captures the mouse after it lost capture or focus.
        pub fn show(&self) {
            if self.is_open() {
                unsafe {
                    let _ = ShowWindow(self.hwnd(), SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        self.hwnd(),
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    let _ = SetCapture(self.hwnd());
                }
            }
        }
    }

    impl Drop for SymbolPanel {
        fn drop(&mut self) {
            close(&self.state);
        }
    }

    fn close(state: &Rc<State>) {
        if !state.open.replace(false) {
            return;
        }
        state.pressed.set(None);
        state.pick.borrow_mut().take();
        let hwnd = state.hwnd.replace(HWND::default());
        if !hwnd.is_invalid() {
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    fn current_layout(state: &State) -> SymbolLayout {
        let category = state.selected.get();
        let items = state
            .categories
            .get(category)
            .map_or(0, |category| category.items.len());
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(state.hwnd.get(), &mut rect) };
        let dpi = if state.hwnd.get().is_invalid() {
            96
        } else {
            unsafe { GetDpiForWindow(state.hwnd.get()) as i32 }.max(96)
        };
        layout(
            rect.right - rect.left,
            rect.bottom - rect.top,
            dpi,
            state.categories.len(),
            items,
            state.page.get(),
        )
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    unsafe fn fill(dc: HDC, rect: &RECT, color: COLORREF) {
        let brush = CreateSolidBrush(color);
        if !brush.is_invalid() {
            let _ = FillRect(dc, rect, brush);
            let _ = DeleteObject(HGDIOBJ::from(brush));
        }
    }

    fn to_rect(rect: &super::SymbolRect) -> RECT {
        RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    fn draw_centered(dc: HDC, text: &str, rect: &super::SymbolRect) {
        let mut buffer = wide(text);
        if buffer.is_empty() {
            return;
        }
        let mut target = to_rect(rect);
        unsafe {
            let buffer = buffer.as_mut_slice();
            DrawTextW(
                dc,
                buffer,
                &mut target,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    fn draw_label(dc: HDC, text: &str, rect: &RECT, format: DRAW_TEXT_FORMAT) {
        let mut buffer = wide(text);
        if buffer.is_empty() {
            return;
        }
        let mut target = *rect;
        unsafe {
            let buffer = buffer.as_mut_slice();
            DrawTextW(dc, buffer, &mut target, format | DT_NOPREFIX);
        }
    }

    fn paint(state: &State, dc: HDC) {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(state.hwnd.get(), &mut client);
        }
        let region = super::SymbolRect {
            left: client.left,
            top: client.top,
            right: client.right,
            bottom: client.bottom,
        };
        let layout = current_layout(state);
        let selected = state.selected.get();
        unsafe {
            let saved = SaveDC(dc);
            SetBkMode(dc, TRANSPARENT);
            fill(dc, &client, BACKGROUND);

            let symbol_font = state.symbol_font.get();
            let tab_font = state.tab_font.get();

            for (index, tab) in layout.tabs.iter().enumerate() {
                fill(
                    dc,
                    &to_rect(tab),
                    if index == selected {
                        ACCENT
                    } else {
                        TAB_BACKGROUND
                    },
                );
                if !tab_font.is_invalid() {
                    let previous = SelectObject(dc, tab_font);
                    SetTextColor(dc, if index == selected { WHITE } else { MUTED });
                    let name = state
                        .categories
                        .get(index)
                        .map_or("", |category| category.name.as_str());
                    draw_centered(dc, name, tab);
                    let _ = SelectObject(dc, previous);
                }
            }

            if !symbol_font.is_invalid() {
                let previous = SelectObject(dc, symbol_font);
                SetTextColor(dc, TEXT_COLOR);
                if let Some(category) = state.categories.get(selected) {
                    for (cell, rect) in layout.cells.iter().enumerate() {
                        fill(dc, &to_rect(rect), CELL_BACKGROUND);
                        let Some(symbol) = category.items.get(layout.item_index(cell)) else {
                            continue;
                        };
                        // Long emoticons are shrunk by clipping: the cell is small
                        // enough that a full kaomoji still reads as one glyph run.
                        draw_centered(dc, symbol, rect);
                    }
                }
                let _ = SelectObject(dc, previous);
            }

            if !tab_font.is_invalid() {
                let previous = SelectObject(dc, tab_font);
                SetTextColor(dc, MUTED);
                let pad = super::PADDING * layout.dpi / 96;
                let footer = RECT {
                    left: pad,
                    top: layout.footer_top,
                    right: region.right - pad,
                    bottom: client.bottom,
                };
                let hint = if layout.page_count > 1 {
                    format!(
                        "滚轮翻页  {}/{}  ·  Esc 或点击面板外关闭",
                        layout.page + 1,
                        layout.page_count
                    )
                } else {
                    "Esc 或点击面板外关闭".to_owned()
                };
                draw_label(dc, &hint, &footer, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let _ = SelectObject(dc, previous);
            }

            let _ = RestoreDC(dc, saved);
        }
    }

    fn point(lparam: LPARAM) -> (i32, i32) {
        let x = (lparam.0 & 0xffff) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
        (x, y)
    }

    fn inside_client(hwnd: HWND, x: i32, y: i32) -> bool {
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        x >= client.left && x < client.right && y >= client.top && y < client.bottom
    }

    /// A symbol click: close the panel first so the TSF edit session runs
    /// against the host caret, not against a focused popup.
    fn pick(state: &Rc<State>, cell: usize) {
        let layout = current_layout(state);
        let selected = state.selected.get();
        let text = state
            .categories
            .get(selected)
            .and_then(|category| category.items.get(layout.item_index(cell)))
            .cloned();
        let Some(text) = text else {
            return;
        };
        let callback = state.pick.borrow_mut().take();
        close(state);
        if let Some(callback) = callback {
            let _ = callback(&text);
        }
    }

    unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_NCCREATE {
            let create = &*(lp.0 as *const CREATESTRUCTW);
            let state = &*(create.lpCreateParams as *const Rc<State>);
            let raw = Rc::into_raw(Rc::clone(state));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as crate::platform::WindowLong);
            state.hwnd.set(hwnd);
        }
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if raw.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        Rc::increment_strong_count(raw);
        let state = Rc::from_raw(raw);
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                if !dc.is_invalid() {
                    paint(&state, dc);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = point(lp);
                if !inside_client(hwnd, x, y) {
                    close(&state);
                    return LRESULT(0);
                }
                let layout = current_layout(&state);
                if let Some(tab) = layout.tab_at(x, y) {
                    state.pressed.set(None);
                    if state.selected.get() != tab {
                        state.selected.set(tab);
                        state.page.set(0);
                        let _ = InvalidateRect(hwnd, None, TRUE);
                    }
                } else {
                    state.pressed.set(layout.cell_at(x, y));
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let pending = state.pressed.take();
                let (x, y) = point(lp);
                if !inside_client(hwnd, x, y) {
                    close(&state);
                    return LRESULT(0);
                }
                if let Some(cell) = pending {
                    let layout = current_layout(&state);
                    if layout.cell_at(x, y) == Some(cell) {
                        pick(&state, cell);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) as u16 as i16) as i32;
                if delta != 0 {
                    let layout = current_layout(&state);
                    let page = state.page.get() as i32 - delta.signum();
                    let page = page.clamp(0, layout.page_count as i32 - 1) as usize;
                    if page != state.page.get() {
                        state.page.set(page);
                        let _ = InvalidateRect(hwnd, None, TRUE);
                    }
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                // Clicking anywhere outside the panel (another window steals
                // the capture) dismisses it, exactly like a menu.
                if state.open.get() {
                    close(&state);
                }
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 as u16 == 0x1b => {
                close(&state);
                LRESULT(0)
            }
            WM_CLOSE => {
                close(&state);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                state.hwnd.set(HWND::default());
                state.pressed.set(None);
                state.pick.borrow_mut().take();
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Rc::from_raw(raw));
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    fn placement(anchor: RECT, work: RECT, width: i32, height: i32) -> (i32, i32, i32, i32) {
        let width = width.min((work.right - work.left).max(1));
        let height = height.min((work.bottom - work.top).max(1));
        let x = anchor
            .left
            .clamp(work.left, (work.right - width).max(work.left));
        let y = if anchor.bottom + 8 + height <= work.bottom {
            anchor.bottom + 8
        } else {
            anchor.top - height - 8
        }
        .clamp(work.top, (work.bottom - height).max(work.top));
        (x, y, width, height)
    }

    fn create_font(dpi: i32, height: i32) -> HFONT {
        let logical = if dpi <= 0 { 96 } else { dpi };
        unsafe {
            CreateFontW(
                -(height * logical / 96).max(1),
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
        }
    }

    /// Creates the picker above or below `anchor` (typically the caret rectangle).
    pub fn open_panel(anchor: RECT, pick: PickCallback) -> Result<SymbolPanel, String> {
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None).map_err(|_| "无法创建符号面板。")?.0);
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let dpi = (GetDpiForSystem() as i32).max(96);
            let state = Rc::new(State {
                hwnd: Cell::new(HWND::default()),
                categories: categories(),
                selected: Cell::new(0),
                page: Cell::new(0),
                pick: RefCell::new(Some(pick)),
                pressed: Cell::new(None),
                open: Cell::new(true),
                symbol_font: Cell::new(create_font(dpi, 18)),
                tab_font: Cell::new(create_font(dpi, 13)),
            });
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(
                MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST),
                &mut info,
            )
            .as_bool()
            {
                return Err("无法确定符号面板位置。".into());
            }
            let (x, y, width, height) = placement(
                anchor,
                info.rcWork,
                super::PANEL_WIDTH * dpi / 96,
                super::PANEL_HEIGHT * dpi / 96,
            );
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                CLASS,
                w!("特殊符号"),
                WS_POPUP | WS_BORDER,
                x,
                y,
                width,
                height,
                None,
                None,
                instance,
                Some(&state as *const _ as *const _),
            )
            .map_err(|_| "无法创建符号面板。")?;
            let panel = SymbolPanel {
                state: Rc::clone(&state),
            };
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, TRUE);
            Ok(panel)
        }
    }
}

#[cfg(target_os = "windows")]
pub use panel::{open_panel, PickCallback, SymbolPanel};
