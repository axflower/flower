//! Executes one scenario against the simulated host and checks what the user
//! would actually see.

use std::path::Path;

use crate::host::{key_event, Host, ProbeRecord};
use crate::model::{Scenario, Step};

#[derive(Debug, Clone)]
pub struct ScenarioOutcome {
    pub id: String,
    pub suite: String,
    pub title: String,
    pub tags: Vec<String>,
    pub known_issue: Option<String>,
    pub failures: Vec<String>,
    pub probes: Vec<ProbeRecord>,
    pub keystrokes: usize,
    pub steps: usize,
}

impl ScenarioOutcome {
    /// A scenario passes when nothing failed, or when it documents a known
    /// product limitation.
    pub fn passed(&self) -> bool {
        self.failures.is_empty() || self.known_issue.is_some()
    }

    pub fn has_failures(&self) -> bool {
        !self.failures.is_empty()
    }
}

enum Applied {
    None,
    Probe(ProbeRecord),
    Failed(Vec<String>),
}

pub fn run_scenario(scenario: &Scenario, scratch_root: &Path) -> ScenarioOutcome {
    let mut outcome = ScenarioOutcome {
        id: scenario.id.clone(),
        suite: scenario.suite.clone(),
        title: scenario.title.clone(),
        tags: scenario.tags.clone(),
        known_issue: scenario.known_issue.clone(),
        failures: Vec::new(),
        probes: Vec::new(),
        keystrokes: 0,
        steps: scenario.steps.len(),
    };
    let scratch = scratch_root.join(sanitize(&scenario.id));
    let mut host = match Host::new(scenario.profile.clone(), &scenario.seed, &scratch) {
        Ok(host) => host,
        Err(error) => {
            outcome.failures.push(format!("setup: {error}"));
            return outcome;
        }
    };

    for (index, step) in scenario.steps.iter().enumerate() {
        let label = format!("step {} [{}]", index + 1, describe(step));
        match apply_step(&mut host, step) {
            Ok(Applied::None) => {}
            Ok(Applied::Probe(probe)) => outcome.probes.push(probe),
            Ok(Applied::Failed(problems)) => {
                for problem in problems {
                    outcome
                        .failures
                        .push(format!("{label}: {problem} | {}", context(&host)));
                }
            }
            Err(error) => {
                // A hard error means the simulated session is no longer
                // meaningful, so stop instead of reporting cascading noise.
                outcome
                    .failures
                    .push(format!("{label}: {error} | {}", context(&host)));
                break;
            }
        }
    }
    outcome.keystrokes = host.keystrokes();
    outcome
}

