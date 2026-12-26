use super::{
    decoder::{decode, decode_ranked, Choice},
    LearningEvent,
};
use super::{ranking_indices, PromotionEvent, RankingCandidate, RankingOrder};
use super::{Candidate, CompositionUpdate, EngineError, Key, KeyEvent, Lexicon};
use std::{ops::Range, sync::Arc};

#[derive(Debug, Clone)]
struct Confirmed {
    raw: String,
    text: String,
    reading: String,
    events: Vec<LearningEvent>,
}

// For high-frequency two-syllable words, a missing glide or nasal ending
// and a single adjacent-key slip are stronger evidence than a prefix or a
// string of abbreviated syllables. Preserve ordinary readings and initials.
fn likely_short_typo(raw: &[u8], target: &[u8], i: usize) -> bool {
    if raw.len() < 5 || i >= raw.len() {
        return false;
    }
    if target.len() == raw.len() + 1 && raw[i..] == target[i + 1..] {
        let glide = i > 0 && b"iuv".contains(&target[i]) && b"aeo".contains(&raw[i]);
        let nasal = i > 0 && raw[i - 1] == b'n' && target[i] == b'g';
        return glide || nasal;
    }
    if target.len() != raw.len() || raw[i + 1..] != target[i + 1..] {
        return false;
    }
    let position = |key| {
        ["qwertyuiop", "asdfghjkl", "zxcvbnm"]
            .iter()
            .enumerate()
            .find_map(|(row, keys)| {
                keys.bytes()
                    .position(|b| b == key)
                    .map(|x| (row, 2 * x + row))
            })
    };
    match (position(raw[i]), position(target[i])) {
        (Some((r, x)), Some((s, y))) => r.abs_diff(s) <= 1 && x.abs_diff(y) <= 2,
        _ => false,
    }
}

/// Default number of candidates shown on one page.
pub const DEFAULT_PAGE_SIZE: usize = 7;

// Keep all 256 recent orders below one third of the dictionary's 100,000
// records. Word counts and context still cover selections beyond this head.
const SAVED_ORDER_SIZE: usize = 128;

/// Mutable Pinyin composition state.
#[derive(Debug, Clone)]
pub struct PinyinSession {
    chinese_script: crate::ChineseScript,
    lexicon: Lexicon,
    auto_phrase_lexicon: Option<Arc<Lexicon>>,
    page_size: usize,
    candidate_width: Option<u32>,
    page_ranges: Vec<Range<usize>>,
    ranking_orders: Arc<Vec<RankingOrder>>,
    ranking_snapshot: Option<Arc<super::RankingSnapshot>>,
    decode_cache: super::decoder::DecodeCache,
    host_prefix: String,
    ascii_context: AsciiContext,
    pending_promotions: Vec<PromotionEvent>,
    preedit: String,
    raw: String,
    raw_caret: usize,
    enter_literal: bool,
    arrows_edit: bool,
    /// Whether candidates from the emoticon table are offered. Emoticons are a
    /// display preference, never part of the composition state or learning.
    emoji_candidates: bool,
    confirmed: Vec<Confirmed>,
    choices: Vec<Choice>,
    // Captured from the pending ordinary body before AI replaces its identity.
    long_pending_body: bool,
    pending_learning: Vec<LearningEvent>,
    pending_phrase_learning: Vec<LearningEvent>,
    candidates: Vec<Candidate>,
    page: usize,
    highlighted: Option<usize>,
    navigated: bool,
    // Context-local and never serialized. Only the successful-edit callback
    // may accept a selection into the bounded preference list.
    pending_repair: Option<(String, String)>,
    preferred_repairs: Vec<(String, String)>,
    double_quote_open: bool,
    single_quote_open: bool,
}

/// Stable name for hosts that associate one session with one input context.
pub type EngineSession = PinyinSession;

// Keep only the kind of input next to the caret. Neither identifiers nor
// addresses may become personal ranking evidence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum AsciiContext {
    #[default]
    None,
    Number,
    Identifier,
    BeforeColon,
    CompoundIdentifier,
    Address,
}

impl AsciiContext {
    fn is_scheme(token: &str) -> bool {
        ["http", "https", "ftp", "file", "ssh"]
            .iter()
            .any(|scheme| token.eq_ignore_ascii_case(scheme))
    }

    fn has_version_suffix(token: &str) -> bool {
        let Some((release, _)) = token.split_once(['-', '+']) else {
            return false;
        };
        let mut parts = release
            .strip_prefix(['v', 'V'])
            .unwrap_or(release)
            .split('.');
        (0..3).all(|_| {
            parts
                .next()
                .is_some_and(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        }) && parts.next().is_none()
    }

    fn from_prefix(text: &str) -> Self {
        let token = text
            .rsplit(|c: char| !c.is_ascii_graphic())
            .next()
            .unwrap_or_default();
        if (token.len() == 1 && token.as_bytes()[0].is_ascii_uppercase()) || Self::is_scheme(token)
        {
            Self::BeforeColon
        } else if token.contains('@')
            || Self::has_version_suffix(token)
            || token.split_once(':').is_some_and(|(head, tail)| {
                Self::is_scheme(head)
                    || (head.len() == 1
                        && head.as_bytes()[0].is_ascii_alphabetic()
                        && (tail.is_empty() || tail.starts_with('/')))
            })
            || token.contains("://")
            || token.contains(":\\")
            || token.starts_with("www.")
        {
            Self::Address
        } else if token.contains('_')
            && token.starts_with(|c: char| c.is_ascii_alphabetic())
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            Self::CompoundIdentifier
        } else if token.ends_with(|c: char| c.is_ascii_digit()) {
            Self::Number
        } else if token.ends_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            Self::Identifier
        } else {
            Self::None
        }
    }
}

