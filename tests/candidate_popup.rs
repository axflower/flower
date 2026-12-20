use flower::engine::{Candidate, CompositionUpdate, EngineError, EngineRouter, Key, KeyEvent};
use flower::platform::{
    clamp_candidate_popup, position_candidate_popup, AcceptedCandidateAction, CandidatePopupAction,
    CandidatePopupError, CandidatePopupLayout, CandidatePopupModel, PopupPoint, PopupRect,
    PopupSize,
};

fn popup_update(
    preedit: &str,
    candidates: &[(&str, &str)],
    highlighted: Option<usize>,
    page: usize,
    page_count: usize,
) -> CompositionUpdate {
    CompositionUpdate {
        handled: true,
        preedit: preedit.to_owned(),
        candidates: candidates
            .iter()
            .map(|(text, comment)| Candidate::new(*text, *comment))
            .collect(),
        highlighted,
        page,
        page_count,
        ..CompositionUpdate::default()
    }
}

fn display_model() -> CandidatePopupModel {
    let mut model = CandidatePopupModel::new();
    model.apply_update(&popup_update(
        "shi",
        &[("是", "shi"), ("时", "shi")],
        Some(1),
        0,
        2,
    ));
    model
}

fn page_model(page: usize, page_count: usize) -> CandidatePopupModel {
    let mut model = CandidatePopupModel::new();
    model.apply_update(&popup_update(
        "shi",
        &[("是", "shi"), ("时", "shi")],
        Some(0),
        page,
        page_count,
    ));
    model
}

#[test]
fn snapshot_copies_the_current_page_and_is_an_immutable_clone() {
    let model = display_model();
    let snapshot = model.snapshot().expect("visible popup snapshot");

    assert_eq!(snapshot.preedit, "shi");
    assert_eq!(
        snapshot.candidates,
        vec![Candidate::new("是", "shi"), Candidate::new("时", "shi")]
    );
    assert_eq!(snapshot.highlighted, Some(1));
    assert_eq!(snapshot.page, 0);
    assert_eq!(snapshot.page_count, 2);

    let copied = snapshot.clone();
    assert_eq!(&copied, snapshot);
}

#[test]
fn unhandled_update_keeps_the_previous_snapshot() {
    let mut model = display_model();
    let previous = model.snapshot().cloned().expect("initial snapshot");
    let mut ignored = popup_update("", &[], None, 0, 0);
    ignored.handled = false;

    model.apply_update(&ignored);

    assert_eq!(model.snapshot(), Some(&previous));
}

fn assert_hides_with_revision_advance(hidden_update: CompositionUpdate) {
    let mut model = display_model();
    let previous_revision = model.snapshot().expect("initial snapshot").revision;

    model.apply_update(&hidden_update);
    assert!(!model.is_visible());
    assert_eq!(model.snapshot(), None);

    model.apply_update(&popup_update("n", &[("你", "ni")], Some(0), 0, 1));
    assert_eq!(
        model.snapshot().expect("new snapshot").revision,
        previous_revision.wrapping_add(2)
    );
}

#[test]
fn commit_cancel_and_empty_preedit_hide_the_popup() {
    let mut commit = popup_update("", &[], None, 0, 0);
    commit.commit = Some("是".to_owned());

    let mut cancel = popup_update("", &[], None, 0, 0);
    cancel.cancelled = true;

    for hidden_update in [commit, cancel, popup_update("", &[], None, 0, 0)] {
        assert_hides_with_revision_advance(hidden_update);
    }
}

#[test]
fn snapshot_discards_invalid_highlight_and_supports_empty_candidates() {
    let mut model = CandidatePopupModel::new();
    model.apply_update(&popup_update(
        "shi",
        &[("是", "shi"), ("时", "shi")],
        Some(2),
        0,
        1,
    ));
    let snapshot = model.snapshot().expect("visible popup snapshot");
    assert_eq!(snapshot.highlighted, None);

    model.apply_update(&popup_update("xyz", &[], Some(0), 0, 0));
    let snapshot = model.snapshot().expect("visible empty candidate popup");
    assert!(snapshot.candidates.is_empty());
    assert_eq!(snapshot.highlighted, None);
    assert_eq!(snapshot.page_count, 0);
}

