//! Local engine timings using a blank profile. On Windows add --popup to include
//! the first WM_PAINT of this process's own non-activating candidate window.
use flower::user_dictionary::UserDictionary;
use flower::{EngineRouter, Key, KeyEvent, Lexicon};
use std::{sync::Arc, time::Instant};

#[cfg(windows)]
fn draw(
    popup: &mut flower::platform::CandidatePopupWindow,
    model: &mut flower::platform::CandidatePopupModel,
    update: &flower::CompositionUpdate,
) {
    model.apply_update(update);
    if let Some(snapshot) = model.snapshot() {
        popup.update_snapshot(snapshot).unwrap();
        popup
            .show_at(flower::platform::PopupRect::new(24, 24, 25, 48))
            .unwrap();
        // show_at synchronously paints this window before it returns.
    } else {
        popup.hide();
    }
}

fn main() {
    #[cfg(windows)]
    let mut popup = std::env::args().any(|arg| arg == "--popup").then(|| {
        (
            flower::platform::CandidatePopupWindow::new().unwrap(),
            flower::platform::CandidatePopupModel::new(),
        )
    });
    let lexicon = Lexicon::builtin().unwrap();
    let ranks = Arc::new(UserDictionary::default().ranking_snapshot());
    for (kind, raw) in [
        ("sentence", "jintianwanshangyoukongma"),
        ("mixed", "wojintianxbhuijia"),
        ("erase", "woyaoqubeijing"),
    ] {
        let mut timings = Vec::new();
        for pass in 0..9 {
            let mut router = EngineRouter::from_lexicon(lexicon.clone(), 7).unwrap();
            router.set_ranking_snapshot(ranks.clone());
            for key in raw.chars().map(Key::Char).chain(
                std::iter::repeat(Key::Backspace).take(if kind == "erase" { raw.len() } else { 0 }),
            ) {
                let event = KeyEvent::plain(key);
                let start = Instant::now();
                let prediction = router.test_key(event).unwrap();
                let update = router.process_key(event).unwrap();
                #[cfg(windows)]
                if let Some((window, model)) = popup.as_mut() {
                    draw(window, model, &update);
                }
                let us = start.elapsed().as_micros();
                assert_eq!(prediction, update.handled);
                if pass > 0 && (kind != "erase" || key == Key::Backspace) {
                    timings.push(us);
                }
            }
        }
        timings.sort_unstable();
        println!(
            "{kind} n={} median={}us p95={}us",
            timings.len(),
            timings[timings.len() / 2],
            timings[(timings.len() * 95).div_ceil(100) - 1]
        );
    }
}