fn apply_step(host: &mut Host, step: &Step) -> Result<Applied, String> {
    match step {
        Step::Type { text } => {
            for value in text.chars() {
                host.press(key_event(&value.to_string(), false, false, false)?)?;
            }
            Ok(Applied::None)
        }
        Step::TypeShift { text } => {
            for value in text.chars() {
                host.press(key_event(&value.to_string(), true, false, false)?)?;
            }
            Ok(Applied::None)
        }
        Step::Key {
            name,
            shift,
            control,
            alt,
        } => {
            host.press(key_event(name, *shift, *control, *alt)?)?;
            Ok(Applied::None)
        }
        Step::Pick { n } => {
            host.pick_global(*n)?;
            Ok(Applied::None)
        }
        Step::PickOnPage { index } => {
            host.pick_on_page(*index)?;
            Ok(Applied::None)
        }
        Step::PickText {
            text,
            kind,
            optional,
        } => {
            host.pick_text(text, kind.as_deref(), *optional)?;
            Ok(Applied::None)
        }
        Step::Page { direction } => {
            match direction.as_str() {
                "next" => host.turn_page(true)?,
                "prev" | "previous" => host.turn_page(false)?,
                other => return Err(format!("unknown page direction: {other}")),
            }
            Ok(Applied::None)
        }
        Step::Raw => {
            host.raw()?;
            Ok(Applied::None)
        }
        Step::Commit => {
            host.commit()?;
            Ok(Applied::None)
        }
        Step::Cancel => {
            host.cancel()?;
            Ok(Applied::None)
        }
        Step::Ai {
            corrected,
            reading,
            stale,
            expect_applied,
        } => {
            let applied = host.ai(corrected, reading.as_deref(), *stale)?;
            if let Some(expected) = expect_applied {
                if applied != *expected {
                    return Ok(Applied::Failed(vec![format!(
                        "AI reply applied={applied}, expected {expected}"
                    )]));
                }
            }
            Ok(Applied::None)
        }
        Step::Restart => {
            host.restart()?;
            Ok(Applied::None)
        }
        Step::Learning { enabled } => {
            host.set_learning(*enabled)?;
            Ok(Applied::None)
        }
        Step::Mode { value } => {
            match value.as_str() {
                "chinese" => host.set_english(false),
                "english" => host.set_english(true),
                other => return Err(format!("unknown mode: {other}")),
            }
            Ok(Applied::None)
        }
        Step::Mark => {
            host.mark();
            Ok(Applied::None)
        }
        Step::HostText { text } => {
            host.set_host_text(text);
            Ok(Applied::None)
        }
        Step::HostInsert { text } => {
            host.host_insert(text);
            Ok(Applied::None)
        }
        Step::HostBackspace { count } => {
            host.host_backspace(*count);
            Ok(Applied::None)
        }
        Step::Script { value } => {
            host.set_script(*value)?;
            Ok(Applied::None)
        }
        Step::PageSize { value } => {
            host.set_page_size(*value)?;
            Ok(Applied::None)
        }
        Step::Probe {
            gold,
            label,
            chars,
            missing_ok,
        } => {
            let probe = host.probe(gold, label.as_deref(), *chars, *missing_ok)?;
            Ok(Applied::Probe(probe))
        }
        Step::Expect {
            doc,
            doc_ends_with,
            doc_contains,
            last_commit,
            last_handled,
            cancelled,
            preedit,
            pending,
            composing,
            top1,
            candidates,
            candidate_count,
            contains,
            contains_anywhere,
            gold,
            gold_rank,
            gold_rank_max,
            gold_page,
            page,
            page_count,
            highlighted,
            learning_events,
            no_learning,
            phrase_events,
            promotions,
            has_ai_candidate,
            has_spelling_candidate,
            has_completion_candidate,
            ai_input,
            learned_words,
            dictionary_rejected,
            rejected_keys,
            last_error_contains,
            english,
            learned_contains,
            auto_phrases,
            word_links,
        } => {
            let mut problems = Vec::new();
            let page_candidates = host.page_candidates();
            let page_texts: Vec<String> = page_candidates
                .iter()
                .map(|candidate| candidate.text.clone())
                .collect();
            let scanned = host.scan()?;

            if let Some(expected) = doc {
                if host.doc() != expected {
                    problems.push(format!("doc={:?}, expected {expected:?}", host.doc()));
                }
            }
            if let Some(expected) = doc_ends_with {
                if !host.doc().ends_with(expected.as_str()) {
                    problems.push(format!(
                        "doc={:?} does not end with {expected:?}",
                        host.doc()
                    ));
                }
            }
            if let Some(expected) = doc_contains {
                if !host.doc().contains(expected.as_str()) {
                    problems.push(format!("doc={:?} lacks {expected:?}", host.doc()));
                }
            }
            if let Some(expected) = last_commit {
                let actual = host.last_update().and_then(|update| update.commit.clone());
                if actual.as_deref() != Some(expected.as_str()) {
                    problems.push(format!("last commit={actual:?}, expected {expected:?}"));
                }
            }
            if let Some(expected) = last_handled {
                let actual = host.last_update().map(|update| update.handled);
                if actual != Some(*expected) {
                    problems.push(format!("last handled={actual:?}, expected {expected}"));
                }
            }
            if let Some(expected) = cancelled {
                let actual = host.last_update().map(|update| update.cancelled);
                if actual != Some(*expected) {
                    problems.push(format!("cancelled={actual:?}, expected {expected}"));
                }
            }
            if let Some(expected) = preedit {
                if host.preedit() != expected {
                    problems.push(format!(
                        "preedit={:?}, expected {expected:?}",
                        host.preedit()
                    ));
                }
            }
            if let Some(expected) = pending {
                if host.pending() != expected {
                    problems.push(format!(
                        "pending={:?}, expected {expected:?}",
                        host.pending()
                    ));
                }
            }
            if let Some(expected) = composing {
                if host.composing() != *expected {
                    problems.push(format!(
                        "composing={}, expected {expected}",
                        host.composing()
                    ));
                }
            }
            if let Some(expected) = top1 {
                let actual = page_texts.first().cloned();
                if actual.as_deref() != Some(expected.as_str()) {
                    problems.push(format!("top1={actual:?}, expected {expected:?}"));
                }
            }
            if let Some(expected) = candidates {
                if &page_texts != expected {
                    problems.push(format!("candidates={page_texts:?}, expected {expected:?}"));
                }
            }
            if let Some(expected) = candidate_count {
                if page_texts.len() != *expected {
                    problems.push(format!(
                        "candidate count={}, expected {expected}",
                        page_texts.len()
                    ));
                }
            }
            if let Some(expected) = contains {
                if !page_texts.iter().any(|text| text == expected) {
                    problems.push(format!("page {page_texts:?} lacks {expected:?}"));
                }
            }
            if let Some(expected) = contains_anywhere {
                if !scanned.iter().any(|candidate| candidate.text == *expected) {
                    problems.push(format!("no page offers {expected:?}"));
                }
            }
            if let Some(expected) = gold_rank {
                let Some(target) = gold.as_deref() else {
                    return Err("gold_rank needs a gold candidate".to_string());
                };
                match scanned.iter().find(|candidate| candidate.text == target) {
                    Some(candidate) if candidate.rank == *expected => {}
                    Some(candidate) => problems.push(format!(
                        "{target:?} ranks {}, expected {expected}",
                        candidate.rank
                    )),
                    None => problems.push(format!("{target:?} is not offered at all")),
                }
            }
            if let Some(expected) = gold_rank_max {
                let Some(target) = gold.as_deref() else {
                    return Err("gold_rank_max needs a gold candidate".to_string());
                };
                match scanned.iter().find(|candidate| candidate.text == target) {
                    Some(candidate) if candidate.rank <= *expected => {}
                    Some(candidate) => problems.push(format!(
                        "{target:?} ranks {}, expected at most {expected}",
                        candidate.rank
                    )),
                    None => problems.push(format!("{target:?} is not offered at all")),
                }
            }
            if let Some(expected) = gold_page {
                let Some(target) = gold.as_deref() else {
                    return Err("gold_page needs a gold candidate".to_string());
                };
                match scanned.iter().find(|candidate| candidate.text == target) {
                    Some(candidate) if candidate.page == *expected => {}
                    Some(candidate) => problems.push(format!(
                        "{target:?} sits on page {}, expected page {expected}",
                        candidate.page
                    )),
                    None => problems.push(format!("{target:?} is not offered at all")),
                }
            }
            if let Some(expected) = page {
                if host.page() != *expected {
                    problems.push(format!("page={}, expected {expected}", host.page()));
                }
            }
            if let Some(expected) = page_count {
                if host.page_count() != *expected {
                    problems.push(format!(
                        "page_count={}, expected {expected}",
                        host.page_count()
                    ));
                }
            }
            if let Some(expected) = highlighted {
                let actual = host.highlighted_text();
                if actual.as_deref() != Some(expected.as_str()) {
                    problems.push(format!("highlighted={actual:?}, expected {expected:?}"));
                }
            }
            if let Some(expected) = learning_events {
                if host.learning_events() != *expected {
                    problems.push(format!(
                        "learning events={}, expected {expected}",
                        host.learning_events()
                    ));
                }
            }
            if let Some(expected) = no_learning {
                let empty = host.learning_events() == 0;
                if empty != *expected {
                    problems.push(format!(
                        "no_learning={empty} ({} events), expected {expected}",
                        host.learning_events()
                    ));
                }
            }
            if let Some(expected) = phrase_events {
                if host.phrase_events() != *expected {
                    problems.push(format!(
                        "phrase events={}, expected {expected}",
                        host.phrase_events()
                    ));
                }
            }
            if let Some(expected) = promotions {
                if host.promotions() != *expected {
                    problems.push(format!(
                        "promotions={}, expected {expected}",
                        host.promotions()
                    ));
                }
            }
            if let Some(expected) = has_ai_candidate {
                let actual = page_candidates.iter().any(|candidate| candidate.is_ai());
                if actual != *expected {
                    problems.push(format!("has_ai_candidate={actual}, expected {expected}"));
                }
            }
            if let Some(expected) = has_spelling_candidate {
                let actual = page_candidates
                    .iter()
                    .any(|candidate| candidate.is_spelling());
                if actual != *expected {
                    problems.push(format!(
                        "has_spelling_candidate={actual}, expected {expected}"
                    ));
                }
            }
            if let Some(expected) = has_completion_candidate {
                let actual = page_candidates
                    .iter()
                    .any(|candidate| candidate.is_completion());
                if actual != *expected {
                    problems.push(format!(
                        "has_completion_candidate={actual}, expected {expected}"
                    ));
                }
            }
            if let Some(expected) = ai_input {
                let actual = host.ai_input_available();
                if actual != *expected {
                    problems.push(format!("ai_input={actual}, expected {expected}"));
                }
            }
            if let Some(expected) = learned_words {
                if host.learned_words() != *expected {
                    problems.push(format!(
                        "learned words={}, expected {expected}",
                        host.learned_words()
                    ));
                }
            }
            if let Some(expected) = dictionary_rejected {
                let actual = host.last_persistence_error().is_some();
                if actual != *expected {
                    problems.push(format!(
                        "dictionary_rejected={actual} ({}), expected {expected}",
                        host.last_persistence_error().unwrap_or("no error")
                    ));
                }
            }
            if let Some(expected) = rejected_keys {
                if host.rejected_keys() != *expected {
                    problems.push(format!(
                        "rejected keys={}, expected {expected}",
                        host.rejected_keys()
                    ));
                }
            }
            if let Some(expected) = last_error_contains {
                let actual = host.last_error().unwrap_or_default();
                if !actual.contains(expected.as_str()) {
                    problems.push(format!(
                        "last error={actual:?}, expected it to contain {expected:?}"
                    ));
                }
            }
            if let Some(expected) = english {
                if host.english() != *expected {
                    problems.push(format!("english={}, expected {expected}", host.english()));
                }
            }
            if let Some(expected) = learned_contains {
                if !host.learned_contains(expected) {
                    problems.push(format!(
                        "the persisted dictionary does not contain {expected:?}"
                    ));
                }
            }
            if let Some(expected) = auto_phrases {
                if host.auto_phrase_count() != *expected {
                    problems.push(format!(
                        "auto phrases={}, expected {expected}",
                        host.auto_phrase_count()
                    ));
                }
            }
            if let Some(expected) = word_links {
                if host.word_link_count() != *expected {
                    problems.push(format!(
                        "word links={}, expected {expected}",
                        host.word_link_count()
                    ));
                }
            }
            Ok(Applied::Failed(problems))
        }
    }
}