#[test]
fn stale_revision_page_and_index_are_rejected() {
    let model = display_model();
    let snapshot = model.snapshot().expect("visible popup snapshot");
    let revision = snapshot.revision;
    let page = snapshot.page;
    let candidate_count = snapshot.candidates.len();

    assert_eq!(
        model.accept_action(&CandidatePopupAction::Select {
            revision: revision.wrapping_add(1),
            page,
            index: 0,
        }),
        Err(CandidatePopupError::StaleRevision {
            expected: revision,
            actual: revision.wrapping_add(1),
        })
    );
    assert_eq!(
        model.accept_action(&CandidatePopupAction::NextPage {
            revision,
            page: page + 1,
        }),
        Err(CandidatePopupError::StalePage {
            expected: page,
            actual: page + 1,
        })
    );
    assert_eq!(
        model.accept_action(&CandidatePopupAction::Select {
            revision,
            page,
            index: candidate_count,
        }),
        Err(CandidatePopupError::CandidateOutOfRange {
            index: candidate_count,
            candidate_count,
        })
    );
}

#[test]
fn hidden_popup_rejects_actions() {
    let mut model = display_model();
    let snapshot = model.snapshot().expect("visible popup snapshot");
    let action = CandidatePopupAction::PreviousPage {
        revision: snapshot.revision,
        page: snapshot.page,
    };
    model.hide();

    assert_eq!(
        model.accept_action(&action),
        Err(CandidatePopupError::NotVisible)
    );
}

#[test]
fn matching_selection_and_paging_actions_are_accepted_without_mutating() {
    let model = page_model(1, 3);
    let snapshot = model.snapshot().expect("visible popup snapshot");
    let revision = snapshot.revision;
    let page = snapshot.page;

    assert_eq!(
        model.accept_action(&CandidatePopupAction::Select {
            revision,
            page,
            index: 1,
        }),
        Ok(AcceptedCandidateAction::Select { page, index: 1 })
    );
    assert_eq!(
        model.accept_action(&CandidatePopupAction::PreviousPage { revision, page }),
        Ok(AcceptedCandidateAction::PreviousPage { page })
    );
    assert_eq!(
        model.accept_action(&CandidatePopupAction::NextPage { revision, page }),
        Ok(AcceptedCandidateAction::NextPage { page })
    );
    assert_eq!(model.snapshot(), Some(snapshot));
}

#[test]
fn layout_hit_test_preserves_cells_without_ghost_footer() {
    let model = page_model(1, 3);
    let snapshot = model.snapshot().expect("visible popup snapshot");
    let layout = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(800, 600));

    let header = PopupPoint {
        x: layout.preedit.left,
        y: layout.preedit.top,
    };
    assert_eq!(layout.hit_test(snapshot, header), None);
    assert_eq!(
        layout.hit_test(
            snapshot,
            PopupPoint {
                x: layout.size.width,
                y: layout.size.height,
            },
        ),
        None
    );

    let first_row = layout.candidates[0];
    assert_eq!(
        layout.hit_test(
            snapshot,
            PopupPoint {
                x: first_row.left,
                y: first_row.top,
            },
        ),
        Some(CandidatePopupAction::Select {
            revision: snapshot.revision,
            page: snapshot.page,
            index: 0,
        })
    );

    assert_eq!(layout.footer, None);
    assert_eq!(layout.previous_page, None);
    assert_eq!(layout.next_page, None);
    assert_eq!(layout.page_label, None);
    assert_eq!(layout.size.height, 46);
    for x in 0..layout.size.width {
        for y in first_row.bottom..layout.size.height + 22 {
            assert_eq!(layout.hit_test(snapshot, PopupPoint { x, y }), None);
        }
    }
}
#[test]
fn boundary_pages_have_no_footer_but_keep_paging_validation() {
    let first = page_model(0, 2);
    let first_snapshot = first.snapshot().expect("first page");
    let first_layout = CandidatePopupLayout::new(first_snapshot, 96, PopupSize::new(800, 600));
    assert_eq!(first_layout.previous_page, None);
    assert_eq!(first_layout.next_page, None);

    let last = page_model(1, 2);
    let last_snapshot = last.snapshot().expect("last page");
    let last_layout = CandidatePopupLayout::new(last_snapshot, 96, PopupSize::new(800, 600));
    assert_eq!(last_layout.previous_page, None);
    assert_eq!(last_layout.next_page, None);

    assert_eq!(
        first.accept_action(&CandidatePopupAction::PreviousPage {
            revision: first_snapshot.revision,
            page: first_snapshot.page,
        }),
        Err(CandidatePopupError::PreviousPageUnavailable { page: 0 })
    );
    assert_eq!(
        last.accept_action(&CandidatePopupAction::NextPage {
            revision: last_snapshot.revision,
            page: last_snapshot.page,
        }),
        Err(CandidatePopupError::NextPageUnavailable {
            page: 1,
            page_count: 2,
        })
    );
}

