//! A simulated host application plus one Flower input session.
//!
//! The harness mirrors the real platform chain: a key reaches the session, a
//! commit reaches the host document, and only a successful host edit persists
//! personal evidence back into the user dictionary. Nothing here touches the
//! real user profile; every scenario owns a private dictionary file.

use std::path::Path;
use std::sync::Arc;

use flower::engine::{
    short_suffix, Candidate, CompositionUpdate, Key, KeyEvent, Lexicon, Modifiers, PinyinSession,
};
use flower::user_dictionary::{
    AutoPhrase, DictionaryEntry, DictionaryStore, LearnedEntry, UserDictionary,
};

use crate::model::{LexiconSource, Profile, Script, Seed};

/// One candidate as the user could reach it by paging.
#[derive(Debug, Clone)]
pub struct Scanned {
    pub text: String,
    pub comment: String,
    pub page: usize,
    pub index: usize,
    pub rank: usize,
}

/// UX evidence for one intended word, measured without changing any state.
#[derive(Debug, Clone)]
pub struct ProbeRecord {
    pub gold: String,
    pub label: String,
    pub rank: Option<usize>,
    pub page: Option<usize>,
    pub top1: Option<String>,
    pub keystrokes: usize,
    pub gold_chars: usize,
    pub missing_ok: bool,
}

pub struct Host {
    profile: Profile,
    store: DictionaryStore,
    dictionary: UserDictionary,
    session: PinyinSession,
    doc: String,
    keystrokes: usize,
    probe_baseline: usize,
    last_update: Option<CompositionUpdate>,
    last_persistence_error: Option<String>,
    rejected_keys: usize,
    last_error: Option<String>,
    english: bool,
}

