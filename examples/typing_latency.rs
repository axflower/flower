//! Local engine timings using a blank profile or --history=N synthetic word
//! and context records. Use --varied-prefixes to spread synthetic links
//! across distinct preceding characters. No user data is loaded.
//! On Windows add --popup to include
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
    let history = std::env::args()
        .find_map(|arg| arg.strip_prefix("--history=").map(str::to_owned))
        .map(|value| value.parse::<usize>().expect("expected --history=0..8192"))
        .unwrap_or(0);
    assert!(history <= 8192, "expected --history=0..8192");
    let varied = std::env::args().any(|arg| arg == "--varied-prefixes");
    let mut snapshot = UserDictionary::default().ranking_snapshot();
    // Exercise both hits and misses across the small-history scan threshold.
    // All test words are synthetic except the two deliberately matched pairs.
    for i in 0..history {
        let (prefix, reading, word) = match i {
            0 => ("今天", "wan'shang", "晚上".to_owned()),
            1 => ("去", "bei'jing", "北京".to_owned()),
            _ => (
                "项目",
                "ci",
                char::from_u32(0x4e00 + i as u32).unwrap().to_string(),
            ),
        };
        snapshot
            .words
            .insert((reading.to_owned(), word.clone()), (2, 1));
        let prefix = if varied && i >= 2 {
            char::from_u32(0x4e00 + (i * 37 % 20_000) as u32)
                .unwrap()
                .to_string()
        } else {
            prefix.to_owned()
        };
        snapshot
            .links
            .insert((prefix, reading.to_owned(), word), (2, 1));
    }
    snapshot.sequence = u64::from(history > 0);
    let ranks = Arc::new(snapshot);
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