#[test]
fn compact_height_and_no_footer_hold_on_every_page_and_dpi() {
    for (dpi, height) in [(96, 46), (144, 69), (192, 92), (480, 230)] {
        for page in 0..3 {
            let model = page_model(page, 3);
            let snapshot = model.snapshot().unwrap();
            let layout = CandidatePopupLayout::new(snapshot, dpi, PopupSize::new(160, height));
            assert_eq!(layout.size.height, height);
            assert_all_cells_hittable(snapshot, &layout);
            assert_eq!(layout.footer, None);
            assert_eq!(layout.previous_page, None);
            assert_eq!(layout.next_page, None);
            assert_eq!(layout.page_label, None);
            let body_bottom = layout.candidates[0].bottom;
            for x in 0..layout.size.width {
                for y in body_bottom..height + 22 {
                    assert_eq!(layout.hit_test(snapshot, PopupPoint { x, y }), None);
                }
            }
        }
    }
}

#[test]
fn empty_candidates_have_no_rows_or_footer_hit_targets() {
    let mut model = CandidatePopupModel::new();
    model.apply_update(&popup_update("xyz", &[], None, 0, 0));
    let snapshot = model.snapshot().expect("empty candidate popup");
    let layout = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(800, 600));

    assert!(layout.candidates.is_empty());
    assert_eq!(layout.footer, None);
    assert_eq!(layout.previous_page, None);
    assert_eq!(layout.next_page, None);
    assert_eq!(layout.hit_test(snapshot, PopupPoint { x: 20, y: 50 }), None);
}

#[test]
fn dpi_scales_layout_and_narrow_bounds_clip_visible_area() {
    let model = display_model();
    let snapshot = model.snapshot().expect("visible popup snapshot");
    let normal = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(800, 600));
    let high_dpi = CandidatePopupLayout::new(snapshot, 192, PopupSize::new(800, 600));
    assert!(high_dpi.size.width > normal.size.width);
    assert!(high_dpi.size.height > normal.size.height);

    let narrow = CandidatePopupLayout::new(snapshot, 192, PopupSize::new(80, 91));
    assert_eq!(narrow.size, PopupSize::new(80, 91));
    assert!(narrow.candidates.is_empty());
    assert_eq!(narrow.footer, None);
}

#[test]
fn candidate_rows_without_footer_remain_fully_visible_and_hittable() {
    let mut model = CandidatePopupModel::new();
    model.apply_update(&popup_update(
        "xyz",
        &[("甲", "jia"), ("乙", "yi")],
        Some(1),
        0,
        0,
    ));
    let snapshot = model.snapshot().expect("candidate popup without pages");
    let layout = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(800, 600));
    let last = *layout.candidates.last().expect("two candidate rows");

    assert_eq!(layout.footer, None);
    assert!(last.is_visible());
    assert_eq!(
        layout.hit_test(
            snapshot,
            PopupPoint {
                x: last.left,
                y: last.bottom - 1,
            },
        ),
        Some(CandidatePopupAction::Select {
            revision: snapshot.revision,
            page: snapshot.page,
            index: 1,
        })
    );
}

