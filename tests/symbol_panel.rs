//! Special symbol (特殊符号) table, picker layout and its configurable shortcut.
//!
//! Nothing here touches a real window: the picker's data, grid geometry and
//! shortcut settings are platform independent, so a click can be simulated by
//! hit-testing the computed cell rectangles.

use flower::platform::symbol_ui::SymbolPaging;
use flower::platform::symbol_ui::{
    categories, layout, parse_kaomoji, parse_symbols, SymbolRect, KAOMOJI_CATEGORY, PANEL_HEIGHT,
    PANEL_WIDTH, SYMBOLS_TSV,
};
use flower::settings::{
    Settings, WritingShortcut, WritingShortcuts, DEFAULT_SYMBOL_SHORTCUT, SHORTCUT_CTRL,
    SHORTCUT_SHIFT,
};

fn center(rect: &SymbolRect) -> (i32, i32) {
    ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)
}

#[test]
fn builtin_table_offers_the_expected_categories_and_symbols() {
    let parsed = parse_symbols(SYMBOLS_TSV);
    assert!(parsed.len() >= 8, "only {} categories", parsed.len());
    for name in [
        "常用标点",
        "数学",
        "货币",
        "箭头",
        "制表/线框",
        "序号",
        "单位/度数",
        "版权/特殊",
    ] {
        let category = parsed
            .iter()
            .find(|category| category.name == name)
            .unwrap_or_else(|| panic!("missing category {name}"));
        assert!(
            category.items.len() >= 15,
            "{name} has only {} symbols",
            category.items.len()
        );
    }
    let punctuation = &parsed[0];
    assert!(punctuation.items.iter().any(|symbol| symbol == "，"));
    assert!(parsed
        .iter()
        .any(|category| category.name == "箭头" && category.items.iter().any(|s| s == "→")));

    // No duplicate symbol inside one category, no empty or multi-line item.
    for category in &parsed {
        let mut seen = std::collections::HashSet::new();
        for symbol in &category.items {
            assert!(
                !symbol.is_empty() && !symbol.contains('\n') && !symbol.contains('\t'),
                "{}: {symbol:?}",
                category.name
            );
            assert!(
                seen.insert(symbol.as_str()),
                "{}: duplicate {symbol:?}",
                category.name
            );
        }
    }
}

#[test]
fn emoticon_category_reuses_the_emoticon_table() {
    let all = categories();
    assert_eq!(
        all.last().map(|category| category.name.as_str()),
        Some(KAOMOJI_CATEGORY),
        "emoticons stay the last category"
    );
    let kaomoji = all
        .iter()
        .find(|category| category.name == KAOMOJI_CATEGORY)
        .unwrap();
    assert!(kaomoji.items.len() >= 100, "{}", kaomoji.items.len());
    assert!(kaomoji.items.iter().any(|text| text == "(●'◡'●)"));
    // The category is not duplicated in the static table.
    assert_eq!(
        all.iter()
            .filter(|category| category.name == KAOMOJI_CATEGORY)
            .count(),
        1
    );
    let mut names: Vec<&str> = all.iter().map(|category| category.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), all.len(), "category names are unique");
}

#[test]
fn parsing_skips_comments_blank_and_malformed_rows() {
    let parsed = parse_symbols(
        "# header\n\n数学\t±\n数学\t±\n箭头\t→\nno-tab-row\n\tno-category\ncategory-without-symbol\t\n",
    );
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].name, "数学");
    assert_eq!(parsed[0].items, vec!["±"]);
    assert_eq!(parsed[1].name, "箭头");
    assert_eq!(parsed[1].items, vec!["→"]);

    let emoticons =
        parse_kaomoji("# c\nxixi\t(^▽^)\t120\nxixi\t(^▽^)\t100\nkaixin\t(｡◕‿◕｡)\t120\n");
    assert_eq!(emoticons, vec!["(^▽^)", "(｡◕‿◕｡)"]);
}

#[test]
fn grid_layout_hits_only_visible_cells_and_pages_long_categories() {
    let grid = layout(PANEL_WIDTH, PANEL_HEIGHT, 96, 9, 24, 0);
    assert_eq!(grid.tabs.len(), 9, "one tab per category");
    assert_eq!(grid.per_page, 40, "8 columns x 5 rows");
    assert_eq!(grid.cells.len(), 24);
    assert_eq!(grid.page_count, 1);

    for (index, tab) in grid.tabs.iter().enumerate() {
        assert!(tab.right > tab.left && tab.bottom > tab.top, "{tab:?}");
        let (x, y) = center(tab);
        assert_eq!(grid.tab_at(x, y), Some(index));
    }
    // A click in the gap between two tabs selects nothing.
    let gap = grid.tabs[1].left - 1;
    assert_eq!(grid.tab_at(gap, grid.tabs[1].top + 4), Some(0));

    for (index, cell) in grid.cells.iter().enumerate() {
        let (x, y) = center(cell);
        assert_eq!(grid.cell_at(x, y), Some(index), "cell {index}");
        assert!(cell.right <= grid.width && cell.bottom <= grid.height);
    }
    // Footer and padding are not clickable.
    assert_eq!(grid.cell_at(4, grid.footer_top + 4), None);
    assert_eq!(grid.cell_at(4, 4), None);
    assert_eq!(grid.tab_at(4, 4), None);
    // Neighbouring cells never overlap.
    for (index, a) in grid.cells.iter().enumerate() {
        for b in &grid.cells[index + 1..] {
            assert!(
                a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top,
                "cells overlap: {a:?} {b:?}"
            );
        }
    }

    // A long category pages instead of growing the window.
    let second = layout(PANEL_WIDTH, PANEL_HEIGHT, 96, 9, 168, 1);
    assert_eq!(second.page_count, 5);
    assert_eq!(second.page, 1);
    assert_eq!(second.cells.len(), 40);
    assert_eq!(second.item_index(0), 40);
    assert_eq!(second.item_index(39), 79);
    let last = layout(PANEL_WIDTH, PANEL_HEIGHT, 96, 9, 168, 99);
    assert_eq!(last.page, 4, "out of range pages clamp to the last page");
    assert_eq!(last.item_index(0), 160);
    assert_eq!(last.cells.len(), 8);
}