impl Host {
    pub fn new(profile: Profile, seed: &Seed, scratch: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(scratch)
            .map_err(|error| format!("scratch {}: {error}", scratch.display()))?;
        let path = scratch.join("user-dictionary.json");
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("remove {}: {error}", path.display()))?;
        }
        let seeded = seed_dictionary(&profile, seed);
        let bytes = serde_json::to_vec_pretty(&seeded)
            .map_err(|error| format!("seed dictionary: {error}"))?;
        std::fs::write(&path, bytes)
            .map_err(|error| format!("write {}: {error}", path.display()))?;

        let store = DictionaryStore::new(path);
        let dictionary = store
            .load()
            .map_err(|error| format!("seed dictionary rejected: {error:?}"))?;
        let session = build_session(&profile, &dictionary)?;
        Ok(Self {
            profile,
            store,
            dictionary,
            session,
            doc: String::new(),
            keystrokes: 0,
            probe_baseline: 0,
            last_update: None,
            last_persistence_error: None,
            rejected_keys: 0,
            last_error: None,
            english: false,
        })
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn doc(&self) -> &str {
        &self.doc
    }

    pub fn keystrokes(&self) -> usize {
        self.keystrokes
    }

    pub fn last_update(&self) -> Option<&CompositionUpdate> {
        self.last_update.as_ref()
    }

    pub fn preedit(&self) -> &str {
        self.session.preedit()
    }

    pub fn pending(&self) -> &str {
        self.session.pending_input()
    }

    pub fn composing(&self) -> bool {
        self.session.is_composing()
    }

    pub fn page(&self) -> usize {
        self.session.page()
    }

    pub fn page_count(&self) -> usize {
        self.session.page_count()
    }

    pub fn page_candidates(&self) -> Vec<Candidate> {
        self.session.candidates_on_current_page().to_vec()
    }

    pub fn highlighted_text(&self) -> Option<String> {
        let index = self.session.highlighted()?;
        self.session
            .candidates_on_current_page()
            .get(index)
            .map(|candidate| candidate.text.clone())
    }

    pub fn learning_events(&self) -> usize {
        self.session.pending_learning().len()
    }

    pub fn phrase_events(&self) -> usize {
        self.session.pending_phrase_learning().len()
    }

    pub fn promotions(&self) -> usize {
        self.session.pending_promotions().len()
    }

    pub fn ai_input_available(&self) -> bool {
        self.session.ai_input().is_some()
    }

    pub fn learned_words(&self) -> usize {
        self.dictionary.learned.len()
    }

    pub fn learned_contains(&self, text: &str) -> bool {
        self.dictionary
            .learned
            .iter()
            .any(|entry| entry.text == text)
    }

    pub fn auto_phrase_count(&self) -> usize {
        self.dictionary.auto_phrases.len()
    }

    pub fn word_link_count(&self) -> usize {
        self.dictionary.word_links.len()
    }

    /// Set when the personal dictionary refused a learning batch. The real
    /// platform logs this and keeps typing, so it is never fatal here either.
    pub fn last_persistence_error(&self) -> Option<&str> {
        self.last_persistence_error.as_deref()
    }

    /// Consume a refusal once for event-based diagnostics. Scenario assertions
    /// still read the last result without changing it.
    pub(crate) fn take_persistence_error(&mut self) -> Option<String> {
        self.last_persistence_error.take()
    }

    /// Keys the session refused, exactly as the platform refuses them.
    pub fn rejected_keys(&self) -> usize {
        self.rejected_keys
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// True while the input method is in English mode and consumes no keys.
    pub fn english(&self) -> bool {
        self.english
    }

    pub fn set_english(&mut self, english: bool) {
        self.english = english;
    }

    /// Resets the keystroke counter used by the next probe.
    pub fn mark(&mut self) {
        self.probe_baseline = self.keystrokes;
    }

    pub fn press(&mut self, event: KeyEvent) -> Result<(), String> {
        self.keystrokes += 1;
        if self.english {
            // English mode: the platform consumes nothing and the application
            // receives the key, exactly like a pass-through key event.
            self.apply_host_key(event);
            self.last_update = None;
            self.last_error = None;
            return Ok(());
        }
        self.session.set_host_prefix(&self.doc);
        let snapshot = self.session.clone();
        match self.session.process_key(event) {
            Ok(update) => {
                self.last_error = None;
                self.record(update)
            }
            Err(error) => {
                // The platform restores the previous context and returns
                // FALSE, so the application receives the key instead.
                self.session = snapshot;
                self.rejected_keys += 1;
                self.last_error = Some(format!("{error:?}"));
                self.last_update = None;
                if let Key::Char(character) = event.key {
                    self.doc.push(character);
                }
                Ok(())
            }
        }
    }

    /// Selects the n-th candidate counting from one across every page.
    pub fn pick_global(&mut self, n: usize) -> Result<(), String> {
        if n == 0 {
            return Err("pick expects a one-based candidate number".to_string());
        }
        let page_size = self.session.page_size();
        if page_size == 0 {
            return Err("page size must stay positive".to_string());
        }
        let target = (n - 1) / page_size;
        while self.session.page() < target {
            self.keystrokes += 1;
            let update = self
                .session
                .next_page()
                .map_err(|error| format!("next_page: {error:?}"))?;
            self.record(update)?;
        }
        while self.session.page() > target {
            self.keystrokes += 1;
            let update = self
                .session
                .previous_page()
                .map_err(|error| format!("previous_page: {error:?}"))?;
            self.record(update)?;
        }
        self.keystrokes += 1;
        let update = self
            .session
            .select_candidate((n - 1) % page_size)
            .map_err(|error| format!("select_candidate: {error:?}"))?;
        self.record(update)
    }

    pub fn pick_on_page(&mut self, index: usize) -> Result<(), String> {
        self.keystrokes += 1;
        let update = self
            .session
            .select_candidate(index)
            .map_err(|error| format!("select_candidate: {error:?}"))?;
        self.record(update)
    }

    /// Selects the first candidate with this text across every page.
    pub fn pick_text(
        &mut self,
        text: &str,
        kind: Option<&str>,
        optional: bool,
    ) -> Result<bool, String> {
        let scanned = self.scan()?;
        let found = scanned.iter().find(|candidate| {
            candidate.text == text
                && match kind {
                    Some(kind) => matches_kind(&candidate.comment, kind),
                    None => true,
                }
        });
        match found {
            Some(candidate) => {
                let rank = candidate.rank;
                self.pick_global(rank)?;
                Ok(true)
            }
            None if optional => Ok(false),
            None => Err(format!("no candidate {text:?} of kind {kind:?} is offered")),
        }
    }

    pub fn turn_page(&mut self, forward: bool) -> Result<(), String> {
        self.keystrokes += 1;
        let update = if forward {
            self.session
                .next_page()
                .map_err(|error| format!("next_page: {error:?}"))?
        } else {
            self.session
                .previous_page()
                .map_err(|error| format!("previous_page: {error:?}"))?
        };
        self.record(update)
    }

    pub fn raw(&mut self) -> Result<(), String> {
        self.keystrokes += 1;
        let update = self.session.commit_raw();
        self.record(update)
    }

    pub fn commit(&mut self) -> Result<(), String> {
        self.keystrokes += 1;
        let update = self
            .session
            .commit()
            .map_err(|error| format!("commit: {error:?}"))?;
        self.record(update)
    }

    pub fn cancel(&mut self) -> Result<(), String> {
        self.keystrokes += 1;
        let update = self
            .session
            .cancel()
            .map_err(|error| format!("cancel: {error:?}"))?;
        self.record(update)
    }

    /// Applies a scripted AI reply. Returns whether the session accepted it.
    pub fn ai(
        &mut self,
        corrected: &str,
        reading: Option<&str>,
        stale: bool,
    ) -> Result<bool, String> {
        let Some(mut input) = self.session.ai_input() else {
            return Ok(false);
        };
        if stale {
            // A reply computed for an older composition must never apply.
            input.raw.push('x');
        }
        let update = match reading {
            Some(reading) => self
                .session
                .apply_ai_spelling_candidate(&input, corrected, reading),
            None => self.session.apply_ai_candidate(&input, corrected),
        };
        match update {
            Some(update) => {
                self.record(update)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub fn restart(&mut self) -> Result<(), String> {
        self.dictionary = self
            .store
            .load()
            .map_err(|error| format!("dictionary load: {error:?}"))?;
        self.session = build_session(&self.profile, &self.dictionary)?;
        self.doc.clear();
        self.last_update = None;
        Ok(())
    }

    pub fn set_learning(&mut self, enabled: bool) -> Result<(), String> {
        self.store
            .set_learning_enabled(enabled)
            .map_err(|error| format!("set_learning_enabled: {error:?}"))?;
        self.profile.learning = enabled;
        self.profile.adaptive_ranking = enabled;
        self.dictionary = self
            .store
            .load()
            .map_err(|error| format!("dictionary load: {error:?}"))?;
        self.apply_dictionary()
    }

    pub fn set_host_text(&mut self, text: &str) {
        self.doc = text.to_string();
        self.session.set_host_prefix(&short_suffix(text));
    }

    pub fn host_insert(&mut self, text: &str) {
        self.doc.push_str(text);
        let prefix = short_suffix(&self.doc);
        self.session.set_host_prefix(&prefix);
    }

    pub fn host_backspace(&mut self, count: usize) {
        for _ in 0..count {
            self.doc.pop();
        }
        let prefix = short_suffix(&self.doc);
        self.session.set_host_prefix(&prefix);
    }

    pub fn set_script(&mut self, script: Script) -> Result<(), String> {
        let update = self.session.project_chinese_script(script.into());
        self.session.set_chinese_script(script.into());
        self.profile.script = script;
        self.record(update)
    }

    pub fn set_page_size(&mut self, value: usize) -> Result<(), String> {
        self.session
            .set_page_size(value)
            .map_err(|error| format!("set_page_size: {error:?}"))?;
        self.profile.page_size = value;
        Ok(())
    }

    /// Every candidate the user could reach, without disturbing the session.
    pub fn scan(&self) -> Result<Vec<Scanned>, String> {
        let mut session = self.session.clone();
        let mut scanned = Vec::new();
        loop {
            let page = session.page();
            for (index, candidate) in session.candidates_on_current_page().iter().enumerate() {
                scanned.push(Scanned {
                    text: candidate.text.clone(),
                    comment: candidate.comment.clone(),
                    page,
                    index,
                    rank: scanned.len() + 1,
                });
            }
            if session.page() + 1 >= session.page_count() {
                break;
            }
            session
                .next_page()
                .map_err(|error| format!("scan next_page: {error:?}"))?;
        }
        Ok(scanned)
    }

    pub fn probe(
        &mut self,
        gold: &str,
        label: Option<&str>,
        chars: Option<usize>,
        missing_ok: bool,
    ) -> Result<ProbeRecord, String> {
        let scanned = self.scan()?;
        let found = scanned.iter().find(|candidate| candidate.text == gold);
        let keystrokes = self.keystrokes.saturating_sub(self.probe_baseline);
        self.probe_baseline = self.keystrokes;
        Ok(ProbeRecord {
            gold: gold.to_string(),
            label: label.unwrap_or(gold).to_string(),
            rank: found.map(|candidate| candidate.rank),
            page: found.map(|candidate| candidate.page),
            top1: scanned.first().map(|candidate| candidate.text.clone()),
            keystrokes,
            gold_chars: chars.unwrap_or_else(|| gold.chars().count()).max(1),
            missing_ok,
        })
    }

    /// Minimal editor behaviour for keys the input method does not consume.
    fn apply_host_key(&mut self, event: KeyEvent) {
        match event.key {
            Key::Char(character) => {
                let value = if event.modifiers.shift && character.is_ascii_alphabetic() {
                    character.to_ascii_uppercase()
                } else {
                    character
                };
                self.doc.push(value);
            }
            Key::Space => self.doc.push(' '),
            Key::Enter => self.doc.push('\n'),
            Key::Backspace => {
                self.doc.pop();
            }
            _ => {}
        }
        let prefix = short_suffix(&self.doc);
        self.session.set_host_prefix(&prefix);
    }

    fn record(&mut self, update: CompositionUpdate) -> Result<(), String> {
        let committed = update.commit.clone();
        self.last_update = Some(update);
        let Some(text) = committed else {
            return Ok(());
        };
        if !self.profile.host_edit_succeeds {
            // A refused host edit must leave no personal evidence behind.
            return Ok(());
        }
        self.session
            .finish_repair(self.profile.learning && self.profile.adaptive_ranking);
        let prefix = short_suffix(&self.doc);
        self.doc.push_str(&text);
        self.persist(&prefix)
    }

    fn persist(&mut self, prefix: &str) -> Result<(), String> {
        let promotions = self.session.pending_promotions().to_vec();
        let phrases = self.session.pending_phrase_learning().to_vec();
        let words = self.session.pending_learning().to_vec();
        if promotions.is_empty() && phrases.is_empty() && words.is_empty() {
            return Ok(());
        }
        let generation = self.dictionary.generation;
        let outcome = self
            .store
            .commit_selection_if_generation(generation, &promotions, &phrases, &words, prefix)
            .map_err(|error| {
                format!(
                    "{error:?} (promotions={}, phrases={}, words={}, prefix_chars={})",
                    promotions.len(),
                    phrases.len(),
                    words.len(),
                    prefix.chars().count()
                )
            });
        if let Err(error) = outcome {
            // A refused learning batch must never break the session, the
            // candidate window, or the host document.
            let data = &self.dictionary;
            let ranking_candidates: usize = data
                .rankings
                .iter()
                .map(|order| order.candidates.len())
                .sum();
            let largest_order = data
                .rankings
                .iter()
                .map(|order| order.candidates.len())
                .max()
                .unwrap_or(0);
            self.last_persistence_error = Some(format!(
                "{error}; stored orders={}, ranking candidates={}, largest order={}, learned={}, recent={}, links={}, entries={}, auto_phrases={}",
                data.rankings.len(),
                ranking_candidates,
                largest_order,
                data.learned.len(),
                data.recent_words.len(),
                data.word_links.len(),
                data.entries.len(),
                data.auto_phrases.len()
            ));
            return Ok(());
        }
        self.last_persistence_error = None;
        self.dictionary = self
            .store
            .load()
            .map_err(|error| format!("dictionary load: {error:?}"))?;
        self.apply_dictionary()
    }

    fn apply_dictionary(&mut self) -> Result<(), String> {
        self.session
            .set_ranking_orders(Arc::new(self.dictionary.rankings.clone()));
        self.session
            .set_ranking_snapshot(Arc::new(self.dictionary.ranking_snapshot()));
        self.session
            .set_auto_phrase_lexicon(auto_phrase_index(&self.dictionary)?);
        Ok(())
    }
}

fn seed_dictionary(profile: &Profile, seed: &Seed) -> UserDictionary {
    UserDictionary {
        learning_enabled: profile.learning,
        adaptive_ranking_enabled: profile.adaptive_ranking,
        entries: seed
            .entries
            .iter()
            .map(|entry| DictionaryEntry {
                pinyin: entry.pinyin.clone(),
                text: entry.text.clone(),
                weight: entry.weight,
            })
            .collect(),
        learned: seed
            .learned
            .iter()
            .map(|entry| LearnedEntry {
                pinyin: entry.pinyin.clone(),
                text: entry.text.clone(),
                count: entry.count,
            })
            .collect(),
        auto_phrases: seed
            .auto_phrases
            .iter()
            .map(|phrase| AutoPhrase {
                pinyin: phrase.pinyin.clone(),
                text: phrase.text.clone(),
            })
            .collect(),
        ..UserDictionary::default()
    }
}

fn build_session(profile: &Profile, data: &UserDictionary) -> Result<PinyinSession, String> {
    let base = match &profile.lexicon {
        LexiconSource::Builtin => Lexicon::builtin(),
        LexiconSource::Tsv { data } => Lexicon::from_tsv(data),
        LexiconSource::Synthetic { reading, count } => {
            Lexicon::from_tsv(&synthetic_tsv(reading, *count))
        }
    }
    .map_err(|error| format!("lexicon: {error:?}"))?;
    let overlay = data
        .base_lexicon_tsv()
        .map_err(|error| format!("personal lexicon: {error:?}"))?;
    let lexicon = base
        .with_overlay(&overlay)
        .map_err(|error| format!("personal overlay: {error:?}"))?;
    let mut session = PinyinSession::from_lexicon(lexicon, profile.page_size)
        .map_err(|error| format!("session: {error:?}"))?;
    session.set_chinese_script(profile.script.into());
    session.set_ranking_orders(Arc::new(data.rankings.clone()));
    session.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
    session.set_auto_phrase_lexicon(auto_phrase_index(data)?);
    Ok(session)
}

fn auto_phrase_index(data: &UserDictionary) -> Result<Option<Arc<Lexicon>>, String> {
    if data.auto_phrases.is_empty() {
        return Ok(None);
    }
    let tsv = data
        .auto_phrase_tsv()
        .map_err(|error| format!("auto phrases: {error:?}"))?;
    let lexicon = Lexicon::from_tsv(&tsv).map_err(|error| format!("auto phrases: {error:?}"))?;
    Ok(Some(Arc::new(lexicon)))
}

fn matches_kind(comment: &str, kind: &str) -> bool {
    match kind {
        "ai" => comment == flower::ai::AI_COMMENT,
        "spelling" => comment.starts_with("[Flower Spelling] "),
        "completion" => comment.starts_with("[Flower Completion] "),
        "plain" => {
            comment != flower::ai::AI_COMMENT
                && !comment.starts_with("[Flower Spelling] ")
                && !comment.starts_with("[Flower Completion] ")
        }
        _ => true,
    }
}

/// `count` distinct single-character words for one reading, so candidate
/// volume limits can be exercised without shipping a large data file.
fn synthetic_tsv(reading: &str, count: usize) -> String {
    let mut tsv = String::new();
    for index in 0..count {
        let code = 0x4E00 + (index % 20000) as u32;
        let character = char::from_u32(code).unwrap_or('\u{4E00}');
        tsv.push_str(&format!(
            "{reading}\t{character}\t{}\n",
            1000 - (index % 500)
        ));
    }
    tsv
}

/// Maps a scenario key name to an engine key event.
pub fn key_event(name: &str, shift: bool, control: bool, alt: bool) -> Result<KeyEvent, String> {
    let key = match name {
        "space" => Key::Space,
        "enter" => Key::Enter,
        "esc" | "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        other => {
            let mut chars = other.chars();
            let Some(first) = chars.next() else {
                return Err("empty key name".to_string());
            };
            if chars.next().is_some() {
                return Err(format!("unknown key name: {other}"));
            }
            Key::Char(first)
        }
    };
    let mut modifiers = Modifiers::NONE;
    if shift {
        modifiers = modifiers.with_shift();
    }
    if control {
        modifiers = modifiers.with_control();
    }
    if alt {
        modifiers = modifiers.with_alt();
    }
    Ok(KeyEvent::new(key, modifiers))
}