fn assert_all_cells_hittable(
    snapshot: &flower::platform::CandidatePopupSnapshot,
    layout: &CandidatePopupLayout,
) {
    assert_eq!(layout.preedit, PopupRect::new(0, 0, 0, 0));
    assert_eq!(layout.candidates.len(), snapshot.candidates.len());
    for (index, cell) in layout.candidates.iter().enumerate() {
        assert!(cell.is_visible());
        assert!(cell.left >= 0 && cell.top >= 0);
        assert!(cell.right <= layout.size.width && cell.bottom <= layout.size.height);
        for point in [
            PopupPoint {
                x: cell.left,
                y: cell.top,
            },
            PopupPoint {
                x: cell.right - 1,
                y: cell.bottom - 1,
            },
        ] {
            assert_eq!(
                layout.hit_test(snapshot, point),
                Some(CandidatePopupAction::Select {
                    revision: snapshot.revision,
                    page: snapshot.page,
                    index,
                })
            );
        }
        for other in &layout.candidates[..index] {
            assert!(
                cell.right <= other.left
                    || other.right <= cell.left
                    || cell.bottom <= other.top
                    || other.bottom <= cell.top
            );
        }
        if let Some(footer) = layout.footer {
            assert!(cell.bottom <= footer.top);
        }
    }
}

#[test]
fn horizontal_single_row_preserves_even_legacy_oversized_pages() {
    for count in 1..=99 {
        let candidates = vec![("词", "ci"); count];
        let mut model = CandidatePopupModel::new();
        model.apply_update(&popup_update("ci", &candidates, Some(count - 1), 1, 3));
        let snapshot = model.snapshot().expect("page snapshot");
        let layout = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(800, 600));
        assert_all_cells_hittable(snapshot, &layout);
        for cells in layout.candidates.windows(2) {
            assert_eq!(cells[0].top, cells[1].top);
            assert_eq!(cells[0].bottom, cells[1].bottom);
            assert_eq!(cells[0].right, cells[1].left);
        }
        if count == 99 {
            assert!(layout.size.width <= 560);
            let doubled = CandidatePopupLayout::new(snapshot, 192, PopupSize::new(1600, 1200));
            assert_all_cells_hittable(snapshot, &doubled);
            assert_eq!(doubled.size.width, layout.size.width * 2);
            assert_eq!(doubled.size.height, layout.size.height * 2);
            assert!(doubled
                .candidates
                .iter()
                .all(|cell| cell.top == doubled.candidates[0].top));
        }
    }
}

#[test]
fn shared_estimates_and_one_pixel_cells_preserve_the_whole_page() {
    let candidates = vec![("词", "ci"); 9];
    let mut model = CandidatePopupModel::new();
    model.apply_update(&popup_update("ci", &candidates, Some(8), 0, 1));
    let snapshot = model.snapshot().unwrap();
    // Nine 61-pixel cells require 549 pixels, exceeding the 544 content cap.
    // Verify exact estimates on a genuinely fitting page.
    let mut fitting = snapshot.clone();
    fitting.candidates.truncate(8);
    fitting.highlighted = Some(7);
    let normal = CandidatePopupLayout::new(&fitting, 96, PopupSize::new(800, 600));
    for (index, cell) in normal.candidates.iter().enumerate() {
        assert_eq!(
            cell.width() as u32,
            flower::engine::paging::candidate_cell_width(&snapshot.candidates[index].text, index)
        );
    }
    let capped = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(800, 600));
    assert_all_cells_hittable(snapshot, &capped);
    assert_eq!(
        capped
            .candidates
            .iter()
            .map(|cell| cell.width())
            .sum::<i32>(),
        544
    );
    let tiny = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(25, 600));
    assert_all_cells_hittable(snapshot, &tiny);
    assert!(tiny.candidates.iter().all(|cell| cell.width() == 1));
    let impossible = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(24, 600));
    assert!(impossible.candidates.is_empty());
    assert_eq!(impossible.footer, None);
    assert_eq!(impossible.previous_page, None);
    assert_eq!(impossible.next_page, None);
}