#[test]
fn grid_layout_scales_with_dpi_inside_the_client_rect() {
    for dpi in [96, 120, 144, 192] {
        let grid = layout(
            PANEL_WIDTH * dpi / 96,
            PANEL_HEIGHT * dpi / 96,
            dpi,
            9,
            24,
            0,
        );
        assert_eq!(grid.dpi, dpi);
        assert_eq!(grid.per_page, 40, "dpi {dpi}");
        for rect in grid.tabs.iter().chain(grid.cells.iter()) {
            assert!(rect.left >= 0 && rect.top >= 0, "{dpi}: {rect:?}");
            assert!(
                rect.right <= grid.width && rect.bottom <= grid.height,
                "{dpi}: {rect:?} outside {:?}x{:?}",
                grid.width,
                grid.height
            );
        }
        // Tabs stay ordered left to right and never overlap.
        for pair in grid.tabs.windows(2) {
            assert!(pair[0].right <= pair[1].left, "{dpi}: {pair:?}");
        }
    }
}

#[test]
fn settings_default_and_migrate_the_symbol_shortcut() {
    assert_eq!(DEFAULT_SYMBOL_SHORTCUT.label(), "Ctrl+Shift+H");
    let settings = Settings::default();
    assert_eq!(settings.symbol_shortcut, Some(DEFAULT_SYMBOL_SHORTCUT));
    settings.validate().unwrap();

    // Older settings files have no field; they must keep the default instead of
    // failing to load.
    let legacy: Settings = serde_json::from_str(r#"{"candidate_page_size":9}"#).unwrap();
    assert_eq!(legacy.symbol_shortcut, Some(DEFAULT_SYMBOL_SHORTCUT));

    let custom = Settings {
        symbol_shortcut: Some(WritingShortcut::new(0x4b, SHORTCUT_CTRL | SHORTCUT_SHIFT)),
        ..Settings::default()
    };
    custom.validate().unwrap();
    let wire = serde_json::to_string(&custom).unwrap();
    let restored: Settings = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored.symbol_shortcut, custom.symbol_shortcut);
    assert_eq!(restored.symbol_shortcut.unwrap().label(), "Ctrl+Shift+K");

    let disabled = Settings {
        symbol_shortcut: None,
        ..Settings::default()
    };
    disabled.validate().unwrap();
    let wire = serde_json::to_string(&disabled).unwrap();
    let restored: Settings = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored.symbol_shortcut, None);
}

#[test]
fn settings_reject_reserved_or_colliding_symbol_shortcuts() {
    let writing = WritingShortcuts::default();
    for symbol in [
        Some(writing.draft),
        Some(writing.polish),
        writing.expand,
        Some(WritingShortcut::new(0x1b, SHORTCUT_CTRL | SHORTCUT_SHIFT)),
        Some(WritingShortcut::new(0x46, SHORTCUT_CTRL | SHORTCUT_SHIFT)),
        Some(WritingShortcut::new(0x48, 0)),
    ] {
        let settings = Settings {
            symbol_shortcut: symbol,
            ..Settings::default()
        };
        assert!(
            settings.validate().is_err(),
            "{symbol:?} must not be accepted"
        );
        assert!(!writing.allows_symbol(symbol), "{symbol:?}");
    }
    for allowed in [
        None,
        Some(DEFAULT_SYMBOL_SHORTCUT),
        Some(WritingShortcut::new(0x4b, SHORTCUT_CTRL | SHORTCUT_SHIFT)),
        Some(WritingShortcut::new(0x00, SHORTCUT_CTRL | SHORTCUT_SHIFT)),
    ] {
        assert!(writing.allows_symbol(allowed), "{allowed:?}");
        Settings {
            symbol_shortcut: allowed,
            ..Settings::default()
        }
        .validate()
        .unwrap();
    }
}

#[test]
fn paging_arithmetic_matches_the_panel_grid() {
    let paging = SymbolPaging::new(168, 40, 1);
    assert_eq!(
        (
            paging.page,
            paging.page_count,
            paging.per_page,
            paging.visible()
        ),
        (1, 5, 40, 40)
    );
    assert_eq!(paging.first(), 40);
    assert_eq!(paging.item_index(0), 40);
    assert_eq!(paging.item_index(39), 79);
    assert_eq!(paging.previous(), Some(0));
    assert_eq!(paging.next(), Some(2));

    let clamped = SymbolPaging::new(168, 40, 99);
    assert_eq!(
        (clamped.page, clamped.visible(), clamped.next()),
        (4, 8, None)
    );
    let first = SymbolPaging::new(168, 40, 0);
    assert_eq!(first.previous(), None);

    let empty = SymbolPaging::new(0, 40, 3);
    assert_eq!((empty.page, empty.page_count, empty.visible()), (0, 1, 0));
    assert_eq!(empty.next(), None);
    // A zero-sized page must never divide by zero.
    assert_eq!(SymbolPaging::new(5, 0, 0).per_page, 1);
}
