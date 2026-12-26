#![forbid(unsafe_code)]
//! Platform-independent Pinyin input state and candidate generation.
//!
//! The platform layer translates Windows virtual keys into [`KeyEvent`] values
//! and routes them through [`EngineRouter`]. The resulting
//! [`CompositionUpdate`] values are rendered by the platform layer.

mod decoder;
mod error;
mod key;
mod lexicon;
pub mod paging;
mod ranking;
mod router;
mod segment;
mod session;
mod spelling;
mod spoken_ranking;
mod types;

pub mod keymap;

pub(crate) use decoder::{object_word, semantic_boundary};
pub use error::EngineError;
pub use key::{Key, KeyEvent, Modifiers};
pub use keymap::map_windows_virtual_key;
pub use lexicon::Lexicon;
pub use ranking::{
    is_han, short_suffix, CandidatePreference, RankingSnapshot, RecentWord, WordLink,
};
pub use ranking::{promote_order, ranking_indices};
pub use router::EngineRouter;
pub use session::{EngineSession, PinyinSession, DEFAULT_PAGE_SIZE};
pub use spelling::{single_spelling_edit, SpellingIndex};
pub use types::{
    Candidate, CompositionUpdate, LearningEvent, PromotionEvent, RankingCandidate, RankingOrder,
};

/// Persistent word events and dictionary rows share the same canonical form.
pub(crate) fn learnable_pair(pinyin: &str, text: &str) -> bool {
    let mut chars = text.chars();
    for (i, syllable) in pinyin.split('\'').enumerate() {
        if i >= 32
            || !(1..=6).contains(&syllable.len())
            || !syllable.bytes().all(|byte| byte.is_ascii_lowercase())
            || !chars.next().is_some_and(is_han)
        {
            return false;
        }
    }
    chars.next().is_none()
}

/// Automatic phrases have stricter storage rules than individual learned
/// words. Check before batching so a disallowed phrase cannot discard the
/// valid word and ranking evidence from the same selection.
pub(crate) fn learnable_auto_phrase(pinyin: &str, text: &str) -> bool {
    learnable_pair(pinyin, text)
        && text.chars().nth(1).is_some()
        && text.chars().all(|c| matches!(c, '\u{4e00}'..='\u{9fff}'))
        && pinyin.bytes().filter(|&b| b != b'\'').count() <= 128
        && pinyin
            .split('\'')
            .all(|s| s.bytes().any(|b| b"aeiouv".contains(&b)))
}

/// A bounded dictionary reconstruction for one full-pinyin typing mistake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellingCandidate {
    pub text: String,
    pub reading: String,
    pub edits: u8,
}