#[test]
fn preedit_and_canonical_comments_do_not_affect_geometry_or_snapshot_data() {
    let model = display_model();
    let original = model.snapshot().unwrap();
    let mut changed = original.clone();
    changed.preedit = "raw'pinyin".repeat(100);
    for candidate in &mut changed.candidates {
        candidate.comment = "canonical'pronunciation".repeat(100);
    }
    let before = changed.clone();
    for dpi in [96, 144, 192] {
        let bounds = PopupSize::new(800, 600);
        let layout = CandidatePopupLayout::new(&changed, dpi, bounds);
        assert_eq!(layout, CandidatePopupLayout::new(original, dpi, bounds));
        assert_all_cells_hittable(&changed, &layout);
    }
    assert_eq!(changed, before);
}

#[test]
fn long_cells_shrink_in_one_row_without_losing_candidates_or_identity() {
    let mut model = CandidatePopupModel::new();
    model.apply_update(&popup_update(
        "long",
        &[("长词", ""), ("short", ""), ("很长的候选词组", "")],
        Some(2),
        1,
        3,
    ));
    let mut snapshot = model.snapshot().unwrap().clone();
    snapshot.candidates[0].text = "长".repeat(1000);
    let layout = CandidatePopupLayout::new(&snapshot, 96, PopupSize::new(340, 600));
    assert_all_cells_hittable(&snapshot, &layout);
    assert!(layout.candidates[0].width() <= 240);
    assert_eq!(layout.candidates[1].top, layout.candidates[0].top);
    assert_eq!(snapshot.candidates[0].text, "长".repeat(1000));

    for dpi in [96, 144, 192] {
        let narrow = CandidatePopupLayout::new(&snapshot, dpi, PopupSize::new(160, 600));
        assert_all_cells_hittable(&snapshot, &narrow);
        assert!(narrow.candidates.iter().all(|cell| cell.width() < 160));
    }
}

#[test]
fn insufficient_width_or_total_height_hides_the_whole_page_and_footer() {
    let model = page_model(1, 3);
    let snapshot = model.snapshot().unwrap();
    let normal = CandidatePopupLayout::new(snapshot, 96, PopupSize::new(800, 600));
    for bounds in [
        PopupSize::new(1, 1),
        PopupSize::new(17, 600),
        PopupSize::new(800, normal.size.height - 1),
    ] {
        let layout = CandidatePopupLayout::new(snapshot, 96, bounds);
        assert!(layout.size.width <= bounds.width && layout.size.height <= bounds.height);
        assert_eq!(layout.preedit, PopupRect::new(0, 0, 0, 0));
        assert!(layout.candidates.is_empty());
        assert_eq!(layout.footer, None);
        assert_eq!(layout.previous_page, None);
        assert_eq!(layout.next_page, None);
        assert_eq!(layout.page_label, None);
        for x in 0..layout.size.width {
            for y in 0..layout.size.height {
                assert_eq!(layout.hit_test(snapshot, PopupPoint { x, y }), None);
            }
        }
    }
    let exact = CandidatePopupLayout::new(snapshot, 96, normal.size);
    assert_all_cells_hittable(snapshot, &exact);
    assert_eq!(exact, normal);
    assert_eq!(
        model.accept_action(&CandidatePopupAction::Select {
            revision: snapshot.revision,
            page: snapshot.page,
            index: 1,
        }),
        Ok(AcceptedCandidateAction::Select {
            page: snapshot.page,
            index: 1
        })
    );
}

