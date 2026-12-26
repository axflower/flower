use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use super::{Candidate, EngineError};

#[cfg(test)]
const BUILTIN_LEXICON: &str = flower_dict::DEFAULT_TSV;

#[allow(dead_code)]
#[path = "../../build_support/lexicon_index.rs"]
mod index;
use index::rank as rank_entries;
use index::{Entry, EntryRef as LexiconEntry, Table, Trie as SyllableTrie};
const BUILTIN_INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/builtin-dictionary.idx"));

#[cfg(test)]
const EVERYDAY_PHRASES: &str = flower_dict::EVERYDAY_TSV;

// Project-maintained usage prior, NOT corpus frequency or new readings.
// Exact pairs prevent a future additional reading inheriting the classification.
#[cfg(test)]
const EVERYDAY_PAIRS: &str = flower_dict::COMMON_USAGE_PAIRS;

const EVERYDAY_RANKING_FLOOR: u32 = 16384;

/// An emoticon is a picture, not a word: its character count is decoration and
/// would otherwise outrank every ordinary word of the same reading, because
/// lexical scoring adds 128 per character. Emoticon rows therefore score at one
/// fixed character class, so only the table weight orders them.
const EMOJI_CHARACTER_CLASS: usize = 1;

impl LexiconEntry<'_> {
    fn choice(&self, consumed: usize) -> super::decoder::Choice {
        let mut choice = super::decoder::Choice::word(
            Candidate::new(self.text, self.reading),
            consumed,
            self.weight,
        );
        if self.emoji {
            let score = super::decoder::lexical_score(self.weight, EMOJI_CHARACTER_CLASS);
            choice.score = score;
            choice.supplemental_score = score;
            choice.emoji = true;
            // An emoticon is only committed, never learned: the personal
            // dictionary accepts Han text only, so it must carry no event.
            choice.events.clear();
        }
        // This prior belongs only to the supplemental graph, never legacy indexes.
        if self.everyday || (self.reading == "shu'ru" && self.text == "输入") {
            choice.supplemental_score +=
                super::decoder::lexical_score(
                    self.weight.max(EVERYDAY_RANKING_FLOOR),
                    self.text.chars().count(),
                ) - super::decoder::lexical_score(self.weight, self.text.chars().count());
        }
        choice
    }
}

/// A deterministic, exact-match Pinyin lexicon.
///
/// TSV rows use three tab-separated UTF-8 fields:
/// `lowercase-pinyin<TAB>candidate-text<TAB>weight`.
/// Empty lines and lines whose first non-space character is `#` are ignored.
#[derive(Debug, Clone)]
pub struct Lexicon {
    dormant: bool,
    builtin: bool,
    entries: Arc<Table>,
    initials: Arc<Table>,
    syllables: Arc<SyllableTrie>,
}

#[cfg(test)]
mod everyday_pair_tests {
    use super::*;

    #[test]
    fn fixed_everyday_pairs_exist_with_their_exact_reading() {
        let lexicon = Lexicon::builtin().unwrap();
        let pairs: Vec<_> = EVERYDAY_PAIRS
            .split_whitespace()
            .map(|pair| pair.split_once('=').unwrap())
            .collect();
        assert_eq!(pairs.len(), 135);
        for (reading, text) in pairs {
            assert!(lexicon
                .lookup(&reading.replace('\'', ""))
                .iter()
                .any(|candidate| candidate.text == text && candidate.comment == reading));
        }
    }
}

const MIXED_BUDGET: usize = 4096;

static BUILTIN: OnceLock<Result<Lexicon, EngineError>> = OnceLock::new();

#[cfg(test)]
mod completion_budget_tests {
    use super::*;

    #[test]
    fn three_short_syllables_and_shared_edge_budget_are_respected() {
        let lexicon = Lexicon::from_tsv("a'o'e'he\t阿哦额和\t100").unwrap();
        let mut budget = (512, 4096);
        let choice = lexicon.completion_choice("aoe", &mut budget).unwrap();
        assert_eq!(choice.candidate.text, "阿哦额和");
        assert_eq!(choice.consumed, 3);
        assert!(choice.events.is_empty() && choice.candidate.is_completion());
        let mut exhausted = (3, 4096);
        assert!(lexicon.completion_choice("aoe", &mut exhausted).is_none());
        assert_eq!(exhausted.0, 0);
        assert!(lexicon.completion_choice("a'o'e", &mut exhausted).is_none());
    }

    #[test]
    fn descendant_edges_and_words_share_one_budget_without_full_table_scan() {
        let mut tsv = String::new();
        for i in 0..400u32 {
            let a = char::from(b'a' + (i / 26) as u8);
            let b = char::from(b'a' + (i % 26) as u8);
            let text = char::from_u32(0x4e00 + i).unwrap();
            tsv.push_str(&format!("jun'bu'jian'h{a}{b}\t君不见{text}\t{}\n", i + 1));
        }
        let lexicon = Lexicon::from_tsv(&tsv).unwrap();
        let mut budget = (512, 12);
        let _ = lexicon.completion_choice("junbujian", &mut budget);
        assert_eq!(budget.1, 0);
        // A fallback table cannot silently reset the refresh's exhausted budget.
        assert!(lexicon
            .completion_choice("junbujian", &mut budget)
            .is_none());
    }
}

impl Lexicon {
    /// Whole-syllable full-Pinyin prefix completion using the existing shared
    /// trie. Both prefix exploration and descendant inspection are bounded;
    /// there is no per-key scan of the full table or duplicate completion index.
    #[cfg(test)]
    fn completion_choice(
        &self,
        raw: &str,
        budget: &mut (usize, usize),
    ) -> Option<super::decoder::Choice> {
        self.completion_matching(raw, budget, |_, _| Some(()))
            .map(|(_, choice)| choice)
    }