fn describe(step: &Step) -> String {
    match step {
        Step::Type { text } => format!("type {text}"),
        Step::TypeShift { text } => format!("type_shift {text}"),
        Step::Key { name, .. } => format!("key {name}"),
        Step::Pick { n } => format!("pick {n}"),
        Step::PickOnPage { index } => format!("pick_on_page {index}"),
        Step::PickText { text, .. } => format!("pick_text {text}"),
        Step::Page { direction } => format!("page {direction}"),
        Step::Raw => "raw".to_string(),
        Step::Commit => "commit".to_string(),
        Step::Cancel => "cancel".to_string(),
        Step::Ai { corrected, .. } => format!("ai {corrected}"),
        Step::Restart => "restart".to_string(),
        Step::Learning { enabled } => format!("learning {enabled}"),
        Step::Mode { value } => format!("mode {value}"),
        Step::Mark => "mark".to_string(),
        Step::HostText { text } => format!("host_text {text}"),
        Step::HostInsert { text } => format!("host_insert {text}"),
        Step::HostBackspace { count } => format!("host_backspace {count}"),
        Step::Script { .. } => "script".to_string(),
        Step::PageSize { value } => format!("page_size {value}"),
        Step::Probe { gold, .. } => format!("probe {gold}"),
        Step::Expect { .. } => "expect".to_string(),
    }
}

fn context(host: &Host) -> String {
    let candidates: Vec<String> = host
        .page_candidates()
        .iter()
        .take(12)
        .map(|candidate| candidate.text.clone())
        .collect();
    format!(
        "doc={:?} preedit={:?} pending={:?} page={}/{} candidates={candidates:?}",
        host.doc(),
        host.preedit(),
        host.pending(),
        host.page(),
        host.page_count()
    )
}

fn sanitize(id: &str) -> String {
    id.chars()
        .map(|value| {
            if value.is_ascii_alphanumeric() || value == '-' || value == '_' {
                value
            } else {
                '_'
            }
        })
        .collect()
}