#[test]
fn placement_prefers_below_then_flips_above_and_clamps_to_work_area() {
    let work_area = PopupRect::new(0, 0, 800, 600);
    let desired = PopupSize::new(240, 180);
    let below = position_candidate_popup(PopupRect::new(100, 100, 120, 120), desired, work_area)
        .expect("caret with room below");
    assert_eq!(below, PopupRect::new(100, 120, 340, 300));

    let above = position_candidate_popup(PopupRect::new(700, 500, 720, 520), desired, work_area)
        .expect("caret with room above");
    assert_eq!(above, PopupRect::new(560, 320, 800, 500));

    let clamped = position_candidate_popup(
        PopupRect::new(-500, 10, -480, 20),
        PopupSize::new(1000, 2000),
        PopupRect::new(-100, -50, 200, 150),
    )
    .expect("oversized popup is clipped");
    assert_eq!(clamped, PopupRect::new(-100, -50, 200, 150));
}

#[test]
fn placement_supports_negative_and_extreme_coordinates_without_overflow() {
    let negative = position_candidate_popup(
        PopupRect::new(-1800, 300, -1780, 320),
        PopupSize::new(300, 200),
        PopupRect::new(-1920, 0, 0, 1080),
    )
    .expect("negative monitor");
    assert_eq!(negative, PopupRect::new(-1800, 320, -1500, 520));

    let extreme = position_candidate_popup(
        PopupRect::new(i32::MAX - 20, i32::MAX - 20, i32::MAX, i32::MAX),
        PopupSize::new(300, 200),
        PopupRect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
    )
    .expect("extreme i32 work area");
    assert!(extreme.left <= extreme.right);
    assert!(extreme.top <= extreme.bottom);
    assert_eq!(extreme.width(), 300);
    assert_eq!(extreme.height(), 200);

    assert_eq!(
        clamp_candidate_popup(
            PopupRect::new(900, -80, 1200, 100),
            PopupRect::new(0, 0, 800, 600),
        ),
        Some(PopupRect::new(500, 0, 800, 180))
    );
}

#[test]
fn action_rejects_stale_page_and_unavailable_boundary_pages() {
    let model = page_model(1, 2);
    let snapshot = model.snapshot().expect("visible popup snapshot");
    assert_eq!(
        model.accept_action(&CandidatePopupAction::Select {
            revision: snapshot.revision,
            page: 0,
            index: 0,
        }),
        Err(CandidatePopupError::StalePage {
            expected: 1,
            actual: 0,
        })
    );
    assert_eq!(
        model.accept_action(&CandidatePopupAction::NextPage {
            revision: snapshot.revision,
            page: snapshot.page,
        }),
        Err(CandidatePopupError::NextPageUnavailable {
            page: 1,
            page_count: 2,
        })
    );
}

fn router() -> EngineRouter {
    EngineRouter::new().expect("embedded MVP lexicon must load")
}

fn type_text(router: &mut EngineRouter, text: &str) -> CompositionUpdate {
    let mut update = CompositionUpdate::default();
    for character in text.chars() {
        update = router
            .process_key(KeyEvent::plain(Key::Char(character)))
            .expect("typing a letter cannot fail");
    }
    update
}

#[test]
fn router_paging_and_selection_return_composition_updates() {
    let mut router = router();
    let typed = type_text(&mut router, "shi");
    assert!(typed.page_count > 1);

    let second_page = router.next_page().expect("next page");
    assert_eq!(second_page.page, 1);
    assert_eq!(second_page.preedit, "shi");

    let first_page = router.previous_page().expect("previous page");
    assert_eq!(first_page.page, 0);
    let expected = first_page.candidates[1].text.clone();

    let selected = router.select_candidate(1).expect("candidate selection");
    assert_eq!(selected.commit.as_deref(), Some(expected.as_str()));
    assert!(!router.is_composing());
}

#[test]
fn router_selection_and_paging_propagate_engine_errors() {
    let mut router = router();
    assert_eq!(
        router.select_candidate(0),
        Err(EngineError::NoActiveComposition)
    );
    assert_eq!(router.next_page(), Err(EngineError::NoActiveComposition));
    assert_eq!(
        router.previous_page(),
        Err(EngineError::NoActiveComposition)
    );

    type_text(&mut router, "nihao");
    assert!(matches!(
        router.select_candidate(99),
        Err(EngineError::CandidateOutOfRange { .. })
    ));
    assert_eq!(router.preedit(), "nihao");
}