    /// None rejects a descendant. Among eligible rows, explicit priority
    /// precedes dictionary frequency, even when the pinned row is visited last.
    pub(crate) fn completion_matching<P: Ord + Copy>(
        &self,
        raw: &str,
        budget: &mut (usize, usize),
        priority: impl Fn(&str, &str) -> Option<P>,
    ) -> Option<(P, super::decoder::Choice)> {
        const PREFIX_BUDGET: usize = 512;
        const DESCENDANT_BUDGET: usize = 4096;
        if raw.len() < 3
            || !raw.bytes().all(|c| c.is_ascii_lowercase() || c == b'\'')
            || raw.starts_with('\'')
            || raw.contains("''")
        {
            return None;
        }
        let mut prefixes = vec![(0usize, 0usize, 0usize)];
        let mut roots = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let mut inspected = 0;
        while let Some((node, offset, syllables)) = prefixes.pop() {
            if !visited.insert((node, offset, syllables)) {
                continue;
            }
            if budget.0 == 0 {
                break;
            }
            budget.0 -= 1;
            inspected += 1;
            if offset == raw.len() {
                if syllables >= 3 {
                    roots.push(node);
                }
                continue;
            }
            let node_view = self.syllables.node(node);
            {
                for (syllable, next) in node_view
                    .edges
                    .group(raw.as_bytes()[offset])
                    .rev()
                    .take(budget.0)
                {
                    if budget.0 == 0 {
                        break;
                    }
                    budget.0 -= 1;
                    if raw[offset..].starts_with(syllable) {
                        let mut end = offset + syllable.len();
                        if raw.as_bytes().get(end) == Some(&b'\'') {
                            end += 1;
                        }
                        if prefixes.len() + inspected < PREFIX_BUDGET {
                            prefixes.push((next, end, syllables + 1));
                        }
                    }
                }
            }
        }
        let mut stack: Vec<_> = roots.into_iter().map(|n| (n, false)).collect();
        let mut seen = std::collections::HashSet::new();
        let mut best: Option<(P, LexiconEntry<'_>)> = None;
        inspected = 0;
        while let Some((node, extended)) = stack.pop() {
            if !seen.insert((node, extended)) {
                continue;
            }
            if budget.1 == 0 {
                break;
            }
            budget.1 -= 1;
            inspected += 1;
            if extended {
                for entry in self.syllables.node(node).words.into_iter().take(budget.1) {
                    if budget.1 == 0 {
                        break;
                    }
                    budget.1 -= 1;
                    inspected += 1;
                    if entry.text.chars().count() > 64 {
                        continue;
                    }
                    let Some(rank) = priority(entry.text, entry.reading) else {
                        continue;
                    };
                    if best.map_or(true, |(old_rank, old)| {
                        rank > old_rank || (rank == old_rank && rank_entries(&entry, &old).is_lt())
                    }) {
                        best = Some((rank, entry));
                    }
                }
            }
            for (_, next) in self.syllables.node(node).edges.iter().rev().take(budget.1) {
                if budget.1 == 0 {
                    break;
                }
                budget.1 -= 1;
                if stack.len() + inspected < DESCENDANT_BUDGET {
                    stack.push((next, true));
                }
            }
        }
        best.map(|(rank, entry)| {
            let mut choice = entry.choice(raw.len());
            choice.candidate.comment = format!("{}{}", Candidate::COMPLETION_PREFIX, entry.reading);
            choice.events.clear();
            (rank, choice)
        })
    }
    #[cfg(test)]
    pub(crate) fn builtin_initialized() -> bool {
        BUILTIN.get().is_some()
    }
    pub(crate) fn spelling_entries(&self) -> impl Iterator<Item = (&str, &str, u32)> {
        self.entries
            .values()
            .flatten()
            .map(|entry| (entry.reading, entry.text, entry.weight))
    }

    /// Loads shared base/core/everyday and all curated category tables.
    pub fn builtin() -> Result<Self, EngineError> {
        BUILTIN
            .get_or_init(|| {
                let base =
                    index::Index::open(BUILTIN_INDEX).ok_or_else(|| EngineError::InvalidUtf8 {
                        message: "invalid builtin index header".into(),
                    })?;
                Ok(Self {
                    dormant: false,
                    builtin: true,
                    entries: Arc::new(Table::indexed(base, 24)),
                    initials: Arc::new(Table::indexed(base, 32)),
                    syllables: Arc::new(SyllableTrie::indexed(base)),
                })
            })
            .clone()
    }

    /// Parses and validates a UTF-8 TSV lexicon.
    pub fn from_tsv(tsv: &str) -> Result<Self, EngineError> {
        Ok(Self::from_entries(Self::parse_entries(tsv)?))
    }

    /// Used only before the first real composing key, never as an input fallback.
    pub(crate) fn dormant() -> Self {
        let mut lexicon = Self::from_entries(HashMap::new());
        lexicon.dormant = true;
        lexicon
    }

    pub(crate) fn is_dormant(&self) -> bool {
        self.dormant
    }

    pub(crate) fn uses_spoken_ranking(&self) -> bool {
        self.builtin
    }

    fn parse_entries(tsv: &str) -> Result<HashMap<String, Vec<Entry>>, EngineError> {
        index::parse(tsv).map_err(|error| match error {
            index::ParseError::Empty => EngineError::EmptyLexicon,
            index::ParseError::Line(line, message) => EngineError::invalid_line(line, message),
        })
    }

    fn from_entries(entries: HashMap<String, Vec<Entry>>) -> Self {
        Self {
            dormant: false,
            builtin: false,
            initials: Arc::new(Table::dynamic(index::initials(&entries))),
            syllables: Arc::new(SyllableTrie::build(&entries)),
            entries: Arc::new(Table::dynamic(entries)),
        }
    }

    pub(crate) fn initial_choices(&self, raw: &str) -> Vec<super::decoder::Choice> {
        self.initial_choices_limited(raw, usize::MAX)
    }

    fn initial_choices_limited(&self, raw: &str, limit: usize) -> Vec<super::decoder::Choice> {
        // Single-character initials belong only to the standalone input entry,
        // never to the multi-syllable graph or whole-word abbreviation lane.
        if raw.len() < 2 || raw.contains('\'') {
            return Vec::new();
        }
        self.initials
            .get(raw)
            .into_iter()
            .flatten()
            .take(limit)
            .map(|entry| entry.choice(raw.len()))
            .collect()
    }

    pub(crate) fn single_initial_choices(&self, raw: &str) -> Vec<super::decoder::Choice> {
        if raw.len() != 1 || !raw.as_bytes()[0].is_ascii_lowercase() {
            return Vec::new();
        }
        self.initials
            .get(raw)
            .into_iter()
            .flatten()
            .map(|entry| {
                let mut choice = entry.choice(1);
                choice.abbreviated = usize::from(entry.reading.len() > 1);
                choice.penalize_abbreviations();
                choice
            })
            .collect()
    }

    /// Bounded traversal of canonical syllables, never a product of spellings.
    /// Every transition consumes either the entire syllable or its entered initial.
    #[cfg(test)]
    pub(crate) fn mixed_choices(&self, raw: &str) -> Vec<super::decoder::Choice> {
        let mut expanded = 0;
        self.mixed_prefix_choices(raw, &mut expanded, MIXED_BUDGET)
            .into_iter()
            .filter(|c| c.consumed == raw.len())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn mixed_prefix_choices(
        &self,
        raw: &str,
        expanded: &mut usize,
        total_limit: usize,
    ) -> Vec<super::decoder::Choice> {
        self.mixed_prefix_search(raw, expanded, total_limit, &mut false)
    }

    // A search can change on append only if it reached the old end, or
    // stopped part-way through a possible full syllable. Report both even
    // when that path did not produce a candidate.
    pub(crate) fn mixed_prefix_search(
        &self,
        raw: &str,
        expanded: &mut usize,
        total_limit: usize,
        extendible: &mut bool,
    ) -> Vec<super::decoder::Choice> {
        if raw.is_empty()
            || !raw.bytes().all(|b| b.is_ascii_lowercase() || b == b'\'')
            || raw.starts_with('\'')
            || raw.contains("''")
        {
            return Vec::new();
        }
        if *expanded >= total_limit {
            return Vec::new();
        }
        *expanded += 1;
        let mut stack = vec![(0usize, 0usize, 0usize, 0usize)];
        let mut states = std::collections::HashSet::new();
        let mut matches = Vec::new();
        let mut admitted = 1;
        while let Some((node, offset, full, abbreviated)) = stack.pop() {
            if !states.insert((node, offset, full, abbreviated)) {
                continue;
            }
            if abbreviated > 0 && matches.len() < MIXED_BUDGET {
                for entry in self
                    .syllables
                    .node(node)
                    .words
                    .into_iter()
                    .take(MIXED_BUDGET - matches.len())
                {
                    if matches.len() == MIXED_BUDGET {
                        break;
                    }
                    matches.push((entry, abbreviated, offset));
                }
            }
            *extendible |= offset == raw.len();
            if offset == raw.len() || admitted == MIXED_BUDGET || *expanded == total_limit {
                continue;
            }
            let node_view = self.syllables.node(node);
            let mut edges = node_view.edges.group(raw.as_bytes()[offset]);
            while admitted < MIXED_BUDGET && *expanded < total_limit {
                let Some((syllable, next)) = edges.next() else {
                    break;
                };
                for abbreviated_edge in [true, false] {
                    let token = if abbreviated_edge {
                        &syllable[..1]
                    } else {
                        syllable
                    };
                    // A one-letter syllable is full, not an abbreviation.
                    if abbreviated_edge && syllable.len() == 1 {
                        continue;
                    }
                    if !raw[offset..].starts_with(token) {
                        *extendible |= token.starts_with(&raw[offset..]);
                        continue;
                    }
                    let mut end = offset + token.len();
                    if raw.as_bytes().get(end) == Some(&b'\'') {
                        end += 1;
                    }
                    if admitted == MIXED_BUDGET || *expanded == total_limit {
                        continue;
                    }
                    admitted += 1;
                    *expanded += 1;
                    stack.push((
                        next,
                        end,
                        full + usize::from(!abbreviated_edge),
                        abbreviated + usize::from(abbreviated_edge),
                    ));
                }
            }
        }
        matches.sort_by(|(a, ac, ae), (b, bc, be)| {
            ae.cmp(be)
                .then_with(|| rank_entries(a, b))
                .then_with(|| ac.cmp(bc))
        });
        let mut seen = std::collections::HashSet::new();
        matches
            .into_iter()
            .filter(|(entry, _, end)| seen.insert((entry.text, entry.reading, *end)))
            .map(|(entry, abbreviated, end)| {
                let mut choice = entry.choice(end);
                choice.abbreviated = abbreviated;
                choice.penalize_abbreviations();
                choice
            })
            .collect()
    }

    // For an unseparated append only the new endpoint can introduce an
    // exact/initial edge. Conservatively rebuild for possible erhua too.
    pub(crate) fn may_end_edge(&self, raw: &str) -> bool {
        (raw.ends_with('r') && raw.len() <= 33 && self.builtin)
            || self.entries.contains_key(raw)
            || self.initials.contains_key(raw)
    }

    pub(crate) fn graph_choices(&self, raw: &str, per_end: usize) -> Vec<super::decoder::Choice> {
        let mut choices = self.prefix_choices_limited(raw, per_end);
        for end in 1..=raw.len() {
            if !raw.is_char_boundary(end) || raw.as_bytes().get(end) == Some(&b'\'') {
                continue;
            }
            choices.extend(
                self.initial_choices_limited(&raw[..end], per_end)
                    .into_iter()
                    .map(|mut choice| {
                        choice.abbreviated = choice
                            .candidate
                            .comment
                            .split('\'')
                            .filter(|syllable| syllable.len() > 1)
                            .count();
                        choice.penalize_abbreviations();
                        choice
                    }),
            );
        }
        choices
    }

    /// Parses a byte slice, reporting invalid UTF-8 as an engine error.
    pub fn from_tsv_bytes(bytes: &[u8]) -> Result<Self, EngineError> {
        let text = std::str::from_utf8(bytes).map_err(|error| EngineError::InvalidUtf8 {
            message: error.to_string(),
        })?;
        Self::from_tsv(text)
    }

    /// Returns ranked candidates for an exact Pinyin key.
    pub fn lookup(&self, pinyin: &str) -> Vec<Candidate> {
        // Direct lookup needs neither beam scores nor per-word learning events.
        self.exact_matches(pinyin)
            .map(|entry| Candidate::new(entry.text, entry.reading))
            .collect()
    }

    pub(crate) fn contains_exact_pair(&self, reading: &str, text: &str) -> bool {
        self.entries
            .get(&reading.replace('\'', ""))
            .is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry.reading == reading && entry.text == text)
            })
    }

    // Keep the full candidate's characters and syllables on either side.
    // An intact clause also blocks unrelated two-word spelling suggestions.
    pub(super) fn clause_initial(
        &self,
        raw: &str,
        source: &Candidate,
        queries: &mut usize,
    ) -> Option<Vec<super::decoder::Choice>> {
        let relevant = |s: &str| matches!(s, "e" | "de" | "o" | "wo" | "ai" | "mai");
        if !self.uses_spoken_ranking()
            || !(10..=48).contains(&raw.len())
            || !source.comment.split('\'').skip(2).take(3).any(relevant)
            || source.is_ai()
            || source.is_spelling()
            || !crate::ai::eligible_spelling_text(&source.text)
        {
            return None;
        }
        let mut parts: Vec<_> = source.comment.split('\'').collect();
        let mut chars: Vec<_> = source.text.chars().collect();
        // A trailing isolated vowel may itself be the typo (hao'o).
        // Do not suppress its repair just because the middle looks intact.
        if parts.len() != chars.len()
            || parts.len() < 5
            || matches!(parts.last().copied(), Some("a" | "e" | "o"))
            || !source
                .comment
                .bytes()
                .filter(|&b| b != b'\'')
                .eq(raw.bytes())
            || self.entries.contains_key(raw)
        {
            return None;
        }
        for at in 2..=4.min(parts.len() - 3) {
            if !relevant(parts[at]) {
                continue;
            }
            let left: String = chars[..at].iter().collect();
            let right: String = chars[at + 1..].iter().collect();
            let Some((full, ch)) =
                super::ranking::clause_syllable(&left, &right, &parts[at + 1..].join("'"))
            else {
                continue;
            };
            if parts[at] == full && chars[at] == ch {
                return Some(Vec::new());
            }
            if full.get(1..) != Some(parts[at]) {
                continue;
            }
            parts[at] = full;
            chars[at] = ch;
            let text: String = chars.into_iter().collect();
            let reading = parts.join("'");
            crate::ai::spelling_change_span(raw, &source.text, &source.comment, &text, &reading)?;
            if !self.exact_text_coverage(&text, &reading, queries) {
                return None;
            }
            let mut choice = super::decoder::Choice::word(
                Candidate::new(text, format!("{}{}", Candidate::SPELLING_PREFIX, reading)),
                raw.len(),
                1,
            );
            choice.events.clear();
            return Some(vec![choice]);
        }
        None
    }

    /// Delete an isolated vowel only when the remaining reading is attested.
    fn extra_syllable_choices(&self, raw: &str, source: &Candidate) -> Vec<super::decoder::Choice> {
        if !(4..=128).contains(&raw.len())
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
            || self.entries.contains_key(raw)
            || source.is_ai()
            || source.is_spelling()
            || !crate::ai::eligible_spelling_text(&source.text)
        {
            return Vec::new();
        }
        let syllables: Vec<_> = source.comment.split('\'').collect();
        let chars: Vec<_> = source.text.chars().collect();
        if syllables.len() != chars.len() || syllables.concat() != raw {
            return Vec::new();
        }
        let mut queries = 0;
        let mut choices = Vec::new();
        for offset in 0..syllables.len() {
            if !["a", "e", "o"].contains(&syllables[offset]) {
                continue;
            }
            let text: String = chars
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != offset)
                .map(|(_, c)| *c)
                .collect();
            let reading = syllables
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != offset)
                .map(|(_, s)| *s)
                .collect::<Vec<_>>()
                .join("'");
            if crate::ai::spelling_change_span(raw, &source.text, &source.comment, &text, &reading)
                .is_none()
                || !self.exact_text_coverage(&text, &reading, &mut queries)
            {
                continue;
            }
            let mut choice = super::decoder::Choice::word(
                Candidate::new(text, format!("{}{}", Candidate::SPELLING_PREFIX, reading)),
                raw.len(),
                1,
            );
            choice.events.clear();
            choices.push(choice);
            if choices.len() == 4 {
                break;
            }
        }
        choices
    }

    fn exact_text_coverage(&self, text: &str, reading: &str, queries: &mut usize) -> bool {
        let syllables: Vec<_> = reading.split('\'').collect();
        let chars: Vec<_> = text.chars().collect();
        let mut reached = vec![false; chars.len() + 1];
        reached[0] = true;
        for start in 0..chars.len() {
            if !reached[start] {
                continue;
            }
            let mut key = String::new();
            let mut word = String::new();
            for end in start..chars.len() {
                if *queries >= 1024 {
                    return false;
                }
                *queries += 1;
                key.push_str(syllables[end]);
                word.push(chars[end]);
                if self.entries.get(&key).is_some_and(|entries| {
                    entries.iter().any(|entry| {
                        entry.text == word && entry.reading == syllables[start..=end].join("'")
                    })
                }) {
                    reached[end + 1] = true;
                }
            }
        }
        reached[chars.len()]
    }

    /// A missing retroflex h can itself form an exact word. Offer a familiar
    /// alternative without replacing it. Long whole phrases also get a small
    /// transposition pass before the less specific two-word search.
    pub(crate) fn common_spelling_variant(&self, raw: &str) -> Option<super::decoder::Choice> {
        if !(4..=24).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let exact = self.entries.contains_key(raw);
        let mut key = raw.to_owned();
        let probe = |key: &str, minimum: usize| {
            self.entries
                .get(key)?
                .into_iter()
                .take(8)
                .find(|entry| {
                    entry.text.chars().count() >= minimum
                        && entry.text.chars().count() == entry.reading.split('\'').count()
                        && (entry.everyday
                            || (minimum >= 5
                                && entry.text.starts_with(['我', '你', '他', '她'])
                                && entry.text.ends_with(['了', '吗', '吧', '呢']))
                            || super::spoken_ranking::bonus(entry.text) >= 384
                            || super::ranking::dialogue_bonus(entry.reading, entry.text) > 0)
                        && super::single_spelling_edit(raw, entry.reading)
                })
                .map(|entry| {
                    let mut c = entry.choice(raw.len());
                    c.candidate
                        .comment
                        .insert_str(0, Candidate::SPELLING_PREFIX);
                    c.events.clear();
                    c
                })
        };
        if !exact && raw.len() >= 10 {
            for i in 1..raw.len() {
                if raw.as_bytes()[i] != raw.as_bytes()[i - 1] {
                    let pair = [raw.as_bytes()[i], raw.as_bytes()[i - 1]];
                    key.replace_range(i - 1..=i, std::str::from_utf8(&pair).ok()?);
                    if let Some(c) = probe(&key, 5) {
                        return Some(c);
                    }
                    key.replace_range(i - 1..=i, &raw[i - 1..=i]);
                }
            }
        }
        if exact && matches!(raw.as_bytes()[0], b'z' | b'c' | b's') && raw.as_bytes()[1] != b'h' {
            key.insert(1, 'h');
            return probe(&key, 2);
        }
        None
    }

    /// Bounded exact-key probes for one dictionary row (including long idioms).
    pub(crate) fn short_spelling_choices(&self, raw: &str) -> Vec<super::decoder::Choice> {
        if !(4..=24).contains(&raw.len())
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
            || self.entries.contains_key(raw)
        {
            return Vec::new();
        }
        self.edited_spelling_entries(raw, &mut 0, 1321)
            .into_iter()
            .map(|entry| {
                let mut choice = entry.choice(raw.len());
                choice.candidate.comment =
                    format!("{}{}", Candidate::SPELLING_PREFIX, entry.reading);
                choice.events.clear();
                choice
            })
            .collect()
    }

    fn edited_spelling_entries(
        &self,
        raw: &str,
        queries: &mut usize,
        limit: usize,
    ) -> Vec<LexiconEntry<'_>> {
        if !(4..=24).contains(&raw.len())
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
            || *queries >= limit
        {
            return Vec::new();
        }
        // Zero sorts before every legal byte. Fixed-width keys therefore
        // preserve the previous lexicographic query order and budget cutoff.
        let n = raw.len();
        let mut original = [0u8; 25];
        original[..n].copy_from_slice(raw.as_bytes());
        let mut keys = Vec::with_capacity(53 * n + 26);
        for i in 0..n {
            let mut key = original;
            key.copy_within(i + 1..=n, i);
            keys.push(key);
            for byte in b'a'..=b'z' {
                if byte != raw.as_bytes()[i] {
                    let mut key = original;
                    key[i] = byte;
                    keys.push(key);
                }
            }
        }
        for i in 0..=n {
            let mut key = original;
            key.copy_within(i..n, i + 1);
            for byte in b'a'..=b'z' {
                key[i] = byte;
                keys.push(key);
            }
        }
        for i in 0..n - 1 {
            let mut key = original;
            key.swap(i, i + 1);
            if key != original {
                keys.push(key);
            }
        }
        keys.sort_unstable();
        keys.dedup();
        let mut words = Vec::new();
        for key in &keys {
            if *queries >= limit {
                break;
            }
            *queries += 1;
            let len = if key[n] != 0 {
                n + 1
            } else if key[n - 1] != 0 {
                n
            } else {
                n - 1
            };
            let key = std::str::from_utf8(&key[..len]).expect("lowercase ASCII spelling");
            if let Some(entries) = self.entries.get(key) {
                words.extend(entries.into_iter().filter(|entry| {
                    (2..=6).contains(&entry.text.chars().count())
                        && entry
                            .text
                            .chars()
                            .all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
                        && entry.reading.split('\'').count() == entry.text.chars().count()
                        && super::single_spelling_edit(raw, entry.reading)
                }));
            }
        }
        words.sort_by(|a, b| rank_entries(a, b));
        let mut seen = std::collections::HashSet::new();
        words
            .into_iter()
            .filter(|entry| seen.insert(entry.text))
            .take(4)
            .collect()
    }

    // An exact person + time + predicate is easy to misread as two
    // misspelled words (老师正在办公室 -> 暴食症 | 在办公室). Recognize
    // that boundary before the two-word search. None delegates to the
    // existing search, an empty list protects an intact clause.
    fn temporal_clause(
        &self,
        raw: &str,
        queries: &mut usize,
    ) -> Option<Vec<super::decoder::Choice>> {
        if !self.uses_spoken_ranking() || !(15..=36).contains(&raw.len()) {
            return None;
        }
        const MARKERS: &[(&str, &str)] = &[
            ("zhengzai", "正在"),
            ("jintian", "今天"),
            ("mingtian", "明天"),
            ("zuotian", "昨天"),
            ("houtian", "后天"),
            ("zhoumo", "周末"),
            ("jinwan", "今晚"),
            ("mingwan", "明晚"),
            ("zuowan", "昨晚"),
        ];
        // A small part of the same 4096-lookup budget. No recursive
        // decoding, insertion search, or scan over the full dictionary.
        let end = *queries + 96;
        let mut lookup = |key: &str| {
            if *queries >= end {
                return None;
            }
            *queries += 1;
            self.entries.get(key)
        };
        let mut found = None;
        for start in 0..=1 {
            if start == 1 && b"aeiouv".contains(&raw.as_bytes()[0]) {
                break;
            }
            for left in (start + 4)..=10.min(raw.len() - 8) {
                let Some(subject) = lookup(&raw[start..left]).and_then(|rows| {
                    rows.into_iter()
                        .take(6)
                        .find(|e| super::ranking::person_subject(e.text))
                }) else {
                    continue;
                };
                for right in (left + 4)..=(left + 9).min(raw.len() - 4) {
                    let tail = &raw[right..];
                    let predicate = |e: &LexiconEntry<'_>| {
                        (2..=5).contains(&e.text.chars().count())
                            && e.reading.split('\'').count() == e.text.chars().count()
                            && e.text.chars().all(super::is_han)
                            && (e.weight >= 128
                                || e.everyday
                                || e.text.starts_with(['去', '来', '回']))
                    };
                    let mut last = lookup(tail).and_then(|r| r.into_iter().take(4).find(predicate));
                    let repeated = last.is_none()
                        && start == 0
                        && tail.as_bytes()[tail.len() - 1] == tail.as_bytes()[tail.len() - 2];
                    if repeated {
                        last = lookup(&tail[..tail.len() - 1])
                            .and_then(|r| r.into_iter().take(4).find(predicate));
                    }
                    let Some(last) = last else { continue };
                    let middle = &raw[left..right];
                    for &(key, text) in MARKERS {
                        if middle != key
                            && (start != 0 || repeated || !super::single_spelling_edit(middle, key))
                        {
                            continue;
                        }
                        let Some(marker) = lookup(key)
                            .and_then(|rows| rows.into_iter().take(4).find(|e| e.text == text))
                        else {
                            continue;
                        };
                        if middle == key && start == 0 && !repeated {
                            return Some(Vec::new());
                        }
                        let reading =
                            format!("{}'{}'{}", subject.reading, marker.reading, last.reading);
                        if !super::single_spelling_edit(raw, &reading) {
                            continue;
                        }
                        // Never choose between two equally plausible edits.
                        if found.is_some() {
                            return Some(Vec::new());
                        }
                        let text = format!("{}{}{}", subject.text, marker.text, last.text);
                        let candidate = Candidate::new(
                            text,
                            format!("{}{}", Candidate::SPELLING_PREFIX, reading),
                        );
                        found = Some(super::decoder::Choice::word(candidate, raw.len(), 1));
                    }
                }
            }
        }
        found.map(|mut choice| {
            choice.events.clear();
            vec![choice]
        })
    }

    /// Prefer a recognized clause to removing a vowel from a swapped
    /// syllable. Otherwise try dropping an extra vowel, then joining one
    /// edited dictionary word to one exact word.
    pub(crate) fn composed_spelling_choices(
        &self,
        raw: &str,
        source: Option<&Candidate>,
    ) -> Vec<super::decoder::Choice> {
        const LIMIT: usize = 4096;
        let extra = || source.map_or_else(Vec::new, |c| self.extra_syllable_choices(raw, c));
        if !(4..=48).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_lowercase()) {
            return extra();
        }
        let mut queries = 1;
        if self.entries.contains_key(raw) {
            return Vec::new();
        }
        let eligible = |entry: &LexiconEntry<'_>| {
            (1..=6).contains(&entry.text.chars().count())
                && entry
                    .text
                    .chars()
                    .all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
                && entry.reading.split('\'').count() == entry.text.chars().count()
                && entry
                    .reading
                    .split('\'')
                    .all(|s| s.bytes().any(|b| b"aeiouv".contains(&b)))
        };
        // Validate an unchanged two-word parse independently of repair lengths.
        for split in 1..raw.len() {
            queries += 1;
            if self
                .entries
                .get(&raw[..split])
                .is_some_and(|words| words.into_iter().any(|word| eligible(&word)))
            {
                queries += 1;
                if self
                    .entries
                    .get(&raw[split..])
                    .is_some_and(|words| words.into_iter().any(|word| eligible(&word)))
                {
                    return extra();
                }
            }
        }
        if let Some(clause) = self.temporal_clause(raw, &mut queries) {
            return clause;
        }
        let mut splits = Vec::new();
        for split in 1..raw.len() {
            for exact_first in [true, false] {
                let (exact, edited) = if exact_first {
                    (&raw[..split], &raw[split..])
                } else {
                    (&raw[split..], &raw[..split])
                };
                if !(4..=24).contains(&edited.len()) {
                    continue;
                }
                queries += 1;
                if let Some(entries) = self.entries.get(exact) {
                    let entries: Vec<_> = entries.into_iter().filter(eligible).take(4).collect();
                    if !entries.is_empty() {
                        splits.push((exact.len(), split, exact_first, entries));
                    }
                }
            }
        }
        splits
            .sort_by_key(|(length, split, first, _)| (std::cmp::Reverse(*length), *split, *first));
        let mut candidates = Vec::new();
        for (_, split, exact_first, entries) in splits {
            if queries >= LIMIT {
                break;
            }
            let edited = if exact_first {
                &raw[split..]
            } else {
                &raw[..split]
            };
            let repairs = self.edited_spelling_entries(edited, &mut queries, LIMIT);
            for exact in entries {
                for repair in &repairs {
                    let (left, right) = if exact_first {
                        (exact, *repair)
                    } else {
                        (*repair, exact)
                    };
                    let text = format!("{}{}", left.text, right.text);
                    let reading = format!("{}'{}", left.reading, right.reading);
                    if !super::single_spelling_edit(raw, &reading) {
                        continue;
                    }
                    let score = |entry: &LexiconEntry| {
                        super::decoder::lexical_score(
                            if entry.everyday {
                                entry.weight.max(EVERYDAY_RANKING_FLOOR)
                            } else {
                                entry.weight
                            },
                            entry.text.chars().count(),
                        )
                    };
                    // Alphabetical order alone puts 区 before 去. Reuse
                    // attested phrase boundaries for the same pronunciation,
                    // including a time word at the end of a longer subject.
                    let link = if self.uses_spoken_ranking() {
                        super::ranking::spelling_link_bonus(left.text, right.text, right.reading)
                    } else {
                        0
                    };
                    candidates.push((score(&left) + score(&right) + link, text, reading));
                }
            }
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let mut seen = std::collections::HashSet::new();
        let mut choices = extra();
        choices.extend(
            candidates
                .into_iter()
                .filter(|(_, text, _)| seen.insert(text.clone()))
                .take(4)
                .map(|(_, text, reading)| {
                    let mut choice = super::decoder::Choice::word(
                        Candidate::new(text, format!("{}{}", Candidate::SPELLING_PREFIX, reading)),
                        raw.len(),
                        1,
                    );
                    choice.events.clear();
                    choice
                }),
        );
        choices
    }

    /// Make one immutable activation snapshot with explicitly supplied local words.
    pub fn with_overlay(&self, tsv: &str) -> Result<Self, EngineError> {
        if tsv.trim().is_empty() {
            return Ok(self.clone());
        }
        let overlay = Self::parse_entries(tsv)?;
        let mut result = self.clone();
        let mut additions: Vec<_> = overlay.into_values().flatten().collect();
        additions.sort_by(|a, b| {
            a.reading
                .cmp(&b.reading)
                .then_with(|| index::rank_owned(a, b))
        });
        for mut addition in additions {
            if let Some(old) = result
                .entries
                .get(&addition.reading.replace('\'', ""))
                .and_then(|words| {
                    words
                        .into_iter()
                        .find(|e| e.text == addition.text && e.reading == addition.reading)
                })
            {
                // Updates also contain the built-in tables. Reusing an unchanged
                // entry preserves its flags and avoids copying all three indexes.
                if addition.weight <= old.weight {
                    continue;
                }
                addition.everyday = old.everyday;
                addition.emoji = old.emoji;
            }
            result.replace_entry(addition);
        }
        Ok(result)
    }

    /// Replace a single logical word in all lanes, copying only touched buckets
    /// and trie paths; no layer gets an independent traversal budget.
    fn replace_entry(&mut self, entry: Entry) {
        let key = entry.reading.replace('\'', "");
        let replace = |table: &mut Table, key: String| {
            let mut words: Vec<_> = table
                .get(&key)
                .into_iter()
                .flatten()
                .map(LexiconEntry::owned)
                .collect();
            if let Some(old) = words
                .iter_mut()
                .find(|e| e.text == entry.text && e.reading == entry.reading)
            {
                *old = entry.clone();
            } else {
                words.push(entry.clone());
            }
            words.sort_by(index::rank_owned);
            table.replace(key, words);
        };
        replace(Arc::make_mut(&mut self.entries), key);
        let syllables: Vec<_> = entry.reading.split('\'').collect();
        if syllables.len() == entry.text.chars().count() {
            let key = syllables.iter().map(|s| s.as_bytes()[0] as char).collect();
            replace(Arc::make_mut(&mut self.initials), key);
        }
        Arc::make_mut(&mut self.syllables).put(entry);
    }

    /// Bounded local adjustment; never creates a word absent from the active dictionary.
    pub fn with_learning(&self, events: &[(super::LearningEvent, u32)]) -> Self {
        let mut result = self.clone();
        for (event, count) in events {
            let word = result
                .entries
                .get(&event.pinyin.replace('\'', ""))
                .and_then(|words| {
                    words
                        .into_iter()
                        .find(|e| e.text == event.text && e.reading == event.pinyin)
                })
                .map(LexiconEntry::owned);
            if let Some(mut word) = word {
                word.weight = word
                    .weight
                    .saturating_add(count.saturating_mul(512).min(8192));
                result.replace_entry(word);
            }
        }
        result
    }

    pub(crate) fn exact_choices(&self, raw: &str) -> Vec<super::decoder::Choice> {
        self.exact_choices_limited(raw, usize::MAX)
    }

    pub(super) fn exact_word(&self, reading: &str, text: &str) -> Option<super::decoder::Choice> {
        self.entries
            .get(&reading.replace('\'', ""))?
            .iter()
            .find(|entry| entry.reading == reading && entry.text == text)
            .map(|entry| entry.choice(reading.len()))
    }

    fn exact_choices_limited(&self, raw: &str, limit: usize) -> Vec<super::decoder::Choice> {
        self.exact_matches(raw)
            .take(limit)
            .map(|entry| entry.choice(raw.len()))
            .collect()
    }

    fn exact_matches<'a>(&'a self, raw: &'a str) -> impl Iterator<Item = LexiconEntry<'a>> {
        let cleaned;
        let separated = raw.contains('\'');
        let compact = if separated {
            cleaned = raw.replace('\'', "");
            cleaned.as_str()
        } else {
            raw
        };
        let mut seen = std::collections::HashSet::new();
        self.entries
            .get(compact)
            .into_iter()
            .flatten()
            .filter(move |entry| !separated || super::segment::boundaries_match(raw, entry.reading))
            .filter(move |entry| seen.insert(entry.text))
    }

    pub(crate) fn prefix_choices(&self, raw: &str) -> Vec<super::decoder::Choice> {
        self.prefix_choices_limited(raw, usize::MAX)
    }

    pub(crate) fn prefix_choices_limited(
        &self,
        raw: &str,
        per_prefix: usize,
    ) -> Vec<super::decoder::Choice> {
        let mut choices = Vec::new();
        for end in 1..=raw.len() {
            // Raw composition is restricted to ASCII before this function is called.
            if !raw.is_char_boundary(end) {
                continue;
            }
            // The delimiter belongs to the preceding span. Never offer a
            // prefix whose selection strands a leading apostrophe in the tail.
            if raw.as_bytes().get(end) == Some(&b'\'') {
                continue;
            }
            choices.extend(self.exact_choices_limited(&raw[..end], per_prefix));
            // An r after an entire syllable can abbreviate a final 儿.
            // Only accept attested words with that precise canonical ending.
            // Keep the consumed byte range in the original spelling.
            let span = &raw[..end];
            let body = span.trim_end_matches('\'');
            if self.builtin && body.len() >= 3 && body.ends_with('r') && !body.ends_with("er") {
                let stem = &body[..body.len() - 1];
                if !stem.ends_with('\'') && stem.len() <= 32 {
                    let expanded = format!("{stem}'er");
                    let mut alternatives = self.exact_choices_limited(&expanded, per_prefix);
                    alternatives.retain(|c| {
                        c.candidate.text.ends_with('儿') && c.candidate.comment.ends_with("'er")
                    });
                    for mut c in alternatives {
                        c.consumed = end;
                        choices.push(c);
                    }
                }
            }
        }
        choices
    }

    /// Number of distinct Pinyin keys in this lexicon.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indexed_fixture(tsv: &str) -> Lexicon {
        let bytes = index::encode(&Lexicon::parse_entries(tsv).unwrap());
        // Fixture lifetime only: production uses include_bytes, not a leaked allocation.
        let base = index::Index::open(Box::leak(bytes.into_boxed_slice())).unwrap();
        Lexicon {
            dormant: false,
            builtin: false,
            entries: Arc::new(Table::indexed(base, 24)),
            initials: Arc::new(Table::indexed(base, 32)),
            syllables: Arc::new(SyllableTrie::indexed(base)),
        }
    }

    fn assert_queries_equal(a: &Lexicon, b: &Lexicon) {
        let keys: std::collections::BTreeSet<_> =
            a.entries.keys().chain(b.entries.keys()).collect();
        for key in keys {
            assert_eq!(a.lookup(key), b.lookup(key), "{key}");
        }
        for raw in [
            "nh",
            "nih",
            "ni'h",
            "nhao",
            "junbj",
            "junbujian",
            "jun'bu'jian",
            "aoe",
            "xian",
            "xi'an",
        ] {
            assert_eq!(
                format!("{:?}", a.initial_choices(raw)),
                format!("{:?}", b.initial_choices(raw)),
                "initial {raw}"
            );
            assert_eq!(
                format!("{:?}", a.single_initial_choices(raw)),
                format!("{:?}", b.single_initial_choices(raw)),
                "single initial {raw}"
            );
            for limit in [1, 4, 17, MIXED_BUDGET] {
                let (mut ae, mut be) = (0, 0);
                assert_eq!(
                    format!("{:?}", a.mixed_prefix_choices(raw, &mut ae, limit)),
                    format!("{:?}", b.mixed_prefix_choices(raw, &mut be, limit)),
                    "mixed {raw} {limit}"
                );
                assert_eq!(ae, be);
            }
            for budget in [(512, 4096), (3, 7), (30, 12)] {
                let (mut ab, mut bb) = (budget, budget);
                assert_eq!(
                    format!("{:?}", a.completion_choice(raw, &mut ab)),
                    format!("{:?}", b.completion_choice(raw, &mut bb)),
                    "completion {raw} {budget:?}"
                );
                assert_eq!(ab, bb);
            }
            assert_eq!(
                format!("{:?}", a.graph_choices(raw, 4)),
                format!("{:?}", b.graph_choices(raw, 4))
            );
        }
    }

    #[test]
    fn indexed_fixture_preserves_dynamic_queries_and_layered_budgets() {
        let tsv = "ni'hao\t你好\t100\nni'hao\t拟好\t40\nni'hao\t你好\t2\nni\t你\t90\nna\t那\t80\njun'bu'jian'ren\t君不见人\t300\njun'bu'jian'tian\t君不见天\t200\na'o'e'he\t阿哦额和\t10\nxi'an\t西安\t20\nxian\t先\t21";
        let indexed = indexed_fixture(tsv);
        assert!(indexed.entries.pristine_index());
        assert!(indexed.initials.pristine_index());
        assert!(indexed.syllables.pristine_index());
        let dynamic = Lexicon::from_tsv(tsv).unwrap();
        assert_queries_equal(&indexed, &dynamic);
        let overlay = "ni'hao\t你好\t400\nni'hao\t私好\t500\njun'bo'jian'ren\t君拨见人\t600\njun'bu'jian'di\t君不见地\t700";
        let patched = indexed.with_overlay(overlay).unwrap();
        assert_eq!(patched.entries.patch_len(), 3);
        assert!(indexed.entries.pristine_index());
        assert!(indexed.initials.pristine_index());
        assert!(indexed.syllables.pristine_index());
        let rebuilt = Lexicon::from_tsv(&format!("{tsv}\n{overlay}")).unwrap();
        assert_queries_equal(&patched, &rebuilt);
        assert_queries_equal(&indexed, &dynamic);
        assert_eq!(patched.len(), rebuilt.len());
        let events = [(
            super::super::LearningEvent {
                pinyin: "ni'hao".into(),
                text: "拟好".into(),
            },
            2,
        )];
        assert_queries_equal(
            &patched.with_learning(&events),
            &rebuilt.with_learning(&events),
        );
        assert_queries_equal(&indexed, &dynamic);
        assert_eq!(patched.lookup("nihao")[0].text, "私好");
        let repeated = patched.with_overlay("ni'hao\t你好\t1").unwrap();
        assert_eq!(
            repeated
                .entries
                .get("nihao")
                .unwrap()
                .into_iter()
                .find(|e| e.text == "你好")
                .unwrap()
                .weight,
            400
        );
    }

    #[test]
    fn lazy_large_buckets_decode_only_requested_candidates() {
        let mut tsv = String::new();
        for i in 0..8192u32 {
            let character = char::from_u32(0x4e00 + i).unwrap();
            tsv.push_str(&format!("ni'hao\t你{character}\t{}\n", i + 1));
        }
        let indexed = indexed_fixture(&tsv);
        let dynamic = Lexicon::from_tsv(&tsv).unwrap();
        let patched = indexed.with_overlay("ni'hao\t你好\t99999").unwrap();
        for lexicon in [&indexed, &dynamic, &patched] {
            for limit in [0, 1, 4] {
                index::metrics::reset();
                let choices = lexicon.initial_choices_limited("nh", limit);
                assert_eq!(choices.len(), limit);
                assert_eq!(index::metrics::get().words, limit, "initial limit {limit}");
                index::metrics::reset();
                let choices = lexicon.exact_choices_limited("nihao", limit);
                assert_eq!(choices.len(), limit);
                assert_eq!(index::metrics::get().words, limit, "exact limit {limit}");
            }
        }
    }

    #[test]
    fn lazy_large_fanout_decoding_obeys_small_query_budgets() {
        let mut tsv = String::new();
        for i in 0..4096u32 {
            let (a, b, c) = ((i / 676) as u8, ((i / 26) % 26) as u8, (i % 26) as u8);
            let suffix = [b'h', b'a' + a, b'a' + b, b'a' + c];
            let syllable = std::str::from_utf8(&suffix).unwrap();
            let character = char::from_u32(0x4e00 + i).unwrap();
            tsv.push_str(&format!(
                "jun'bu'jian'{syllable}\t君不见{character}\t{}\n",
                i + 1
            ));
        }
        let indexed = indexed_fixture(&tsv);
        let dynamic = Lexicon::from_tsv(&tsv).unwrap();
        for descendant in [1, 4] {
            let mut results = Vec::new();
            for lexicon in [&indexed, &dynamic] {
                let mut budget = (512, descendant);
                index::metrics::reset();
                results.push(format!(
                    "{:?}",
                    lexicon.completion_choice("junbujian", &mut budget)
                ));
                let reads = index::metrics::get();
                assert_eq!(reads.words, 0);
                assert_eq!(reads.edges, 3 + descendant - 1, "{reads:?}");
                assert!(reads.probes <= 64, "{reads:?}");
                assert_eq!(budget.1, 0);
            }
            assert_eq!(results[0], results[1]);
        }
        let mut results = Vec::new();
        for lexicon in [&indexed, &dynamic] {
            let mut expanded = 0;
            index::metrics::reset();
            results.push(format!(
                "{:?}",
                lexicon.mixed_prefix_choices("jbjh", &mut expanded, 6)
            ));
            let reads = index::metrics::get();
            assert!(reads.edges <= 6, "{reads:?}");
            assert!(reads.words <= 2, "{reads:?}");
            assert!(reads.probes <= 64, "{reads:?}");
            assert_eq!(expanded, 6);
        }
        assert_eq!(results[0], results[1]);
    }

    #[test]
    fn initial_recovery_preserves_outer_syllables_and_requires_matching_context() {
        let lexicon = Lexicon::builtin().unwrap();
        let source = Candidate::new("今天鄂天气很好", "jin'tian'e'tian'qi'hen'hao");
        let mut queries = 0;
        let choices = lexicon
            .clause_initial("jintianetianqihenhao", &source, &mut queries)
            .unwrap();
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].candidate.text, "今天的天气很好");
        assert!(queries <= 32);
        let mut spent = 1024;
        assert!(lexicon
            .clause_initial("jintianetianqihenhao", &source, &mut spent)
            .is_none());
        assert_eq!(spent, 1024);
        for (raw, from, reading) in [
            ("woxiangaini", "我想爱你", "wo'xiang'ai'ni"),
            ("woxiangaiyigeren", "我想爱一个人", "wo'xiang'ai'yi'ge'ren"),
            ("jintianetianqihenhao", "今天饿肚子", "jin'tian'e'du'zi"),
            (
                "jintianetianqihenhao",
                "今天鄂天气很好",
                "jin'tian'e'tian'qi'hen'hao'le",
            ),
        ] {
            let source = Candidate::new(from, reading);
            assert!(
                lexicon.clause_initial(raw, &source, &mut 0).is_none(),
                "{raw}"
            );
        }
    }

    #[test]
    fn spelling_key_budget_is_shared_and_never_reset_between_segments() {
        let lexicon = Lexicon::from_tsv("jin'tian\t今天\t100\nzao'shang\t早上\t100").unwrap();
        let mut queries = 31;
        lexicon.edited_spelling_entries("jintain", &mut queries, 32);
        assert_eq!(queries, 32);
        assert!(lexicon
            .edited_spelling_entries("zaosahng", &mut queries, 32)
            .is_empty());
        assert_eq!(queries, 32);
        assert!(lexicon
            .composed_spelling_choices(&"q".repeat(49), None)
            .is_empty());
        assert!(lexicon
            .composed_spelling_choices("jin'tainzaoshang", None)
            .is_empty());
    }

    #[test]
    fn supplemental_metadata_penalizes_vowelless_syllables_without_changing_legacy() {
        let lexicon =
            Lexicon::from_tsv("n\t嗯\t100\nshu'ru\t输入\t100\nni'hao\t你好\t100").unwrap();
        let n = &lexicon.exact_choices("n")[0];
        assert_eq!(
            n.supplemental_score,
            super::super::decoder::lexical_score(100, 1) - 1024
        );
        let input = &lexicon.exact_choices("shuru")[0];
        assert_eq!(
            input.supplemental_score,
            super::super::decoder::lexical_score(16384, 2)
        );
        let hello = &lexicon.exact_choices("nihao")[0];
        assert_eq!(
            hello.supplemental_score,
            super::super::decoder::lexical_score(100, 2)
        );
        assert!(lexicon
            .entries
            .values()
            .flatten()
            .all(|entry| !entry.everyday && entry.weight == 100));
        let mut mixed = lexicon.mixed_choices("shur").remove(0);
        assert_eq!(mixed.abbreviated, 1);
        assert_eq!(mixed.supplemental_score, input.supplemental_score - 512);
        // Keep the existing score/abbreviation method semantics.
        mixed.penalize_abbreviations();
        assert_eq!(mixed.supplemental_score, input.supplemental_score - 1024);
    }

    #[test]
    fn everyday_layer_only_classifies_existing_builtin_words_without_changing_weights() {
        let raw = Lexicon::from_tsv(BUILTIN_LEXICON).unwrap();
        let builtin = Lexicon::builtin().unwrap();
        // The builtin index is the upstream dictionary plus the two project
        // tables merged at build time, so it is a superset of the upstream
        // keys, and every upstream row keeps its exact row set and weight.
        assert!(builtin.len() >= raw.len());
        let mut classified = std::collections::HashSet::new();
        let mut eligible_text = std::collections::HashSet::new();
        for (key, entries) in raw.entries.iter() {
            let ranked: Vec<_> = builtin.entries.get(key).unwrap().into_iter().collect();
            assert!(ranked.len() >= entries.len());
            for entry in entries {
                let actual = ranked
                    .iter()
                    .find(|e| e.text == entry.text && e.reading == entry.reading)
                    .unwrap();
                assert_eq!(actual.weight, entry.weight);
                assert!(!entry.everyday, "custom TSV must remain unclassified");
                if entry.reading.contains('\'')
                    && entry.reading.split('\'').count() == entry.text.chars().count()
                {
                    eligible_text.insert(entry.text);
                }
                if actual.everyday {
                    assert!(actual.reading.contains('\''));
                    assert_eq!(
                        actual.reading.split('\'').count(),
                        actual.text.chars().count()
                    );
                    classified.insert(actual.text);
                }
            }
            assert!(ranked
                .windows(2)
                .all(|w| !rank_entries(&w[0], &w[1]).is_gt()));
        }
        let expected: std::collections::HashSet<_> = EVERYDAY_PAIRS
            .split_whitespace()
            .map(|pair| pair.split_once('=').unwrap().1)
            .chain(
                EVERYDAY_PHRASES
                    .lines()
                    .filter(|line| !line.is_empty() && !line.starts_with('#'))
                    .map(|line| line.split('\t').nth(1).unwrap()),
            )
            .filter(|text| eligible_text.contains(*text))
            .collect();
        assert_eq!(
            classified
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>(),
            expected
        );
        for words in builtin.initials.values() {
            let words: Vec<_> = words.into_iter().collect();
            assert!(words
                .windows(2)
                .all(|w| !rank_entries(&w[0], &w[1]).is_gt()));
        }
    }

    #[test]
    fn builtin_snapshots_keep_classes_and_user_weights_separate() {
        let base = Lexicon::builtin().unwrap();
        let before = base.lookup("nihao");
        let overlay = base
            .with_overlay("ni'hao\t你好\t4294967295\nni'hao\t私词\t4294967295")
            .unwrap();
        let entries = overlay.entries.get("nihao").unwrap();
        let hello = entries.iter().find(|e| e.text == "你好").unwrap();
        let private = entries.iter().find(|e| e.text == "私词").unwrap();
        assert!(hello.everyday);
        assert!(!private.everyday);
        assert_eq!(hello.weight, u32::MAX);
        assert_eq!(private.weight, u32::MAX);
        assert_eq!(overlay.lookup("nihao")[0].text, "你好");
        let learned = overlay.with_learning(&[(
            super::super::LearningEvent {
                pinyin: "ni'hao".into(),
                text: "私词".into(),
            },
            u32::MAX,
        )]);
        assert_eq!(
            learned
                .entries
                .get("nihao")
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            overlay
                .entries
                .get("nihao")
                .unwrap()
                .iter()
                .collect::<Vec<_>>()
        );
        assert_eq!(base.lookup("nihao"), before);
        assert_eq!(Lexicon::builtin().unwrap().lookup("nihao"), before);
    }

    #[test]
    fn builtin_and_clones_share_the_read_only_table() {
        let first = Lexicon::builtin().unwrap();
        assert!(first.entries.pristine_index());
        assert!(first.initials.pristine_index());
        assert!(first.syllables.pristine_index());
        let second = Lexicon::builtin().unwrap();
        let snapshot = first.clone();
        assert!(Arc::ptr_eq(&first.entries, &second.entries));
        assert!(Arc::ptr_eq(&first.entries, &snapshot.entries));
        assert!(Arc::ptr_eq(&first.initials, &second.initials));
        assert!(Arc::ptr_eq(&first.initials, &snapshot.initials));
        assert!(Arc::ptr_eq(&first.syllables, &second.syllables));
        assert!(Arc::ptr_eq(&first.syllables, &snapshot.syllables));
        let custom = Lexicon::from_tsv("ni\t你\t1").unwrap();
        assert!(!Arc::ptr_eq(&first.entries, &custom.entries));
    }

    #[test]
    fn duplicate_text_keeps_highest_weight_even_when_separated_by_other_weights() {
        let lexicon = Lexicon::from_tsv("ni\t你\t100\nni\t尼\t80\nni\t你\t50").unwrap();
        let candidates = lexicon.lookup("ni");
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].text, "你");
        assert_eq!(
            lexicon
                .entries
                .get("ni")
                .unwrap()
                .iter()
                .next()
                .unwrap()
                .weight,
            100
        );
    }

    #[test]
    fn mixed_index_snapshots_keep_overlay_and_learning_isolated() {
        let base = Lexicon::from_tsv("ni'hao\t你好\t100\nni'hao\t拟好\t1").unwrap();
        assert_eq!(base.mixed_choices("nih")[0].candidate.text, "你好");
        let overlay = base.with_overlay("ni'hao\t私好\t200").unwrap();
        assert_eq!(overlay.mixed_choices("nih")[0].candidate.text, "私好");
        let learned = base.with_learning(&[(
            super::super::LearningEvent {
                pinyin: "ni'hao".into(),
                text: "拟好".into(),
            },
            1,
        )]);
        assert_eq!(learned.mixed_choices("nih")[0].candidate.text, "拟好");
        assert_eq!(base.mixed_choices("nih")[0].candidate.text, "你好");
    }

    #[test]
    fn limiting_initial_materialization_preserves_rank_and_complete_whole_choices() {
        let lexicon = Lexicon::builtin().unwrap();
        for raw in ["ys", "nh", "sm", "zg", "n'h", "unknown"] {
            let complete = lexicon.initial_choices(raw);
            for limit in [0, 1, 4, usize::MAX] {
                let expected: Vec<_> = complete.iter().take(limit).cloned().collect();
                let actual = lexicon.initial_choices_limited(raw, limit);
                // Include score, canonical reading, consumed and learning identity.
                assert_eq!(format!("{actual:?}"), format!("{expected:?}"), "{raw}");
            }
        }
        assert!(lexicon.initial_choices("ys").len() > 4);
        for raw in ["shenmeys", "ninh", "shi", "n'h"] {
            let mut expected = lexicon.prefix_choices_limited(raw, 4);
            for end in 1..=raw.len() {
                if raw.as_bytes().get(end) == Some(&b'\'') {
                    continue;
                }
                expected.extend(
                    lexicon
                        .initial_choices(&raw[..end])
                        .into_iter()
                        .take(4)
                        .map(|mut choice| {
                            choice.abbreviated = choice
                                .candidate
                                .comment
                                .split('\'')
                                .filter(|s| s.len() > 1)
                                .count();
                            choice.penalize_abbreviations();
                            choice
                        }),
                );
            }
            assert_eq!(
                format!("{:?}", lexicon.graph_choices(raw, 4)),
                format!("{expected:?}"),
                "{raw}"
            );
        }
    }

    #[test]
    fn mixed_trie_is_linear_not_a_spelling_product_and_query_is_bounded() {
        let reading = vec!["shen"; 40].join("'");
        let text = "什".repeat(40);
        let lexicon = Lexicon::from_tsv(&format!("{reading}\t{text}\t1")).unwrap();
        assert_eq!(lexicon.syllables.len(), 41);
        assert_eq!(lexicon.mixed_choices(&"s".repeat(40)).len(), 1);
        assert!(lexicon.mixed_choices(&"s".repeat(128)).is_empty());
        let mut tsv = String::new();
        for length in 2..=60 {
            tsv.push_str(&format!(
                "{}\t{}\t1\n",
                vec!["a"; length].join("'"),
                "啊".repeat(length)
            ));
        }
        let ambiguous = Lexicon::from_tsv(&tsv).unwrap();
        assert!(ambiguous.mixed_choices(&"a".repeat(60)).len() <= MIXED_BUDGET);
    }

    #[test]
    fn every_baseline_character_is_reachable_through_the_actual_lookup() {
        use std::collections::HashSet;
        let lexicon = Lexicon::builtin().unwrap();
        let reachable: HashSet<_> = lexicon
            .entries
            .keys()
            .flat_map(|key| lexicon.lookup(key))
            .filter(|candidate| candidate.text.chars().count() == 1)
            .map(|candidate| candidate.text.chars().next().unwrap())
            .collect();
        let mut baseline = HashSet::new();
        for line in std::str::from_utf8(
            flower_dict::asset("data/pinyin/sources/kMandarin_8105.txt").unwrap(),
        )
        .unwrap()
        .lines()
        {
            if !line.starts_with("U+") {
                continue;
            }
            let token = line.split(':').next().unwrap();
            let char = char::from_u32(u32::from_str_radix(&token[2..], 16).unwrap()).unwrap();
            assert!(baseline.insert(char), "duplicate baseline character");
            assert!(
                reachable.contains(&char),
                "unreachable baseline character {token}"
            );
        }
        assert_eq!(baseline.len(), 8105);
        assert!(reachable.len() > 40000);
    }

    #[test]
    fn multi_readings_umlaut_and_supplementary_characters_are_available() {
        let lexicon = Lexicon::builtin().unwrap();
        for (key, text) in [
            ("chong", "重"),
            ("zhong", "重"),
            ("hang", "行"),
            ("xing", "行"),
            ("lv", "吕"),
            ("nv", "女"),
            ("lve", "略"),
            ("nve", "虐"),
            ("he", "𠀀"),
        ] {
            assert!(
                lexicon
                    .lookup(key)
                    .iter()
                    .any(|candidate| candidate.text == text),
                "missing {text} for {key}"
            );
        }
    }
}