impl PinyinSession {
    /// Return only a category marker for non-Han context, never the original token.
    #[cfg(windows)]
    pub(crate) fn separator_marker(text: &str) -> Option<&'static str> {
        match AsciiContext::from_prefix(text) {
            AsciiContext::Number => Some("0"),
            AsciiContext::Identifier => Some("a"),
            AsciiContext::BeforeColon => Some("C"),
            AsciiContext::CompoundIdentifier => Some("a_"),
            AsciiContext::Address => Some("@"),
            AsciiContext::None => None,
        }
    }
    /// Creates a session backed by the shared embedded lexicon.
    pub fn new() -> Result<Self, EngineError> {
        Self::with_page_size(DEFAULT_PAGE_SIZE)
    }

    /// Creates a session with a custom candidate page size.
    pub fn with_page_size(page_size: usize) -> Result<Self, EngineError> {
        let lexicon = Lexicon::builtin()?;
        Self::from_lexicon(lexicon, page_size)
    }

    /// Creates a session from caller-provided TSV data.
    pub fn from_lexicon_tsv(tsv: &str, page_size: usize) -> Result<Self, EngineError> {
        let lexicon = Lexicon::from_tsv(tsv)?;
        Self::from_lexicon(lexicon, page_size)
    }

    /// Creates a session from an already validated lexicon.
    pub fn from_lexicon(lexicon: Lexicon, page_size: usize) -> Result<Self, EngineError> {
        if page_size == 0 {
            return Err(EngineError::InvalidPageSize { page_size });
        }
        if lexicon.is_empty() && !lexicon.is_dormant() {
            return Err(EngineError::EmptyLexicon);
        }

        Ok(Self {
            chinese_script: crate::ChineseScript::default(),
            lexicon,
            auto_phrase_lexicon: None,
            page_size,
            candidate_width: None,
            page_ranges: Vec::new(),
            ranking_orders: Arc::new(Vec::new()),
            ranking_snapshot: None,
            decode_cache: Default::default(),
            host_prefix: String::new(),
            ascii_context: AsciiContext::None,
            pending_promotions: Vec::new(),
            preedit: String::new(),
            raw: String::new(),
            raw_caret: 0,
            enter_literal: false,
            arrows_edit: false,
            emoji_candidates: true,
            confirmed: Vec::new(),
            choices: Vec::new(),
            long_pending_body: false,
            pending_learning: Vec::new(),
            pending_phrase_learning: Vec::new(),
            candidates: Vec::new(),
            page: 0,
            highlighted: None,
            navigated: false,
            pending_repair: None,
            preferred_repairs: Vec::new(),
            double_quote_open: true,
            single_quote_open: true,
        })
    }

    /// Preserve existing Enter/arrow semantics unless explicitly configured.
    pub fn set_input_options(&mut self, enter_literal: bool, arrows_edit: bool) {
        self.enter_literal = enter_literal;
        self.arrows_edit = arrows_edit;
    }

    /// Enables or removes emoticon (颜文字) candidates. Emoticon rows are marked
    /// in the builtin index, so only rows from the emoticon table are dropped;
    /// ordinary Chinese, English and mixed-language candidates never change.
    pub fn set_emoji_candidates(&mut self, enabled: bool) -> CompositionUpdate {
        if self.emoji_candidates != enabled {
            self.emoji_candidates = enabled;
            if self.is_composing() {
                let selected = self.selected_identity();
                self.refresh_candidates();
                self.restore_selected_identity(selected);
            }
        }
        self.snapshot(true)
    }

    pub fn emoji_candidates(&self) -> bool {
        self.emoji_candidates
    }

    fn at_input_limit(&self) -> bool {
        self.raw.len() + self.confirmed.iter().map(|s| s.raw.len()).sum::<usize>() >= 128
    }

    /// Predict edit keys without cloning candidates or searching the lexicon.
    pub(super) fn predict_edit(&self, event: KeyEvent) -> Option<Result<bool, EngineError>> {
        if event.is_passthrough() {
            return Some(Ok(false));
        }
        if event.is_script_toggle() {
            return Some(Ok(true));
        }
        match event.key {
            Key::Char(c) if c.is_ascii_alphabetic() => {
                Some(if !event.modifiers.shift && self.at_input_limit() {
                    Err(EngineError::InputTooLong)
                } else {
                    Ok(true)
                })
            }
            Key::Backspace
            | Key::Delete
            | Key::Escape
            | Key::PageUp
            | Key::PageDown
            | Key::Left
            | Key::Right
            | Key::Up
            | Key::Down => Some(Ok(self.is_composing())),
            _ => None,
        }
    }

    pub(crate) fn initialize_dormant_lexicon(&mut self, lexicon: Lexicon) {
        debug_assert!(self.lexicon.is_dormant() && !self.is_composing());
        self.lexicon = lexicon;
    }

    /// Processes one key and returns a snapshot of the resulting composition.
    ///
    /// Command-style shortcuts are never consumed. Digit keys `1..=9` select
    /// candidates on the current page. Enter optionally commits literal input.
    pub fn process_key(&mut self, event: KeyEvent) -> Result<CompositionUpdate, EngineError> {
        self.pending_repair = None;
        if event.is_script_toggle() {
            let script = match self.chinese_script {
                crate::ChineseScript::Simplified => crate::ChineseScript::Traditional,
                crate::ChineseScript::Traditional => crate::ChineseScript::Simplified,
            };
            return Ok(self.project_chinese_script(script));
        }
        if event.is_passthrough() {
            return Ok(self.snapshot(false));
        }

        if let Key::Char(character) = event.key {
            if event.modifiers.shift && character.is_ascii_alphabetic() {
                // Preserve all original spelling rather than silently accepting
                // a Chinese candidate when the user types an uppercase literal.
                self.pending_learning.clear();
                self.pending_promotions.clear();
                self.pending_phrase_learning.clear();
                let mut update = self.commit_raw();
                update.handled = true;
                update
                    .commit
                    .get_or_insert_with(String::new)
                    .push(character.to_ascii_uppercase());
                return Ok(update);
            }
        }

        // Platform-neutral callers can also supply Shift plus a digit directly.
        let key = match event.key {
            Key::Char(c) if event.modifiers.shift && c.is_ascii_digit() => {
                Key::Char(b")!@#$%^&*("[(c as u8 - b'0') as usize] as char)
            }
            key => key,
        };
        if let Key::Char(character) = key {
            if self.ascii_separator(character) {
                let mut update = self.commit_literal()?;
                update
                    .commit
                    .get_or_insert_with(String::new)
                    .push(character);
                return Ok(update);
            }
            if let Some(punctuation) = self.chinese_punctuation(character) {
                let mut update = if self.is_composing() {
                    self.commit_current()?
                } else {
                    self.pending_learning.clear();
                    self.pending_promotions.clear();
                    self.pending_phrase_learning.clear();
                    self.snapshot(true)
                };
                update
                    .commit
                    .get_or_insert_with(String::new)
                    .push_str(punctuation);
                return Ok(update);
            }
        }

        match key {
            Key::Char(character) if character.is_ascii_alphabetic() => {
                if self.at_input_limit() {
                    return Err(EngineError::InputTooLong);
                }
                self.pending_learning.clear();
                self.pending_promotions.clear();
                self.pending_phrase_learning.clear();
                self.raw
                    .insert(self.raw_caret, character.to_ascii_lowercase());
                self.raw_caret += 1;
                self.refresh_candidates();
                Ok(self.snapshot(true))
            }
            Key::Char('\'') if self.is_composing() => {
                if self.raw_caret > 0
                    && self.raw.as_bytes()[self.raw_caret - 1] != b'\''
                    && self.raw.as_bytes().get(self.raw_caret) != Some(&b'\'')
                {
                    if self.at_input_limit() {
                        return Err(EngineError::InputTooLong);
                    }
                    self.pending_learning.clear();
                    self.pending_promotions.clear();
                    self.pending_phrase_learning.clear();
                    self.raw.insert(self.raw_caret, '\'');
                    self.raw_caret += 1;
                    self.refresh_candidates();
                }
                Ok(self.snapshot(true))
            }
            Key::Char(character) if character.is_ascii_digit() => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }

                let number = usize::from(character as u8 - b'0');
                if number > self.current_page().len() && self.page != 0 {
                    // Once the user has paged into the list, an out-of-range
                    // shortcut on the short final page must not end composition.
                    return Ok(self.snapshot(true));
                }
                if number == 0 || number > self.current_page().len() {
                    // Preserve an unassigned digit in literal mixed input.
                    let mut update = self.commit_literal()?;
                    update
                        .commit
                        .get_or_insert_with(String::new)
                        .push(character);
                    return Ok(update);
                }
                self.select_candidate(number - 1)
            }
            Key::Backspace => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }

                if self.raw_caret == 0 {
                    if let Some(segment) = self.confirmed.pop() {
                        self.raw_caret = segment.raw.len();
                        self.raw.insert_str(0, &segment.raw);
                    } else {
                        return Ok(self.snapshot(true));
                    }
                } else {
                    self.raw_caret -= 1;
                    self.raw.remove(self.raw_caret);
                }
                self.pending_learning.clear();
                self.pending_promotions.clear();
                self.pending_phrase_learning.clear();
                if self.raw.is_empty() && self.confirmed.is_empty() {
                    self.clear_composition();
                } else {
                    self.refresh_candidates();
                }
                Ok(self.snapshot(true))
            }
            Key::Delete => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                if self.raw_caret < self.raw.len() {
                    self.raw.remove(self.raw_caret);
                    self.pending_learning.clear();
                    self.pending_promotions.clear();
                    self.pending_phrase_learning.clear();
                    if self.raw.is_empty() && self.confirmed.is_empty() {
                        self.clear_composition();
                    } else {
                        self.refresh_candidates();
                    }
                }
                Ok(self.snapshot(true))
            }
            Key::Enter => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                if self.enter_literal
                    || (!self.navigated
                        && self.confirmed.is_empty()
                        && (matches!(
                            self.ascii_context,
                            AsciiContext::Address | AsciiContext::CompoundIdentifier
                        ) || Self::english_word(&self.raw)))
                {
                    self.commit_literal()
                } else {
                    self.commit_current()
                }
            }
            Key::Space => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                if let Some(index) = self.highlighted {
                    self.select_candidate(index)
                } else {
                    self.commit_literal()
                }
            }
            Key::Escape => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                self.clear_composition();
                let mut update = self.snapshot(true);
                update.cancelled = true;
                Ok(update)
            }
            Key::PageDown | Key::Char('+' | '=') => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                self.change_page(1);
                Ok(self.snapshot(true))
            }
            Key::PageUp | Key::Char('-') => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                self.change_page(-1);
                Ok(self.snapshot(true))
            }
            Key::Left => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                if self.arrows_edit
                    || self.raw_caret < self.raw.len()
                    || self.highlighted.map_or(true, |index| index == 0)
                {
                    self.raw_caret = self.raw_caret.saturating_sub(1);
                } else {
                    self.move_highlight(-1);
                }
                Ok(self.snapshot(true))
            }
            Key::Right => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                if self.raw_caret < self.raw.len() {
                    self.raw_caret += 1;
                } else if !self.arrows_edit {
                    self.move_highlight(1);
                }
                Ok(self.snapshot(true))
            }
            Key::Up | Key::Down => {
                if !self.is_composing() {
                    return Ok(self.snapshot(false));
                }
                self.raw_caret = self.raw.len();
                self.move_highlight(if key == Key::Up { -1 } else { 1 });
                Ok(self.snapshot(true))
            }
            Key::Char(_) | Key::Other => Ok(self.snapshot(false)),
        }
    }

    fn english_word(raw: &str) -> bool {
        matches!(
            raw,
            "hello"
                | "world"
                | "code"
                | "test"
                | "mail"
                | "email"
                | "input"
                | "build"
                | "debug"
                | "file"
                | "readme"
                | "index"
                | "server"
                | "localhost"
                | "admin"
                | "user"
                | "windows"
                | "python"
                | "rust"
                | "git"
                | "github"
                | "http"
                | "https"
                | "ftp"
                | "www"
                | "html"
                | "json"
                | "api"
                | "app"
                | "version"
                | "abc"
        )
    }

    fn ascii_separator(&self, c: char) -> bool {
        if self.navigated || !self.confirmed.is_empty() || self.raw_caret != self.raw.len() {
            return false;
        }
        if self.ascii_context == AsciiContext::CompoundIdentifier {
            return c == '_' || (!self.raw.is_empty() && c.is_ascii_digit());
        }
        if self.ascii_context == AsciiContext::Address {
            // The pending segment may itself be valid Pinyin (e.g. /ni?).
            // Keep query delimiters literal before punctuation and paging run.
            return matches!(
                c,
                '.' | ':' | '/' | '\\' | '_' | '?' | '&' | '#' | '@' | '%' | '+' | '~' | '[' | ']'
            ) || (!self.raw.is_empty() && (c.is_ascii_digit() || matches!(c, '-' | '=')));
        }
        if self.raw.is_empty() {
            return match self.ascii_context {
                AsciiContext::Number => matches!(c, '.' | ':' | '/'),
                AsciiContext::Identifier => c == '_',
                AsciiContext::BeforeColon => matches!(c, ':' | '_'),
                _ => false,
            };
        }
        match c {
            ':' => AsciiContext::is_scheme(&self.raw),
            '_' | '@' => {
                self.raw.len() >= 3
                    && (Self::english_word(&self.raw)
                        || !self.choices.first().is_some_and(|c| {
                            c.consumed == self.raw.len()
                                && c.candidate.comment.replace('\'', "") == self.raw
                        }))
            }
            '.' | '/' | '\\' => Self::english_word(&self.raw),
            '0'..='9' => {
                matches!(
                    self.raw.as_str(),
                    "v" | "abc" | "ipv" | "win" | "utf" | "version"
                )
            }
            _ => false,
        }
    }

    fn chinese_punctuation(&mut self, character: char) -> Option<&'static str> {
        Some(match character {
            ',' => "，",
            '.' => "。",
            '?' => "？",
            '!' => "！",
            ';' => "；",
            ':' => "：",
            '(' => "（",
            ')' => "）",
            '[' => "【",
            ']' => "】",
            '<' => "《",
            '>' => "》",
            '/' | '\\' => "、",
            '~' => "～",
            '^' => "……",
            '_' => "——",
            '@' => "@",
            '#' => "#",
            '$' => "$",
            '%' => "%",
            '&' => "&",
            '*' => "*",
            '+' => "+",
            '{' => "{",
            '}' => "}",
            '|' => "|",
            '`' => "`",
            '"' => {
                let text = if self.double_quote_open { "“" } else { "”" };
                self.double_quote_open = !self.double_quote_open;
                text
            }
            '\'' if !self.is_composing() => {
                let text = if self.single_quote_open { "‘" } else { "’" };
                self.single_quote_open = !self.single_quote_open;
                text
            }
            _ => return None,
        })
    }

    /// Selects and commits a zero-based candidate from the current page.
    pub fn select_candidate(&mut self, index: usize) -> Result<CompositionUpdate, EngineError> {
        if !self.is_composing() {
            return Err(EngineError::NoActiveComposition);
        }

        let candidate_count = self.current_page().len();
        if index >= candidate_count {
            return Err(EngineError::CandidateOutOfRange {
                index,
                candidate_count,
            });
        }
        let choice = self
            .choices
            .get(self.page_ranges[self.page].start + index)
            .cloned()
            .ok_or(EngineError::CandidateOutOfRange {
                index,
                candidate_count,
            })?;

        if choice.candidate.is_ai()
            || choice.candidate.is_spelling()
            || choice.candidate.is_completion()
        {
            let repair = (choice.candidate.is_spelling()
                && self.confirmed.is_empty()
                && (self.page != 0 || index != 0))
                .then(|| (self.raw.clone(), choice.candidate.text.clone()));
            let corrected = if choice.candidate.is_spelling() || choice.candidate.is_completion() {
                self.confirmed
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>()
                    + &choice.candidate.text
            } else {
                choice.candidate.text
            };
            self.clear_composition();
            let mut update = self.snapshot(true);
            self.pending_repair = repair;
            update.commit = Some(self.chinese_script.convert(&corrected));
            return Ok(update);
        }
        let promotion = self.promotion_for(&choice);
        let raw = self.raw[..choice.consumed].to_owned();
        self.raw.drain(..choice.consumed);
        self.raw_caret = self.raw.len();
        self.confirmed.push(Confirmed {
            raw,
            text: choice.candidate.text,
            reading: choice.candidate.comment,
            events: choice.events,
        });
        if self.raw.is_empty() {
            let update = self.commit_literal()?;
            self.pending_promotions.extend(promotion);
            Ok(update)
        } else {
            self.pending_learning.clear();
            self.refresh_candidates();
            Ok(self.snapshot(true))
        }
    }

    /// Commits the highlighted candidate or the raw Pinyin input.
    pub fn commit(&mut self) -> Result<CompositionUpdate, EngineError> {
        if !self.is_composing() {
            return Err(EngineError::NoActiveComposition);
        }
        self.commit_current()
    }

    /// Cancels the active composition without committing text.
    pub fn cancel(&mut self) -> Result<CompositionUpdate, EngineError> {
        if !self.is_composing() {
            return Err(EngineError::NoActiveComposition);
        }
        self.clear_composition();
        let mut update = self.snapshot(true);
        update.cancelled = true;
        Ok(update)
    }

    /// A host reset separates input fields, even when the last word was
    /// already committed. Esc within one field keeps quotes and repairs.
    pub(super) fn reset_context(&mut self) -> Option<CompositionUpdate> {
        let active = self.is_composing();
        self.clear_composition();
        self.preferred_repairs.clear();
        self.double_quote_open = true;
        self.single_quote_open = true;
        active.then(|| {
            let mut update = self.snapshot(true);
            update.cancelled = true;
            update
        })
    }

    /// Moves to the next candidate page, if one exists.
    pub fn next_page(&mut self) -> Result<CompositionUpdate, EngineError> {
        if !self.is_composing() {
            return Err(EngineError::NoActiveComposition);
        }
        self.change_page(1);
        Ok(self.snapshot(true))
    }

    /// Moves to the previous candidate page, if one exists.
    pub fn previous_page(&mut self) -> Result<CompositionUpdate, EngineError> {
        if !self.is_composing() {
            return Err(EngineError::NoActiveComposition);
        }
        self.change_page(-1);
        Ok(self.snapshot(true))
    }

    /// Changes the candidate page size while preserving valid page state.
    pub fn set_page_size(&mut self, page_size: usize) -> Result<(), EngineError> {
        if page_size == 0 {
            return Err(EngineError::InvalidPageSize { page_size });
        }

        self.page_size = page_size;
        let selected = self.selected_identity();
        self.apply_first_page_quotas();
        self.apply_emoji_page_quotas();
        self.rebuild_pages();
        self.restore_selected_identity(selected);
        Ok(())
    }

    /// Reprojects without changing raw input, confirmed identities or learning.
    pub fn project_chinese_script(&mut self, script: crate::ChineseScript) -> CompositionUpdate {
        let selected = self.selected_identity();
        self.chinese_script = script;
        self.pending_learning.clear();
        self.pending_phrase_learning.clear();
        self.pending_promotions.clear();
        self.refresh_candidates();
        self.restore_selected_identity(selected);
        self.snapshot(true)
    }

    /// Initialization-only setter; active composition uses projection above.
    pub fn set_chinese_script(&mut self, script: crate::ChineseScript) -> bool {
        if self.is_composing() {
            return false;
        }
        self.chinese_script = script;
        true
    }

    /// Retains the host's width hint for compatibility. Pages always use the
    /// configured count, preserving the absolute highlighted candidate.
    pub fn set_candidate_width(&mut self, width: Option<u32>) -> CompositionUpdate {
        self.candidate_width = width;
        self.rebuild_pages();
        self.snapshot(true)
    }

    /// Changes the next decode's ordering, never the currently displayed choices.
    pub fn set_ranking_orders(&mut self, orders: Arc<Vec<RankingOrder>>) {
        self.ranking_orders = orders;
    }

    pub fn set_ranking_snapshot(&mut self, snapshot: Arc<super::RankingSnapshot>) {
        if !self
            .ranking_snapshot
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &snapshot))
        {
            self.decode_cache = Default::default();
        }
        self.ranking_snapshot = Some(snapshot);
    }

    /// Caller supplies only freshly verified text, never preedit or AI context.
    pub fn set_host_prefix(&mut self, prefix: &str) {
        self.ascii_context = AsciiContext::from_prefix(prefix);
        let prefix: String = prefix
            .chars()
            .rev()
            .take_while(|c| super::is_han(*c))
            .take(32)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if self.host_prefix == prefix {
            return;
        }
        // A freshly verified host context can change the best homophone.
        // Keep a deliberate selection, but let the default follow the new #1.
        let selected = self.selected_identity().filter(|(_, navigated)| *navigated);
        self.host_prefix = prefix;
        if self.is_composing() {
            self.refresh_candidates();
            self.restore_selected_identity(selected);
        }
    }

    /// Events require a successful, safe host commit before they may be applied.
    pub fn pending_promotions(&self) -> &[PromotionEvent] {
        &self.pending_promotions
    }

    pub fn page_size(&self) -> usize {
        self.page_size
    }

    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    pub fn pending_input(&self) -> &str {
        &self.raw
    }

    /// Events are not permission to persist: the host must first confirm a safe successful edit.
    pub fn pending_learning(&self) -> &[LearningEvent] {
        &self.pending_learning
    }

    /// Novel words formed by at least two explicit ordinary selections.
    /// Successful host editing and privacy checks are still required.
    pub fn pending_phrase_learning(&self) -> &[LearningEvent] {
        &self.pending_phrase_learning
    }

    /// Replace the small personal index only between compositions.
    pub fn set_auto_phrase_lexicon(&mut self, lexicon: Option<Arc<Lexicon>>) {
        if !self.is_composing() {
            self.auto_phrase_lexicon = lexicon;
        }
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn page_count(&self) -> usize {
        self.page_ranges.len()
    }

    pub fn highlighted(&self) -> Option<usize> {
        self.highlighted
    }

    pub fn is_composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// Candidates on the current page.
    pub fn candidates_on_current_page(&self) -> &[Candidate] {
        self.current_page()
    }

    /// Candidates across all pages in display order, for hosts that own the
    /// candidate panel and need to render the complete lookup table.
    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    fn commit_current(&mut self) -> Result<CompositionUpdate, EngineError> {
        if let Some(index) = self.highlighted {
            let absolute = self.page_ranges[self.page].start + index;
            if self
                .choices
                .get(absolute)
                .is_some_and(|choice| choice.consumed == self.raw.len())
            {
                return self.select_candidate(index);
            }
            // Follow an explicitly highlighted prefix just as Space would.
            // Only finish when the remaining candidate covers the entire tail.
            if self.navigated {
                let mut next = self.clone();
                next.select_candidate(index)?;
                if next.choices.first().is_some_and(|c| {
                    c.consumed == next.raw.len()
                        && !c.candidate.is_completion()
                        && !c.candidate.is_spelling()
                        && !c.candidate.is_ai()
                }) {
                    *self = next;
                    return self.select_candidate(0);
                }
            }
        }
        self.commit_literal()
    }

    /// Commit the complete original spelling, including selected but uncommitted segments.
    /// Explicit literal conversion never creates learning or ranking events.
    pub fn commit_raw(&mut self) -> CompositionUpdate {
        if !self.is_composing() {
            return self.snapshot(false);
        }
        let text = self
            .confirmed
            .iter()
            .map(|segment| segment.raw.as_str())
            .collect::<String>()
            + &self.raw;
        self.clear_composition();
        let mut update = self.snapshot(true);
        update.commit = Some(text);
        update
    }

    /// Source for a suggestion, not permission to cross the host privacy boundary.
    pub fn ai_input(&self) -> Option<crate::ai::AiInput> {
        if !self.is_composing()
            // Do not let a late background correction replace a repair already
            // offered as the default action.
            || self.choices.first().is_some_and(|c| c.candidate.is_spelling())
            || self.raw_caret != self.raw.len()
            || self.page != 0
            || self.highlighted != Some(0)
        {
            return None;
        }
        let choice = self.choices.iter().find(|c| {
            c.consumed == self.raw.len()
                && !c.candidate.is_spelling()
                && !c.candidate.is_ai()
                && !c.candidate.is_completion()
        })?;
        let prefix: String = self.confirmed.iter().map(|s| s.text.as_str()).collect();
        let source = prefix + &choice.candidate.text;
        if !crate::ai::eligible_spelling_text(&source) {
            return None;
        }
        let raw: String = self.confirmed.iter().map(|s| s.raw.as_str()).collect();
        let reading = self
            .confirmed
            .iter()
            .map(|s| s.reading.as_str())
            .chain(std::iter::once(choice.candidate.comment.as_str()))
            .filter(|reading| !reading.is_empty())
            .collect::<Vec<_>>()
            .join("'");
        let input = crate::ai::AiInput {
            reading,
            raw: raw + &self.raw,
            source,
        };
        (4..=128).contains(&input.raw.len()).then_some(input)
    }

    pub fn apply_ai_candidate(
        &mut self,
        expected: &crate::ai::AiInput,
        corrected: &str,
    ) -> Option<CompositionUpdate> {
        if self.ai_input().as_ref() != Some(expected)
            || !crate::ai::valid_correction(&expected.source, corrected)
            || self.conflicts_with_preference(corrected, &expected.reading, None)
        {
            return None;
        }
        Some(self.insert_ai_candidate(corrected, None))
    }

    pub fn apply_ai_spelling_candidate(
        &mut self,
        expected: &crate::ai::AiInput,
        corrected: &str,
        reading: &str,
    ) -> Option<CompositionUpdate> {
        if self.ai_input().as_ref() != Some(expected) {
            return None;
        }
        let span = crate::ai::spelling_change_span(
            &expected.raw,
            &expected.source,
            &expected.reading,
            corrected,
            reading,
        )?;
        if self.conflicts_with_preference(corrected, reading, Some(span)) {
            return None;
        }
        Some(self.insert_ai_candidate(corrected, Some(reading)))
    }

    // A late suggestion must not remove a pinned dictionary identity or
    // promote a suppressed identity. Check both the full and pending spans.
    fn conflicts_with_preference(
        &self,
        corrected: &str,
        reading: &str,
        spelling: Option<(std::ops::Range<usize>, std::ops::Range<usize>)>,
    ) -> bool {
        let Some(snapshot) = self
            .ranking_snapshot
            .as_ref()
            .filter(|s| !s.preferences.is_empty())
        else {
            return false;
        };
        // The model may return either script. Match the exact reading in each
        // representation, even if a hidden row no longer exists in the list.
        let managed = |text: &str, pronunciation: &str| {
            let matches = |t: &str| {
                snapshot
                    .preferences
                    .get(t)
                    .is_some_and(|p| p.contains_key(pronunciation))
            };
            snapshot
                .preference_for(self.chinese_script, text, pronunciation)
                .is_some()
                || matches(&crate::ChineseScript::Simplified.convert(text))
                || matches(&crate::ChineseScript::Traditional.convert(text))
        };
        if managed(corrected, reading) {
            return true;
        }
        let prefix: String = self.confirmed.iter().map(|s| s.text.as_str()).collect();
        let display = self.chinese_script.convert(corrected);
        // Detect an actual collision with a managed choice using exactly the
        // same projection as insert_ai_candidate, including phrase conversion.
        if self.choices.iter().any(|c| {
            c.consumed == self.raw.len()
                && snapshot
                    .visible_preference(self.chinese_script, &c.candidate)
                    .is_some()
                && Self::candidate_output(self.chinese_script, &prefix, &c.candidate) == display
        }) {
            return true;
        }
        if prefix.is_empty() {
            return false;
        }
        // A sentence suggestion can change a confirmed character. Use the
        // aligned boundary, not a byte/text prefix match, to check the suffix.
        let mut boundary = prefix.chars().count();
        if let Some((old, new)) = spelling {
            if old.start < boundary && old.end <= boundary {
                boundary = boundary - old.end + new.end;
            } else if old.start < boundary
                && old.len() != new.len()
                && !corrected.starts_with(&prefix)
            {
                // An edit straddling the boundary has no independent suffix.
                return false;
            }
        }
        let tail: String = corrected.chars().skip(boundary).collect();
        let pending = reading
            .split('\'')
            .skip(boundary)
            .collect::<Vec<_>>()
            .join("'");
        managed(&tail, &pending)
    }

    fn insert_ai_candidate(&mut self, corrected: &str, reading: Option<&str>) -> CompositionUpdate {
        let selected = self.selected_identity();
        let prefix: String = self.confirmed.iter().map(|s| s.text.as_str()).collect();
        let display = self.chinese_script.convert(corrected);
        self.choices.retain(|c| {
            // A local homophone of the same repaired reading remains useful
            // when the model is bound to the source characters (那里 / 哪里).
            !c.candidate.is_ai()
                && (!c.candidate.is_spelling()
                    || reading.is_some_and(|r| {
                        c.candidate.comment.strip_prefix(Candidate::SPELLING_PREFIX) == Some(r)
                    }))
                && (c.consumed != self.raw.len()
                    || Self::candidate_output(self.chinese_script, &prefix, &c.candidate)
                        != display)
        });
        let mut choice = Choice::word(
            Candidate::new(corrected, crate::ai::AI_COMMENT),
            self.raw.len(),
            1,
        );
        choice.events.clear();
        let insertion = self
            .choices
            .iter()
            .position(|c| {
                c.consumed == self.raw.len()
                    && !c.candidate.is_ai()
                    && !c.candidate.is_spelling()
                    && !c.candidate.is_completion()
            })
            .map_or(0, |index| index + 1);
        self.choices.insert(insertion, choice);
        self.rebuild_display_candidates();
        self.apply_first_page_quotas();
        self.apply_emoji_page_quotas();
        self.rebuild_pages();
        self.restore_selected_identity(selected);
        self.snapshot(true)
    }

    fn commit_literal(&mut self) -> Result<CompositionUpdate, EngineError> {
        let text = self
            .confirmed
            .iter()
            .map(|s| s.text.as_str())
            .collect::<String>()
            + &self.raw;
        let events: Vec<_> = if self.raw.is_empty() {
            self.confirmed
                .iter()
                .flat_map(|s| s.events.clone())
                .collect()
        } else {
            Vec::new()
        };
        let phrase = self.completed_phrase();
        self.clear_composition();
        self.pending_learning = events;
        self.pending_phrase_learning.extend(phrase);
        let mut update = self.snapshot(true);
        update.commit = Some(self.chinese_script.convert(&text));
        Ok(update)
    }

    fn completed_phrase(&self) -> Option<LearningEvent> {
        if !self.raw.is_empty() || self.confirmed.len() < 2 {
            return None;
        }
        let text: String = self.confirmed.iter().map(|s| s.text.as_str()).collect();
        let pinyin = self
            .confirmed
            .iter()
            .map(|s| s.reading.as_str())
            .collect::<Vec<_>>()
            .join("'");
        if !super::learnable_auto_phrase(&pinyin, &text)
            || self.lexicon.contains_exact_pair(&pinyin, &text)
            || self
                .auto_phrase_lexicon
                .as_ref()
                .is_some_and(|l| l.contains_exact_pair(&pinyin, &text))
        {
            return None;
        }
        Some(LearningEvent { pinyin, text })
    }

    fn refresh_candidates(&mut self) {
        self.navigated = false;
        self.preedit = self.chinese_script.convert(
            &(self
                .confirmed
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>()
                + &self.raw),
        );
        let prefix = self.host_prefix.clone()
            + &self
                .confirmed
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>();
        let decode_current = |lexicon: &Lexicon| match &self.ranking_snapshot {
            Some(snapshot) => decode_ranked(lexicon, &self.raw, snapshot, &prefix),
            None => decode(lexicon, &self.raw),
        };
        self.choices = self
            .auto_phrase_lexicon
            .as_ref()
            .map(|lexicon| decode_current(lexicon))
            .unwrap_or_default();
        if self.raw_caret == self.raw.len() && self.confirmed.is_empty() {
            self.choices.extend(
                self.decode_cache.decode(
                    &self.lexicon,
                    &self.raw,
                    self.ranking_snapshot
                        .as_deref()
                        .map(|s| (s, prefix.as_str())),
                ),
            );
        } else {
            self.decode_cache = Default::default();
            self.choices.extend(decode_current(&self.lexicon));
        }
        if !self.emoji_candidates {
            self.choices.retain(|choice| !choice.emoji);
        }
        if self.ranking_snapshot.is_some() {
            self.choices.sort_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then_with(|| a.candidate.text.cmp(&b.candidate.text))
            });
        }
        // 颜文字跟着同键第一个普通候选：`xixi` 仍以汉字开头，但 (●'◡'●)
        // 留在第一页里，而不是被同音字挤到后面。
        if self.emoji_candidates
            && self.choices.len() > 1
            && self.choices.iter().any(|choice| choice.emoji)
            && !self.choices[0].emoji
        {
            let mut emoji = Vec::new();
            let mut rest = Vec::new();
            for choice in self.choices.drain(..) {
                if choice.emoji {
                    emoji.push(choice);
                } else {
                    rest.push(choice);
                }
            }
            let mut ordered = Vec::with_capacity(rest.len() + emoji.len());
            let mut rest = rest.into_iter();
            if let Some(first) = rest.next() {
                ordered.push(first);
            }
            ordered.extend(emoji);
            ordered.extend(rest);
            self.choices = ordered;
        }
        use super::CandidatePreference::{Hide, Lower, Pin};
        if let Some(snapshot) = self
            .ranking_snapshot
            .as_ref()
            .filter(|s| !s.preferences.is_empty())
        {
            // Resolve actions before projection merges identical words.
            // An exact pin owns the learning identity over its alias.
            let action =
                |c: &Choice| snapshot.visible_preference(self.chinese_script, &c.candidate);
            self.choices.retain(|c| action(c) != Some(Hide));
            self.choices.sort_by_cached_key(|c| match action(c) {
                Some(Pin) if snapshot.preference(&c.candidate) == Some(Pin) => 0,
                Some(Pin) => 1,
                Some(Lower) => 3,
                _ => 2,
            });
        }
        let mut seen_choices = std::collections::HashSet::new();
        self.choices.retain(|choice| {
            seen_choices.insert((
                choice.candidate.text.clone(),
                choice.candidate.comment.clone(),
                choice.consumed,
            ))
        });
        let (complete, partial): (Vec<_>, Vec<_>) = self
            .choices
            .drain(..)
            .partition(|choice| choice.consumed == self.raw.len());
        if let Some(saved) = self
            .ranking_orders
            .iter()
            .find(|order| order.input == self.raw)
            .filter(|_| self.ranking_snapshot.is_none())
        {
            // Restore only the slots that can be saved. Ranking all rows
            // pushes every display-only choice to the end after one selection.
            let slots: Vec<_> = complete
                .iter()
                .enumerate()
                .filter_map(|(i, c)| self.rankable(c).then_some(i))
                .collect();
            let identities: Vec<_> = slots
                .iter()
                .map(|&i| Self::ranking_candidate(&complete[i]))
                .collect();
            let ranked: Vec<_> = ranking_indices(&identities, saved)
                .into_iter()
                .map(|i| complete[slots[i]].clone())
                .collect();
            self.choices = complete;
            for (slot, choice) in slots.into_iter().zip(ranked) {
                self.choices[slot] = choice;
            }
        } else {
            self.choices = complete;
        }
        // A low-weight exact label (CLI, GUID) otherwise outranks Chinese
        // initials. Keep the leading dictionary word ahead of the label,
        // without searching past better-ranked compositions or changing
        // any explicit preference.
        let short_label = self.choices.first().is_some_and(|c| self.is_short_label(c));
        if short_label
            && self.choices.get(1).is_some_and(|next| {
                next.weight > 0
                    && !next.events.is_empty()
                    && !self.ranking_snapshot.as_ref().is_some_and(|s| {
                        s.visible_preference(self.chinese_script, &self.choices[0].candidate)
                            .is_some()
                            || s.visible_preference(self.chinese_script, &next.candidate)
                                == Some(Lower)
                    })
            })
        {
            self.choices.swap(0, 1);
        }
        // Classify the pending body before appending prefixes and before
        // projecting confirmed text. Short labels share the page with their
        // full alternatives even if they happen to have four letters.
        let long = !short_label
            && self
                .choices
                .first()
                .is_some_and(|c| c.candidate.text.chars().count() > 3);
        self.choices.extend(partial);
        self.long_pending_body = long;
        if long {
            self.choices.sort_by_key(|c| {
                if c.consumed == self.raw.len() {
                    0
                } else if (2..=3).contains(&c.candidate.text.chars().count()) {
                    1
                } else if c.candidate.text.chars().count() == 1 {
                    2
                } else {
                    3
                }
            });
        }
        let mut proposals = Vec::new();
        if !self
            .auto_phrase_lexicon
            .as_ref()
            .is_some_and(|lexicon| !lexicon.exact_choices(&self.raw).is_empty())
        {
            let mut complete = self
                .choices
                .iter()
                .take(3)
                .filter(|c| c.consumed == self.raw.len())
                .map(|c| &c.candidate);
            let mut queries = 0;
            // Prefer a recognized clause over an edit dropping a whole
            // syllable, even when an intact homophone ranks second.
            if let Some(clause) = complete
                .clone()
                .find_map(|c| self.lexicon.clause_initial(&self.raw, c, &mut queries))
            {
                proposals = clause;
            } else if !self.has_intact_vowel_word() {
                if self.ranking_snapshot.is_some() && self.lexicon.uses_spoken_ranking() {
                    proposals.extend(self.lexicon.common_spelling_variant(&self.raw));
                }
                proposals.extend(self.lexicon.short_spelling_choices(&self.raw));
                proposals.extend(self.time_prefix_repair());
                proposals.extend(
                    self.lexicon
                        .composed_spelling_choices(&self.raw, complete.next()),
                );
            }
        }
        if let Some(s) = self.ranking_snapshot.as_ref() {
            proposals.retain(|c| {
                !matches!(
                    s.visible_preference(self.chinese_script, &c.candidate),
                    Some(Hide | Lower)
                )
            });
        }
        let mut spelling = Vec::new();
        for choice in proposals {
            // A valid full/mixed match is already an ordinary word. A nearby
            // spelling probe must not replace its canonical identity or learning.
            if self
                .choices
                .iter()
                .any(|c| c.consumed == self.raw.len() && c.candidate.text == choice.candidate.text)
            {
                continue;
            }
            spelling.push(choice);
            if spelling.len() == 1 {
                break;
            }
        }
        let insertion = usize::from(!self.choices.is_empty());
        let insertion = if spelling.first().is_some_and(|c| self.prefer_repair(c)) {
            0
        } else {
            insertion
        };
        self.choices.splice(insertion..insertion, spelling);
        if self.raw_caret == self.raw.len() {
            if let Some(completion) = self.local_completion(&prefix) {
                let prefix: String = self.confirmed.iter().map(|c| c.text.as_str()).collect();
                let output =
                    Self::candidate_output(self.chinese_script, &prefix, &completion.candidate);
                if !self.choices.iter().any(|c| {
                    c.consumed == self.raw.len()
                        && Self::candidate_output(self.chinese_script, &prefix, &c.candidate)
                            == output
                }) {
                    let mut insertion = usize::from(!self.choices.is_empty());
                    if self
                        .choices
                        .get(insertion)
                        .is_some_and(|c| c.candidate.is_spelling())
                    {
                        insertion += 1;
                    }
                    self.choices.insert(insertion, completion);
                }
            }
        }
        self.rebuild_display_candidates();
        self.apply_first_page_quotas();
        self.apply_emoji_page_quotas();
        self.page = 0;
        self.highlighted = if self.candidates.is_empty() {
            None
        } else {
            Some(0)
        };
        self.page_ranges.clear();
        self.rebuild_pages();
    }

    fn local_completion(&self, prefix: &str) -> Option<Choice> {
        // Compare evidence only inside each trie. An explicit pin still
        // wins across tries, and personal phrases keep their own priority.
        #[derive(Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
        struct Priority {
            pinned: bool,
            context: i64,
            continuation: i64,
            habit: i64,
        }
        use super::CandidatePreference::{Hide, Lower, Pin};
        let leading = self.choices.iter().find(|c| {
            c.consumed == self.raw.len() && !c.candidate.is_spelling() && !c.candidate.is_ai()
        });
        let priority = |text: &str, reading: &str| {
            if leading.is_some_and(|c| {
                text.len() <= c.candidate.text.len() || !text.starts_with(&c.candidate.text)
            }) {
                return None;
            }
            let Some(snapshot) = self.ranking_snapshot.as_ref() else {
                return Some(Priority::default());
            };
            let action = snapshot.preference_for(self.chinese_script, text, reading);
            if matches!(action, Some(Hide | Lower)) {
                return None;
            }
            Some(Priority {
                pinned: action == Some(Pin),
                context: snapshot.personal_link_bonus(prefix, reading, text),
                continuation: leading.map_or(0, |c| {
                    snapshot.continuation_bonus(&c.candidate, reading, text, self.chinese_script)
                }),
                habit: snapshot.word_bonus(reading, text),
            })
        };
        // Spend at most a quarter of this key's shared search budget on the
        // small personal trie. Return unused work to the builtin dictionary.
        let mut budget = (512, 4096);
        let personal = self.auto_phrase_lexicon.as_ref().and_then(|lexicon| {
            let mut allowance = (128, 1024);
            let found = lexicon.completion_matching(&self.raw, &mut allowance, priority);
            budget.0 -= 128 - allowance.0;
            budget.1 -= 1024 - allowance.1;
            found
        });
        if let Some((Priority { pinned: true, .. }, choice)) = personal {
            return Some(choice);
        }
        let builtin = self
            .lexicon
            .completion_matching(&self.raw, &mut budget, priority);
        match (personal, builtin) {
            (_, Some((Priority { pinned: true, .. }, pinned))) => Some(pinned),
            (Some((_, learned)), _) => Some(learned),
            (_, fallback) => fallback.map(|(_, choice)| choice),
        }
    }

    /// Keeps at most one emoticon (颜文字) candidate per candidate window page.
    ///
    /// Emoticons are moved next to the leading word while decoding, so several of
    /// them can land on the first page and crowd out ordinary words. Anything past
    /// the first emoticon of a page is dropped from the real choices; the ordinary
    /// candidates behind it simply move up into the freed slot. Pages are still
    /// cut by `page_size` afterwards, so each window shows one emoticon at most.
    fn apply_emoji_page_quotas(&mut self) {
        if !self.emoji_candidates || self.page_size == 0 || self.choices.len() <= 1 {
            return;
        }
        if !self.choices.iter().any(|choice| choice.emoji) {
            return;
        }
        let mut kept_choices = Vec::with_capacity(self.choices.len());
        let mut kept_candidates = Vec::with_capacity(self.candidates.len());
        let mut pages_with_emoji = std::collections::HashSet::new();
        for (choice, candidate) in self.choices.drain(..).zip(self.candidates.drain(..)) {
            if choice.emoji {
                // The page a choice would occupy after the dropped ones are gone.
                let page = kept_choices.len() / self.page_size;
                if !pages_with_emoji.insert(page) {
                    continue;
                }
            }
            kept_choices.push(choice);
            kept_candidates.push(candidate);
        }
        self.choices = kept_choices;
        self.candidates = kept_candidates;
    }

    /// Reorder real choices only, after display deduplication. The unselected
    /// remainder stays reachable and ranking within each prefix tier is stable.
    fn apply_first_page_quotas(&mut self) {
        if !self.long_pending_body {
            if let Some(index) = self
                .choices
                .iter()
                .position(|c| c.candidate.is_completion())
            {
                let choice = self.choices.remove(index);
                let candidate = self.candidates.remove(index);
                let mut insertion = usize::from(!self.choices.is_empty());
                if self
                    .choices
                    .get(insertion)
                    .is_some_and(|c| c.candidate.is_ai() || c.candidate.is_spelling())
                {
                    insertion += 1;
                }
                self.choices.insert(insertion, choice);
                self.candidates.insert(insertion, candidate);
            }
            self.keep_mixed_label_visible();
            return;
        }
        let mut tiers: [Vec<usize>; 6] = Default::default();
        for (index, c) in self.choices.iter().enumerate() {
            let tier = if c.candidate.is_ai() || c.candidate.is_spelling() {
                1
            } else if c.candidate.is_completion() {
                2
            } else if c.consumed == self.raw.len() {
                0
            } else {
                match c.candidate.text.chars().count() {
                    2..=3 => 3,
                    1 => 4,
                    _ => 5,
                }
            };
            tiers[tier].push(index);
        }
        let mut order = Vec::new();
        order.extend(tiers[0].iter().take(1).copied());
        order.extend(
            tiers[1]
                .iter()
                .take(if self.page_size >= 5 { 2 } else { 1 })
                .copied(),
        );
        if order.len() == 2
            && tiers[1].first() == Some(&0)
            && self.choices[0].candidate.is_spelling()
        {
            order.swap(0, 1);
        }
        // A close second full reading is more useful than a third single.
        // Corrections retain their predictable position immediately after #1.
        let mut alternative = false;
        let ranked = self.ranking_snapshot.is_some();
        if self.page_size >= 3 && order.len() < self.page_size && (ranked || self.page_size >= 5) {
            if let Some((&first, others)) = tiers[0].split_first() {
                let top = &self.choices[first];
                // On wider pages expose up to three complete readings, leaving
                // room for both a shorter word and a single-character choice.
                let wide = self.page_size >= 7;
                let room = self.page_size.saturating_sub(order.len() + 2);
                let count = if wide { room.min(2) } else { 1 };
                for &index in others
                    .iter()
                    .filter(|&&i| {
                        let next = &self.choices[i];
                        // Without a ranking snapshot, reserve an extra slot
                        // only for dictionary homophones typed in full. A
                        // composed sentence still gets one slot before the
                        // ordinary prefixes (its lexical weight is zero).
                        if !ranked
                            && (top.weight == 0
                                || next.weight == 0
                                || top.abbreviated != 0
                                || next.abbreviated != 0)
                        {
                            return false;
                        }
                        // A final initial can stand for distinct endings such
                        // as 吗 and 没 even after an identical spoken prefix.
                        let same_stem = wide
                            && top.abbreviated > 0
                            && next.abbreviated > 0
                            && top.candidate.text.chars().count()
                                == next.candidate.text.chars().count()
                            && top.candidate.text.chars().rev().skip(1).eq(next
                                .candidate
                                .text
                                .chars()
                                .rev()
                                .skip(1));
                        // A mixed spelling can identify several dictionary
                        // words (e.g. huiyzx). Keep close matches visible even
                        // if their expanded syllables differ.
                        let competing_word = ranked
                            && self.page_size >= 5
                            && top.abbreviated >= 2
                            && top.abbreviated == next.abbreviated
                            && top.weight > 0
                            && next.weight > 0
                            && top.candidate.text.chars().count()
                                == next.candidate.text.chars().count();
                        (same_stem
                            || competing_word
                            || next.candidate.comment == top.candidate.comment)
                            && self.ranking_snapshot.as_ref().and_then(|s| {
                                s.visible_preference(self.chinese_script, &next.candidate)
                            }) != Some(super::CandidatePreference::Lower)
                            && next.candidate.text != top.candidate.text
                            && next.score >= top.score.saturating_sub(if wide { 1280 } else { 512 })
                    })
                    .take(count)
                {
                    order.push(index);
                    alternative = true;
                }
            }
        }
        order.extend(tiers[2].iter().take(1).copied());
        let slots = self.page_size.saturating_sub(order.len());
        let singles = slots.min(3 - usize::from(alternative)).min(tiers[4].len());
        let words = (slots - singles).min(tiers[3].len());
        // If words run short, fill from singles before considering other prefixes.
        let singles = (slots - words).min(tiers[4].len());
        order.extend(tiers[3].iter().take(words).copied());
        order.extend(tiers[4].iter().take(singles).copied());
        let remaining = self.page_size.saturating_sub(order.len());
        order.extend(tiers[5].iter().take(remaining).copied());
        let mut placed = vec![false; self.choices.len()];
        for &i in &order {
            placed[i] = true;
        }
        for tier in &tiers {
            for &index in tier {
                if !placed[index] {
                    order.push(index);
                }
            }
        }
        self.choices = order.iter().map(|&i| self.choices[i].clone()).collect();
        self.candidates = order.iter().map(|&i| self.candidates[i].clone()).collect();
    }

    fn is_short_label(&self, choice: &Choice) -> bool {
        choice.weight == 1
            && (3..=4).contains(&self.raw.len())
            && self.lexicon.uses_spoken_ranking()
            && choice.candidate.comment == self.raw
            && choice.candidate.text.eq_ignore_ascii_case(&self.raw)
            && choice
                .candidate
                .text
                .bytes()
                .any(|b| b.is_ascii_uppercase())
    }

    // A literal initial in a short label (B级, C盘) receives the same
    // consonant penalty as a missing vowel. Preserve the Chinese default and
    // allow one exact label at the end of an otherwise crowded first page.
    fn keep_mixed_label_visible(&mut self) {
        use super::CandidatePreference::{Hide, Lower, Pin};
        if self.page_size < 3 || self.choices.len() <= self.page_size || self.raw.len() < 3 {
            return;
        }
        let slot = self.page_size - 1;
        let last = &self.choices[slot].candidate;
        let preference = |c| {
            self.ranking_snapshot
                .as_ref()
                .and_then(|s| s.visible_preference(self.chinese_script, c))
        };
        if last.is_ai()
            || last.is_completion()
            || last.is_spelling()
            || preference(last) == Some(Pin)
        {
            return;
        }
        let Some(index) = self.choices.iter().position(|c| {
            c.consumed == self.raw.len()
                && c.abbreviated == 0
                && c.events.is_empty()
                && !c.emoji
                && c.candidate
                    .text
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphabetic)
                && (c.candidate.text.chars().any(super::is_han) || self.is_short_label(c))
                && !c.candidate.is_ai()
                && !c.candidate.is_completion()
                && !c.candidate.is_spelling()
                && !matches!(preference(&c.candidate), Some(Hide | Lower))
        }) else {
            return;
        };
        if index > slot {
            self.choices[slot..=index].rotate_right(1);
            self.candidates[slot..=index].rotate_right(1);
        }
    }

    fn selected_identity(&self) -> Option<(RankingCandidate, bool)> {
        let absolute = self.page_ranges.get(self.page)?.start + self.highlighted?;
        Some((
            Self::ranking_candidate(self.choices.get(absolute)?),
            self.navigated,
        ))
    }

    fn restore_selected_identity(&mut self, selected: Option<(RankingCandidate, bool)>) {
        // Enter and punctuation distinguish navigation from the default highlight.
        // Never transfer an explicit choice to a different word after filtering.
        let (absolute, navigated) = selected
            .and_then(|(identity, navigated)| {
                self.choices
                    .iter()
                    .position(|c| {
                        c.consumed == identity.consumed
                            && c.candidate.text == identity.text
                            && c.candidate.comment == identity.pinyin
                    })
                    .map(|index| (index, navigated))
            })
            .unwrap_or((0, false));
        self.navigated = navigated;
        self.page = self
            .page_ranges
            .iter()
            .position(|r| r.contains(&absolute))
            .unwrap_or(0);
        self.highlighted = self.page_ranges.get(self.page).map(|r| absolute - r.start);
    }

    fn promotion_for(&self, choice: &Choice) -> Option<PromotionEvent> {
        if !self.rankable(choice) {
            return None;
        }
        let candidates: Vec<_> = self
            .choices
            .iter()
            .filter(|c| self.rankable(c))
            .take(SAVED_ORDER_SIZE)
            .map(Self::ranking_candidate)
            .collect();
        let selected = Self::ranking_candidate(choice);
        // Appending an out-of-window choice would make it jump hundreds of
        // positions when restoring the order. Its learning events are separate.
        if !candidates.contains(&selected) {
            return None;
        }
        Some(PromotionEvent {
            order: RankingOrder {
                input: self.raw.clone(),
                candidates,
            },
            selected,
        })
    }

    fn rankable(&self, choice: &Choice) -> bool {
        choice.consumed == self.raw.len()
            && !choice.events.is_empty()
            && !choice.emoji
            && !choice.candidate.is_ai()
            && !choice.candidate.is_spelling()
            && !choice.candidate.is_completion()
    }

    fn ranking_candidate(choice: &Choice) -> RankingCandidate {
        RankingCandidate {
            pinyin: choice.candidate.comment.clone(),
            text: choice.candidate.text.clone(),
            consumed: choice.consumed,
        }
    }

    /// AI candidates already contain the complete sentence; other candidates
    /// replace only the pending suffix but must convert with its raw context.
    fn candidate_output(
        script: crate::ChineseScript,
        prefix: &str,
        candidate: &Candidate,
    ) -> String {
        if candidate.is_ai() {
            script.convert(&candidate.text)
        } else {
            script.convert(&format!("{prefix}{}", candidate.text))
        }
    }

    fn candidate_projection(
        script: crate::ChineseScript,
        prefix: &str,
        displayed_prefix: &str,
        candidate: &Candidate,
    ) -> String {
        let output = Self::candidate_output(script, prefix, candidate);
        if candidate.is_ai() {
            output
        } else {
            // Context may rewrite the confirmed (but still uncommitted) prefix.
            // In that case show the entire replacement, never slice by length.
            output
                .strip_prefix(displayed_prefix)
                .unwrap_or(&output)
                .to_owned()
        }
    }

    fn rebuild_display_candidates(&mut self) {
        let script = self.chinese_script;
        let prefix: String = self.confirmed.iter().map(|s| s.text.as_str()).collect();
        let displayed_prefix = script.convert(&prefix);
        let mut seen = std::collections::HashSet::new();
        self.candidates.clear();
        self.choices.retain(|choice| {
            let text =
                Self::candidate_projection(script, &prefix, &displayed_prefix, &choice.candidate);
            if !seen.insert((
                text.clone(),
                choice.candidate.comment.clone(),
                choice.consumed,
            )) {
                return false;
            }
            self.candidates
                .push(Candidate::new(text, choice.candidate.comment.clone()));
            true
        });
    }

    fn rebuild_pages(&mut self) {
        let absolute = self
            .page_ranges
            .get(self.page)
            .and_then(|range| self.highlighted.map(|index| range.start + index))
            .unwrap_or(0);
        self.page_ranges.clear();
        let mut start = 0;
        while start < self.candidates.len() {
            let end = start
                .saturating_add(self.page_size)
                .min(self.candidates.len());
            self.page_ranges.push(start..end);
            start = end;
        }
        self.page = self
            .page_ranges
            .iter()
            .position(|range| range.contains(&absolute))
            .unwrap_or(0);
        self.highlighted = self
            .page_ranges
            .get(self.page)
            .map(|range| absolute.saturating_sub(range.start).min(range.len() - 1));
    }

    fn current_page(&self) -> &[Candidate] {
        self.page_ranges
            .get(self.page)
            .map(|range| &self.candidates[range.clone()])
            .unwrap_or(&[])
    }

    fn change_page(&mut self, delta: isize) {
        self.raw_caret = self.raw.len();
        let page_count = self.page_count();
        if page_count == 0 {
            self.page = 0;
            self.highlighted = None;
            return;
        }

        let next = self.page.saturating_add_signed(delta).min(page_count - 1);
        if next == self.page {
            return;
        }
        self.page = next;
        self.navigated = true;
        self.highlighted = if self.current_page().is_empty() {
            None
        } else {
            Some(0)
        };
    }

    fn move_highlight(&mut self, delta: isize) {
        let candidate_count = self.current_page().len();
        if candidate_count == 0 {
            self.highlighted = None;
            return;
        }

        let current = self.highlighted.unwrap_or(0).min(candidate_count - 1);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current
                .saturating_add(delta as usize)
                .min(candidate_count - 1)
        };
        self.navigated |= next != current;
        self.highlighted = Some(next);
    }

    /// Apply only after a verified host edit. Turning learning off clears the
    /// ephemeral preferences and a rejected edit cannot refresh an old choice.
    pub fn finish_repair(&mut self, allowed: bool) {
        let repair = self.pending_repair.take();
        if !allowed {
            self.preferred_repairs.clear();
        } else if let Some(pair) = repair {
            self.preferred_repairs.retain(|(raw, _)| raw != &pair.0);
            if self.preferred_repairs.len() == 32 {
                self.preferred_repairs.remove(0);
            }
            self.preferred_repairs.push(pair);
        }
    }

    // A vowel inside a fully spelled dictionary word is different from
    // a stray key between words. For example, deleting e in 他 | 饿吗
    // suggests 他妈. Reuse the decoder's word boundaries, without trying
    // to join unrelated syllables into new words.
    fn has_intact_vowel_word(&self) -> bool {
        let Some(first) = self.choices.first() else {
            return false;
        };
        if first.consumed != self.raw.len()
            || first.abbreviated != 0
            || !self.lexicon.uses_spoken_ranking()
        {
            return false;
        }
        let word = match first.events.as_slice() {
            [_, word] => word,
            [_, word, tail] if matches!(tail.text.as_str(), "吗" | "嘛" | "么" | "呢" | "了") => {
                word
            }
            _ => return false,
        };
        word.pinyin.split('\'').any(|s| matches!(s, "e" | "ai"))
            && word.pinyin.split('\'').any(|s| s.len() >= 2 && s != "ai")
            && first
                .candidate
                .comment
                .bytes()
                .filter(|&b| b != b'\'')
                .eq(self.raw.bytes())
            && !self
                .preferred_repairs
                .iter()
                .any(|(key, _)| key == &self.raw)
    }

    // A mistyped 现在 before a second 在 can split into plausible words
    // (e.g. 新栽). Re-decode the whole spelling so unchanged syllables are
    // never silently rewritten by the narrower AI spelling protocol.
    fn time_prefix_repair(&self) -> Option<Choice> {
        if !(12..=32).contains(&self.raw.len())
            || !self.raw.starts_with('x')
            || !self.raw.bytes().all(|b| b.is_ascii_lowercase())
            || !self.confirmed.is_empty()
            || !self.lexicon.uses_spoken_ranking()
        {
            return None;
        }
        let (head, tail) = self.raw.split_once("zaizai")?;
        if !(3..=5).contains(&head.len()) || head == "xian" || tail.is_empty() {
            return None;
        }
        let corrected = format!("xianzaizai{tail}");
        if !super::single_spelling_edit(&self.raw, &corrected) {
            return None;
        }
        let mut choice = decode(&self.lexicon, &corrected).into_iter().find(|c| {
            c.consumed == corrected.len()
                && c.candidate.text.starts_with("现在在")
                && c.candidate.comment.replace('\'', "") == corrected
        })?;
        choice.consumed = self.raw.len();
        choice
            .candidate
            .comment
            .insert_str(0, Candidate::SPELLING_PREFIX);
        choice.events.clear();
        Some(choice)
    }

    fn prefer_repair(&self, repair: &Choice) -> bool {
        if self.ranking_snapshot.is_none()
            || self.raw_caret != self.raw.len()
            || !self.confirmed.is_empty()
            || self.raw.contains('\'')
        {
            return false;
        }
        if self.choices.first().is_some_and(|c| {
            self.ranking_snapshot
                .as_ref()
                .and_then(|s| s.visible_preference(self.chinese_script, &c.candidate))
                == Some(super::CandidatePreference::Pin)
        }) {
            return false;
        }
        if self
            .preferred_repairs
            .iter()
            .any(|(key, text)| key == &self.raw && text == &repair.candidate.text)
        {
            return true;
        }
        let Some(reading) = repair
            .candidate
            .comment
            .strip_prefix(Candidate::SPELLING_PREFIX)
        else {
            return false;
        };
        let normal = reading.replace('\'', "");
        let before = self.raw.as_bytes();
        let after = normal.as_bytes();
        let i = before
            .iter()
            .zip(after)
            .position(|(a, b)| a != b)
            .unwrap_or(before.len().min(after.len()));
        let swapped = before.len() == after.len()
            && i + 1 < after.len()
            && before[i] == after[i + 1]
            && before[i + 1] == after[i]
            && before[i + 2..] == after[i + 2..];
        let doubled = i > 0
            && before.len() == after.len() + 1
            && before[i] == before[i - 1]
            && before[i + 1..] == after[i..];
        // Recover a dropped medial vowel only between two intact syllables,
        // where the alternative is an abbreviated multi-word interpretation.
        let missing_vowel = after.len() == before.len() + 1
            && i >= 3
            && i + 2 < before.len()
            && b"aeiouv".contains(&after[i])
            && before[i..] == after[i + 1..]
            && reading.split_once('\'').is_some_and(|(first, rest)| {
                first.len() <= i
                    && rest
                        .rsplit_once('\'')
                        .is_some_and(|(_, last)| i + 1 + last.len() <= after.len())
            })
            && self
                .choices
                .first()
                .is_some_and(|c| c.abbreviated > 0 && c.events.len() > 1);
        let short_typo = self.lexicon.uses_spoken_ranking()
            && reading.split('\'').count() == 2
            && likely_short_typo(before, after, i)
            && self.choices.first().is_some_and(|top| {
                top.consumed < self.raw.len()
                    || (top.abbreviated > 0 && top.candidate.text.chars().count() > 2)
            });
        if !(swapped || doubled || missing_vowel || short_typo) {
            return false;
        }
        // Never displace a recognized full reading or a common abbreviation.
        let Some(top) = self.choices.first() else {
            return true;
        };
        let exact = top.candidate.comment.replace('\'', "") == self.raw;
        // A candidate that does not spell out the whole input, or that has to be
        // read as several syllables, is weak enough to give way to a familiar
        // repair of the whole input.
        let weak = top.abbreviated > 0 || top.events.len() >= 2 || !exact;
        let frequency = super::spoken_ranking::bonus(&repair.candidate.text);
        let familiar = matches!(
            repair.candidate.text.as_str(),
            "没问题" | "我马上到" | "我已经到了" | "输入法"
        ) || frequency >= 256
            || super::ranking::dialogue_bonus(reading, &repair.candidate.text) > 0;
        familiar
            && weak
            && (!exact
                || (top.events.len() > 1
                    && top.candidate.text.chars().count() > repair.candidate.text.chars().count()))
            && super::spoken_ranking::bonus(&top.candidate.text) < 128
            && !top.events.iter().any(|w| {
                self.ranking_snapshot
                    .as_ref()
                    .unwrap()
                    .word_bonus(&w.pinyin, &w.text)
                    > 0
            })
    }

    fn clear_composition(&mut self) {
        self.decode_cache = Default::default();
        self.pending_repair = None;
        self.navigated = false;
        self.ascii_context = AsciiContext::None;
        self.host_prefix.clear();
        self.long_pending_body = false;
        self.preedit.clear();
        self.raw.clear();
        self.raw_caret = 0;
        self.confirmed.clear();
        self.choices.clear();
        self.pending_learning.clear();
        self.pending_promotions.clear();
        self.pending_phrase_learning.clear();
        self.candidates.clear();
        self.page_ranges.clear();
        self.page = 0;
        self.highlighted = None;
    }

    fn snapshot(&self, handled: bool) -> CompositionUpdate {
        CompositionUpdate {
            handled,
            preedit: self.preedit.clone(),
            preedit_caret_utf16: Some(
                self.chinese_script
                    .convert(
                        &self
                            .confirmed
                            .iter()
                            .map(|segment| segment.text.as_str())
                            .collect::<String>(),
                    )
                    .encode_utf16()
                    .count()
                    + self.raw_caret,
            ),
            candidates: self.current_page().to_vec(),
            highlighted: self.highlighted,
            page: self.page,
            page_count: self.page_count(),
            commit: None,
            cancelled: false,
        }
    }
}