const SILVER_CAT_BGRA: &[u8] = include_bytes!("../assets/silver-cat.bgra");
const SILVER_CAT_WIDTH: usize = 384;
const SILVER_CAT_HEIGHT: usize = 192;
/// Row of the silver cat asset where the cat's body bottom edge sits; the rows
/// below it are the paw band that presses into the candidate bar, so the body
/// edge itself lands on the bar's top edge.
const SILVER_CAT_BODY_BOTTOM: usize = 180;
const WAVING_CAT_BGRA: &[u8] = include_bytes!("../assets/waving-cat.bgra");
const WAVING_CAT_WIDTH: usize = 192;
/// The original 192x160 bitmap with its two empty bottom rows (158, 159)
/// trimmed, so the paw band below `WAVING_CAT_BODY_BOTTOM` reaches the
/// asset's bottom edge and presses into the candidate bar.
const WAVING_CAT_HEIGHT: usize = 158;
/// Row of the waving cat asset where the cat's body bottom edge sits; the 14
/// rows below it are the paw band that presses into the candidate bar, so the
/// body edge itself lands on the bar's top edge.
const WAVING_CAT_BODY_BOTTOM: usize = 144;

fn alpha_bounds(bytes: &[u8], width: usize, height: usize) -> (usize, usize, usize, usize) {
    let alpha = |x: usize, y: usize| bytes[(y * width + x) * 4 + 3];
    let rows: Vec<usize> = (0..height)
        .filter(|y| (0..width).any(|x| alpha(x, *y) > 0))
        .collect();
    let cols: Vec<usize> = (0..width)
        .filter(|x| (0..height).any(|y| alpha(*x, y) > 0))
        .collect();
    (
        rows[0],
        *rows.last().unwrap(),
        cols[0],
        *cols.last().unwrap(),
    )
}

