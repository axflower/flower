//! Seeded random typing. The input method must never panic, never corrupt the
//! host document, and never show an impossible candidate window, no matter
//! how erratically a user mashes keys.

use std::path::Path;

use flower::engine::{Key, KeyEvent, Modifiers};

use crate::host::{key_event, Host};
use crate::model::{Profile, Seed};

#[derive(Debug, Clone, Default)]
pub struct FuzzReport {
    pub cases: usize,
    pub keys: usize,
    pub failures: Vec<String>,
    pub rejected_learning: usize,
    pub rejected_examples: Vec<String>,
}

impl FuzzReport {
    pub fn passed(&self) -> bool {
        self.failures.is_empty() && self.rejected_learning == 0
    }

    fn check_learning(&mut self, host: &mut Host, case: usize, step: usize) {
        if let Some(reason) = host.take_persistence_error() {
            self.rejected_learning += 1;
            if self.rejected_examples.len() < 5 {
                self.rejected_examples
                    .push(format!("case {case} step {step}: {reason}"));
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        self.0 = state;
        state
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

const PLAIN: &[&str] = &[
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z", "'", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", ",",
    ".", "?", "!", ";", ":", "(", ")", "[", "]", "<", ">", "/", "\\", "~", "^", "_", "-", "=",
];

const NAMED: &[&str] = &[
    "space",
    "enter",
    "esc",
    "backspace",
    "delete",
    "left",
    "right",
    "up",
    "down",
    "pageup",
    "pagedown",
];

pub fn run(
    cases: usize,
    keys_per_case: usize,
    seed: u64,
    scratch: &Path,
) -> Result<FuzzReport, String> {
    let mut rng = Rng(seed.max(1));
    let mut report = FuzzReport::default();
    for case in 0..cases {
        let profile = Profile {
            page_size: 1 + rng.below(9),
            ..Profile::default()
        };
        let mut host = Host::new(
            profile,
            &Seed::default(),
            &scratch.join(format!("fuzz-{case}")),
        )?;
        for step in 0..keys_per_case {
            let event = random_event(&mut rng);
            let before = host.doc().to_string();
            if let Err(error) = host.press(event) {
                report
                    .failures
                    .push(format!("case {case} step {step}: {error}"));
                break;
            }
            report.keys += 1;
            report.check_learning(&mut host, case, step);
            // A refused key is normal platform behaviour: the application
            // receives it and the session stays exactly as it was.
            if let Some(update) = host.last_update().cloned() {
                if let Some(problem) = check_invariants(&host, &before, &update) {
                    report
                        .failures
                        .push(format!("case {case} step {step}: {problem}"));
                    break;
                }
            }
            if step % 25 == 0 {
                if let Err(error) = check_scan(&host) {
                    report
                        .failures
                        .push(format!("case {case} step {step}: {error}"));
                    break;
                }
                // Occasionally take a real candidate, as a user would.
                let scanned = host.scan()?;
                if !scanned.is_empty() && rng.below(3) == 0 {
                    let choice = scanned[rng.below(scanned.len())].rank;
                    if let Err(error) = host.pick_global(choice) {
                        report
                            .failures
                            .push(format!("case {case} step {step}: pick {choice}: {error}"));
                        break;
                    }
                    report.check_learning(&mut host, case, step);
                }
            }
        }
        report.cases += 1;
    }
    Ok(report)
}

fn random_event(rng: &mut Rng) -> KeyEvent {
    match rng.below(10) {
        0..=5 => {
            let name = PLAIN[rng.below(PLAIN.len())];
            key_event(name, false, false, false).unwrap_or(KeyEvent::plain(Key::Other))
        }
        6 => {
            let name = PLAIN[rng.below(26)];
            key_event(name, true, false, false).unwrap_or(KeyEvent::plain(Key::Other))
        }
        7 => {
            let name = PLAIN[rng.below(26)];
            key_event(name, false, true, false).unwrap_or(KeyEvent::plain(Key::Other))
        }
        8 => {
            let name = NAMED[rng.below(NAMED.len())];
            key_event(name, false, false, false).unwrap_or(KeyEvent::plain(Key::Other))
        }
        _ => KeyEvent::new(Key::Other, Modifiers::NONE),
    }
}

fn check_invariants(
    host: &Host,
    before: &str,
    update: &flower::CompositionUpdate,
) -> Option<String> {
    if update.candidates.len() > host.profile().page_size {
        return Some(format!(
            "candidate window shows {} entries for page size {}",
            update.candidates.len(),
            host.profile().page_size
        ));
    }
    if update
        .candidates
        .iter()
        .any(|candidate| candidate.text.is_empty())
    {
        return Some("empty candidate text".to_string());
    }
    if let Some(index) = update.highlighted {
        if index >= update.candidates.len() {
            return Some(format!(
                "highlight {index} outside {} candidates",
                update.candidates.len()
            ));
        }
    }
    if update.page_count == 0 && !update.candidates.is_empty() {
        return Some("candidates without a page".to_string());
    }
    if update.page_count > 0 && update.page >= update.page_count {
        return Some(format!(
            "page {} outside {} pages",
            update.page, update.page_count
        ));
    }
    let expected = match update.commit.as_deref() {
        Some(text) => format!("{before}{text}"),
        None => before.to_string(),
    };
    if host.doc() != expected {
        return Some(format!(
            "host document {:?} does not match committed {:?}",
            host.doc(),
            expected
        ));
    }
    if !host.preedit().is_empty() && !host.composing() {
        return Some("preedit without an active composition".to_string());
    }
    None
}

fn check_scan(host: &Host) -> Result<(), String> {
    let scanned = host.scan()?;
    let mut previous_page = 0usize;
    for (index, candidate) in scanned.iter().enumerate() {
        if candidate.rank != index + 1 {
            return Err(format!("rank {} at position {}", candidate.rank, index + 1));
        }
        if candidate.page < previous_page {
            return Err("pages are not monotonic".to_string());
        }
        previous_page = candidate.page;
        if candidate.text.is_empty() {
            return Err("empty candidate text".to_string());
        }
    }
    Ok(())
}