#[cfg(test)]
mod candidate_contract_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn separator_markers_round_trip_without_retaining_the_host_token() {
        for prefix in ["user_ni", "https://[::1]/ni", "C:/ni", "SSH", "v1.2.3-rc"] {
            let marker = PinyinSession::separator_marker(prefix).unwrap();
            assert!(marker.len() <= 2);
            assert_eq!(
                AsciiContext::from_prefix(marker),
                AsciiContext::from_prefix(prefix)
            );
        }
        for prefix in ["2026-12-27", "x1.2.3-", "v1..2-", "代码"] {
            assert_ne!(AsciiContext::from_prefix(prefix), AsciiContext::Address);
        }
    }

    #[test]
    fn fixed_seven_pages_ignore_width_and_keep_absolute_numeric_selection() {
        let words: String = (0..16u32)
            .map(|i| {
                format!(
                    "shi\t{}\t{}\n",
                    char::from_u32(0x4e00 + i).unwrap(),
                    100 - i
                )
            })
            .collect();
        let mut s = PinyinSession::from_lexicon_tsv(&words, 7).unwrap();
        type_text(&mut s, "shi");
        let all = s.candidates.clone();
        assert_eq!(all.len(), 16);
        for width in [Some(1), Some(10000), None] {
            let update = s.set_candidate_width(width);
            assert_eq!(update.candidates.len(), 7);
            assert_eq!(s.page_ranges, vec![0..7, 7..14, 14..16]);
        }
        s.next_page().unwrap();
        s.process_key(KeyEvent::plain(Key::Right)).unwrap();
        let update = s.set_candidate_width(Some(1));
        assert_eq!(update.highlighted, Some(1));
        assert_eq!(update.candidates[1], all[8]);
        assert_eq!(
            s.process_key(KeyEvent::plain(Key::Char('2')))
                .unwrap()
                .commit,
            Some(all[8].text.clone())
        );
        type_text(&mut s, "shi");
        s.next_page().unwrap();
        s.next_page().unwrap();
        let before = s.snapshot(false);
        assert!(
            s.process_key(KeyEvent::plain(Key::Char('3')))
                .unwrap()
                .handled
        );
        assert_eq!(s.current_page(), before.candidates);
        assert_eq!(
            s.select_candidate(1).unwrap().commit,
            Some(all[15].text.clone())
        );
    }

    fn type_text(s: &mut PinyinSession, raw: &str) {
        for c in raw.chars() {
            s.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
    }

    fn select_text(s: &mut PinyinSession, text: &str) -> CompositionUpdate {
        for _ in 0..s.page_count() {
            if let Some(index) = s.current_page().iter().position(|c| c.text == text) {
                return s.select_candidate(index).unwrap();
            }
            s.next_page().unwrap();
        }
        panic!("missing {text}");
    }

    #[test]
    fn xian_respects_manual_city_pin_and_hidden_syllable() {
        use crate::engine::{CandidatePreference, RankingSnapshot};
        for (text, reading, preference) in [
            ("西安", "xi'an", CandidatePreference::Pin),
            ("先", "xian", CandidatePreference::Hide),
        ] {
            let mut s = PinyinSession::new().unwrap();
            let mut snapshot = RankingSnapshot::default();
            snapshot
                .preferences
                .entry(text.into())
                .or_default()
                .insert(reading.into(), preference);
            s.set_ranking_snapshot(Arc::new(snapshot));
            type_text(&mut s, "xian");
            if preference == CandidatePreference::Pin {
                assert_eq!(s.current_page()[0].text, "西安");
            } else {
                assert!(s.candidates().iter().all(|c| c.text != "先"));
            }
        }
    }

    #[test]
    fn builtin_sentence_has_one_full_and_real_word_then_single_prefixes() {
        let mut s = PinyinSession::new().unwrap();
        type_text(&mut s, "jintianwomengongzuo");
        let ordinary: Vec<_> = s
            .choices
            .iter()
            .take(s.page_size)
            .filter(|c| !c.candidate.is_spelling() && !c.candidate.is_ai())
            .collect();
        assert_eq!(
            ordinary
                .iter()
                .filter(|c| c.consumed == s.raw.len())
                .count(),
            1
        );
        assert!(ordinary[0].candidate.text.chars().count() > 3);
        let prefixes: Vec<_> = ordinary
            .iter()
            .filter(|c| c.consumed < s.raw.len())
            .collect();
        assert!(prefixes
            .iter()
            .any(|c| (2..=3).contains(&c.candidate.text.chars().count())));
        assert!(prefixes
            .iter()
            .any(|c| c.candidate.text.chars().count() == 1));
        for choice in &prefixes {
            assert!(s
                .lexicon
                .contains_exact_pair(&choice.candidate.comment, &choice.candidate.text));
            let reading = choice.candidate.comment.replace('\'', "");
            assert_eq!(&s.raw[..choice.consumed], reading);
        }
        let tiers: Vec<_> = s.choices[..7]
            .iter()
            .skip(1)
            .map(|c| match c.candidate.text.chars().count() {
                2..=3 => 0,
                1 => 1,
                _ => 2,
            })
            .collect();
        assert_eq!(tiers, [0, 0, 0, 1, 1, 1]);
        let input = s.ai_input().unwrap();
        let update = s.apply_ai_candidate(&input, "今天我们工做").unwrap();
        assert_eq!(update.highlighted, Some(0));
        assert!(update.candidates[1].is_ai());
        assert_eq!(
            s.choices[..7]
                .iter()
                .skip(2)
                .map(|c| match c.candidate.text.chars().count() {
                    2..=3 => 0,
                    1 => 1,
                    _ => 2,
                })
                .collect::<Vec<_>>(),
            [0, 0, 1, 1, 1]
        );
        for choice in &s.choices[2..7] {
            assert!(choice.consumed < s.raw.len());
            assert!(s
                .lexicon
                .contains_exact_pair(&choice.candidate.comment, &choice.candidate.text));
            assert_eq!(
                &s.raw[..choice.consumed],
                choice.candidate.comment.replace('\'', "")
            );
        }
        assert!(select_text(&mut s, "今天").commit.is_none());
        assert_eq!(s.pending_input(), "womengongzuo");
        assert!(select_text(&mut s, "我们").commit.is_none());
        assert_eq!(s.pending_input(), "gongzuo");
        assert_eq!(
            select_text(&mut s, "工作").commit.as_deref(),
            Some("今天我们工作")
        );
        assert!(!s.pending_learning().is_empty());
        assert!(s
            .pending_learning()
            .iter()
            .all(|e| !e.pinyin.contains("AI")));
    }

    #[test]
    fn short_pending_body_keeps_ambiguities_with_multiple_confirmed_segments() {
        let mut s = PinyinSession::from_lexicon_tsv(
            "jin'tian\t今天\t100\nwo'men\t我们\t100\nwo'men\t我门\t90\ngong'zuo\t工作\t100\ngong'zuo\t工做\t90", 7,
        ).unwrap();
        type_text(&mut s, "jintianwomengongzuo");
        select_text(&mut s, "今天");
        select_text(&mut s, "我们");
        assert_eq!(s.pending_input(), "gongzuo");
        assert!(s.candidates.iter().any(|c| c.text == "工作"));
        assert!(s.candidates.iter().any(|c| c.text == "工做"));
    }

    #[test]
    fn spelling_proposals_keep_the_original_top_one_only() {
        let lexicon = Lexicon::from_tsv("jin'tian\t今天\t100\njin'tian\t津田\t90").unwrap();
        let proposals = lexicon.short_spelling_choices("jintain");
        assert!(proposals.len() >= 2);
        let top = proposals[0].candidate.text.clone();
        let mut s = PinyinSession::from_lexicon(lexicon, 7).unwrap();
        type_text(&mut s, "jintain");
        let corrections: Vec<_> = s
            .choices
            .iter()
            .filter(|c| c.candidate.is_spelling())
            .collect();
        assert_eq!(corrections.len(), 1);
        assert_eq!(corrections[0].candidate.text, top);
    }

    #[test]
    fn ai_display_equivalent_full_keeps_quotas_raw_and_source_without_learning() {
        let mut s = PinyinSession::from_lexicon_tsv(
            "jin'tian'tou'fa'hen'hao\t今天头发很好\t1000\njin'tian\t今天\t100\njin'tian\t津田\t90\njin'tian\t金田\t80\njin'tian\t近天\t70\njin\t今\t100\njin\t金\t90\njin\t近\t80\njin\t进\t70",
            7,
        ).unwrap();
        type_text(&mut s, "jintiantoufahenhao");
        let input = s.ai_input().unwrap();
        assert_eq!(input.source, "今天头发很好");
        let update = s.apply_ai_candidate(&input, "今天頭发很好").unwrap();
        assert_eq!(update.highlighted, Some(0));
        assert_eq!(update.candidates[0].text, "今天头发很好");
        assert!(update.candidates[0].is_ai());
        assert_eq!(
            s.choices
                .iter()
                .filter(|c| c.consumed == s.raw.len())
                .count(),
            1
        );
        assert_eq!(
            update
                .candidates
                .iter()
                .map(|c| c.text.chars().count())
                .collect::<Vec<_>>(),
            [6, 2, 2, 2, 1, 1, 1]
        );
        assert_eq!(s.choices[0].consumed, s.raw.len());
        assert!(s.choices[0].events.is_empty());
        for choice in &s.choices[1..7] {
            assert!(s
                .lexicon
                .contains_exact_pair(&choice.candidate.comment, &choice.candidate.text));
            assert_eq!(
                &s.raw[..choice.consumed],
                choice.candidate.comment.replace('\'', "")
            );
        }
        // Reapplying the layout (including resizing) must not need an ordinary full.
        s.set_page_size(4).unwrap();
        assert_eq!(
            s.current_page()
                .iter()
                .map(|c| c.text.chars().count())
                .collect::<Vec<_>>(),
            [6, 1, 1, 1]
        );
        s.set_page_size(7).unwrap();
        assert_eq!(
            s.select_candidate(0).unwrap().commit.as_deref(),
            Some("今天头发很好")
        );
        assert!(s.pending_learning().is_empty());
        assert!(s.pending_promotions().is_empty());
        assert!(s.pending_phrase_learning().is_empty());
    }

    #[test]
    fn ai_equivalent_with_confirmed_prefix_does_not_classify_short_body_as_long() {
        let mut s = PinyinSession::from_lexicon_tsv(
            "jin'tian\t今天\t100\nwo'men\t我们\t100\ntou'fa\t头发\t100\ntou'fa\t投法\t90",
            7,
        )
        .unwrap();
        type_text(&mut s, "jintianwomentoufa");
        select_text(&mut s, "今天");
        select_text(&mut s, "我们");
        assert!(!s.long_pending_body);
        let input = s.ai_input().unwrap();
        assert_eq!(input.source, "今天我们头发");
        s.apply_ai_candidate(&input, "今天我們头发").unwrap();
        assert!(!s.long_pending_body);
        assert_eq!(s.choices[0].consumed, "toufa".len());
        assert!(s.candidates.iter().any(|c| c.text == "投法"));
        assert_eq!(
            s.candidates
                .iter()
                .filter(|c| c.text == "今天我们头发" && c.is_ai())
                .count(),
            1
        );
        let index = s.candidates.iter().position(|c| c.is_ai()).unwrap();
        assert_eq!(
            s.select_candidate(index).unwrap().commit.as_deref(),
            Some("今天我们头发")
        );
        assert!(s.pending_learning().is_empty());
        assert!(s.pending_promotions().is_empty());
        assert!(s.pending_phrase_learning().is_empty());
    }

    #[test]
    fn late_correction_checks_simplified_identity_without_losing_managed_rows() {
        use super::super::CandidatePreference::*;
        for (action, source) in [
            (Pin, "今天头发很好"),
            (Lower, "今天投发很好"),
            (Hide, "今天投发很好"),
        ] {
            for script in [
                crate::ChineseScript::Simplified,
                crate::ChineseScript::Traditional,
            ] {
                let reading = "jin'tian'tou'fa'hen'hao";
                let mut s =
                    PinyinSession::from_lexicon_tsv(&format!("{reading}\t{source}\t100"), 7)
                        .unwrap();
                s.set_chinese_script(script);
                let mut ranking = crate::engine::RankingSnapshot::default();
                ranking
                    .preferences
                    .entry("今天头发很好".into())
                    .or_default()
                    .insert(reading.into(), action);
                s.set_ranking_snapshot(Arc::new(ranking));
                type_text(&mut s, "jintiantoufahenhao");
                let input = s.ai_input().unwrap();
                let before = s.candidates().to_vec();
                assert!(
                    s.apply_ai_candidate(&input, "今天頭发很好").is_none(),
                    "{action:?}, {script:?}"
                );
                assert_eq!(s.candidates(), before);
                assert_eq!(s.ai_input().as_ref(), Some(&input));
                assert_eq!(
                    s.select_candidate(0).unwrap().commit,
                    Some(script.convert(source))
                );
                assert!(!s.pending_learning().is_empty());
            }
        }
    }

    #[test]
    fn late_correction_checks_hidden_suffix_even_after_a_prefix_edit() {
        for (reading, allowed) in [("xue'xi'yin'yue", false), ("xue'xi'yin'le", true)] {
            let mut s = PinyinSession::from_lexicon_tsv(
                "jin'tian'wo'men\t今天我门\t100\nxue'xi'yin'yue\t学习音月\t100",
                9,
            )
            .unwrap();
            let mut ranking = crate::engine::RankingSnapshot::default();
            ranking
                .preferences
                .entry("学习音乐".into())
                .or_default()
                .insert(reading.into(), super::super::CandidatePreference::Hide);
            s.set_ranking_snapshot(Arc::new(ranking));
            type_text(&mut s, "jintianwomenxuexiyinyue");
            select_text(&mut s, "今天我门");
            let input = s.ai_input().unwrap();
            assert_eq!(input.source, "今天我门学习音月");
            assert_eq!(
                s.apply_ai_candidate(&input, "今天我们学习音乐").is_some(),
                allowed
            );
        }
    }

    #[test]
    fn late_correction_checks_repaired_reading_for_traditional_spelling() {
        for (reading, allowed) in [
            ("xian'zai'zai'na'li'shang'ban", false),
            ("xian'zai'zai'nei'li'shang'ban", true),
        ] {
            let mut s = PinyinSession::from_lexicon_tsv(
                "xuan'zai'zai'na'li'shang'ban\t悬在在哪里上班\t100",
                9,
            )
            .unwrap();
            let mut ranking = crate::engine::RankingSnapshot::default();
            ranking
                .preferences
                .entry("现在在哪里上班".into())
                .or_default()
                .insert(reading.into(), super::super::CandidatePreference::Hide);
            s.set_ranking_snapshot(Arc::new(ranking));
            type_text(&mut s, "xuanzaizainalishangban");
            let input = s.ai_input().unwrap();
            assert_eq!(
                s.apply_ai_spelling_candidate(
                    &input,
                    "現在在哪里上班",
                    "xian'zai'zai'na'li'shang'ban"
                )
                .is_some(),
                allowed
            );
        }
    }

    #[test]
    fn late_correction_assigns_insertions_at_the_boundary_to_the_pending_reading() {
        let mut s =
            PinyinSession::from_lexicon_tsv("jin'tian\t今天\t100\nle'ma\t了吗\t100", 9).unwrap();
        let mut ranking = crate::engine::RankingSnapshot::default();
        ranking
            .preferences
            .entry("饿了吗".into())
            .or_default()
            .insert("e'le'ma".into(), super::super::CandidatePreference::Hide);
        s.set_ranking_snapshot(Arc::new(ranking));
        type_text(&mut s, "jintianlema");
        select_text(&mut s, "今天");
        let input = s.ai_input().unwrap();
        let reading = "jin'tian'e'le'ma";
        assert!(crate::ai::spelling_change_span(
            &input.raw,
            &input.source,
            &input.reading,
            "今天饿了吗",
            reading
        )
        .is_some());
        assert!(s
            .apply_ai_spelling_candidate(&input, "今天饿了吗", reading)
            .is_none());
    }

    #[test]
    fn late_correction_respects_manual_word_actions() {
        use super::super::CandidatePreference::*;
        let reading = "jin'tian'xin'qing'hen'hao";
        for action in [Pin, Lower, Hide] {
            let mut s = PinyinSession::from_lexicon_tsv(
                "jin'tian'xin'qing'hen'hao\t今天新情很好\t100\njin'tian'xin'qing'hen'hao\t今天心情很好\t90", 7
            ).unwrap();
            let mut ranking = crate::engine::RankingSnapshot::default();
            let managed = if action == Pin {
                "今天新情很好"
            } else {
                "今天心情很好"
            };
            ranking
                .preferences
                .entry(managed.into())
                .or_default()
                .insert(reading.into(), action);
            s.set_ranking_snapshot(Arc::new(ranking));
            type_text(&mut s, "jintianxinqinghenhao");
            let input = s.ai_input().unwrap();
            assert_eq!(input.source, "今天新情很好");
            if action == Pin {
                s.apply_ai_candidate(&input, "今天心情很好").unwrap();
                assert_eq!(s.candidates()[0].text, managed);
                assert!(!s.candidates()[0].is_ai());
            } else {
                let before = s.candidates().to_vec();
                assert!(s.apply_ai_candidate(&input, managed).is_none());
                assert_eq!(s.candidates(), before);
                assert_eq!(
                    s.candidates().iter().any(|c| c.text == managed),
                    action == Lower
                );
            }
        }
    }

    #[test]
    fn ai_replaces_corrections_and_deduplicates_without_learning() {
        let mut s =
            PinyinSession::from_lexicon_tsv("jin'tian'xin'qing'hen'hao\t今天新情很好\t100", 7)
                .unwrap();
        type_text(&mut s, "jintianxinqinghenhao");
        let input = s.ai_input().unwrap();
        // Exercise the same insertion boundary even when a correction and an
        // ordinary equivalent are both present before the result arrives.
        s.choices.push(Choice::word(
            Candidate::new("今天心情很好", "jin'tian'xin'qing'hen'hao"),
            s.raw.len(),
            1,
        ));
        s.choices.push(Choice::word(
            Candidate::new(
                "今天新晴很好",
                format!("{}test", Candidate::SPELLING_PREFIX),
            ),
            s.raw.len(),
            1,
        ));
        let first = s.apply_ai_candidate(&input, "今天心情很好").unwrap();
        assert_eq!(
            first
                .candidates
                .iter()
                .filter(|c| c.text == "今天心情很好")
                .count(),
            1
        );
        assert!(first
            .candidates
            .iter()
            .any(|c| c.text == "今天心情很好" && c.is_ai()));
        let replaced = s.apply_ai_candidate(&input, "今天新晴很好").unwrap();
        assert_eq!(
            replaced
                .candidates
                .iter()
                .filter(|c| c.is_ai() || c.is_spelling())
                .count(),
            1
        );
        assert!(replaced
            .candidates
            .iter()
            .any(|c| c.text == "今天新晴很好" && c.is_ai()));
        assert!(!replaced.candidates.iter().any(|c| c.text == "今天心情很好"));
        let before = s.candidates.clone();
        assert!(s.apply_ai_candidate(&input, "invalid").is_none());
        assert_eq!(s.candidates, before);
        assert_eq!(
            select_text(&mut s, "今天新晴很好").commit.as_deref(),
            Some("今天新晴很好")
        );
        assert!(s.pending_learning().is_empty());
        assert!(s.pending_phrase_learning().is_empty());
        assert!(s.pending_promotions().is_empty());
        assert!(s.apply_ai_candidate(&input, "今天心情很好").is_none());
    }
}