/// The popup paints its skin artwork straight onto its own device context and
/// its window region keeps the pixels that end up on screen, so each asset has
/// to keep the alpha convention that painter assumes: a mixed up convention
/// darkens every soft edge of the visible cat.
#[test]
fn cat_artwork_alpha_conventions_match_their_assets() {
    // 银绒花影: straight alpha, 384x192 (2x the 192x96 logical artwork), the
    // visible pixels reach every edge so the paws rest on the candidate bar
    // instead of floating above a blank band.
    assert_eq!(
        SILVER_CAT_BGRA.len(),
        SILVER_CAT_WIDTH * SILVER_CAT_HEIGHT * 4
    );
    let mut silver_edges = 0;
    let mut silver_transparent = 0;
    for pixel in SILVER_CAT_BGRA.chunks_exact(4) {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 {
            silver_transparent += 1;
            continue;
        }
        if (1..255).contains(&alpha) {
            let strongest = pixel[..3].iter().copied().max().unwrap_or(0);
            if u32::from(strongest) > alpha {
                silver_edges += 1;
            }
        }
    }
    assert!(
        silver_edges > 0,
        "the silver cat must store straight, non-premultiplied alpha"
    );
    assert!(
        silver_transparent > 0,
        "the silver cat must keep a transparent background"
    );
    let (top, bottom, left, right) =
        alpha_bounds(SILVER_CAT_BGRA, SILVER_CAT_WIDTH, SILVER_CAT_HEIGHT);
    assert_eq!(
        bottom,
        SILVER_CAT_HEIGHT - 1,
        "the silver cat's paws must rest on the artwork's bottom edge"
    );
    assert_eq!(left, 0, "the silver cat artwork is trimmed on the left");
    assert_eq!(
        right,
        SILVER_CAT_WIDTH - 1,
        "the silver cat artwork is trimmed on the right"
    );
    assert!(
        top <= SILVER_CAT_HEIGHT / 8,
        "the silver cat must not leave a blank band above the artwork"
    );
    // The body bottom edge sits at SILVER_CAT_BODY_BOTTOM: the rows below it
    // carry the paws and the chin only, and they are the fixed slice of the
    // artwork the popup scales onto the bar.
    assert_eq!(
        SILVER_CAT_HEIGHT - SILVER_CAT_BODY_BOTTOM,
        SILVER_CAT_HEIGHT / 16,
        "the paw band must stay one sixteenth of the artwork"
    );
    let visible = |y: usize| {
        (0..SILVER_CAT_WIDTH)
            .filter(|x| SILVER_CAT_BGRA[(y * SILVER_CAT_WIDTH + x) * 4 + 3] >= 128)
            .count()
    };
    let body = visible(SILVER_CAT_BODY_BOTTOM - 1);
    assert!(
        body > SILVER_CAT_WIDTH / 2,
        "the row above the body bottom edge must be the body"
    );
    for y in SILVER_CAT_BODY_BOTTOM..SILVER_CAT_HEIGHT {
        let paws = visible(y);
        assert!(
            paws > 0,
            "the paw band must reach the artwork's bottom edge at row {y}"
        );
        assert!(
            paws < body,
            "row {y} below the body bottom edge is still as wide as the body"
        );
    }

    // 蓝眸小憩: premultiplied alpha, 192x158 (the two empty bottom rows of
    // the 192x160 original are trimmed), the paw band reaches the bottom edge
    // so the paws rest on the candidate bar instead of floating above it.
    assert_eq!(
        WAVING_CAT_BGRA.len(),
        WAVING_CAT_WIDTH * WAVING_CAT_HEIGHT * 4
    );
    let mut waving_transparent = 0;
    for pixel in WAVING_CAT_BGRA.chunks_exact(4) {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 {
            assert_eq!(&pixel[..3], [0, 0, 0], "transparent pixels must be black");
            waving_transparent += 1;
            continue;
        }
        let strongest = pixel[..3].iter().copied().max().unwrap_or(0);
        assert!(
            u32::from(strongest) <= alpha,
            "the waving cat must store premultiplied alpha"
        );
    }
    assert!(waving_transparent > 0);
    let (top, bottom, left, right) =
        alpha_bounds(WAVING_CAT_BGRA, WAVING_CAT_WIDTH, WAVING_CAT_HEIGHT);
    assert_eq!(
        bottom,
        WAVING_CAT_HEIGHT - 1,
        "the waving cat's paw band must reach the artwork's bottom edge"
    );
    assert!(
        top >= 2 && left >= 14 && right <= WAVING_CAT_WIDTH - 4,
        "the waving cat keeps its own margins"
    );
    // The body bottom edge sits at WAVING_CAT_BODY_BOTTOM: the 14 rows below
    // it carry the paw band only, and the last row still holds the soft
    // fringe of the paws (kept, so the trim never cuts painted pixels).
    let visible = |y: usize| {
        (0..WAVING_CAT_WIDTH)
            .filter(|x| WAVING_CAT_BGRA[(y * WAVING_CAT_WIDTH + x) * 4 + 3] >= 128)
            .count()
    };
    let body = visible(WAVING_CAT_BODY_BOTTOM - 1);
    assert!(
        body > WAVING_CAT_WIDTH / 2,
        "the row above the body bottom edge must be the body"
    );
    for y in WAVING_CAT_BODY_BOTTOM..WAVING_CAT_HEIGHT {
        let paws = visible(y);
        assert!(
            paws < body,
            "row {y} below the body bottom edge is still as wide as the body"
        );
        if y + 1 < WAVING_CAT_HEIGHT {
            assert!(
                paws > 0,
                "the paw band must carry visible paws down to the last row at {y}"
            );
        }
    }
    let fringe = (0..WAVING_CAT_WIDTH)
        .filter(|x| WAVING_CAT_BGRA[((WAVING_CAT_HEIGHT - 1) * WAVING_CAT_WIDTH + x) * 4 + 3] > 0)
        .count();
    assert!(
        fringe > 0,
        "the last row must keep the paw band's soft fringe, not be trimmed as empty"
    );
}
