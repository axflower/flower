//! Scenario data model. One JSON object per line describes one simulated user
//! session: a profile, an optional personal-dictionary seed, and a list of
//! steps that either drive the input method or assert what the user sees.

use serde::{Deserialize, Serialize};

fn default_page_size() -> usize {
    7
}

fn enabled() -> bool {
    true
}

fn one() -> usize {
    1
}

/// How the simulated user has configured the input method.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default = "default_page_size")]
    pub page_size: usize,
    #[serde(default)]
    pub script: Script,
    #[serde(default)]
    pub lexicon: LexiconSource,
    /// Personal learning and adaptive ranking, as in the real settings page.
    #[serde(default = "enabled")]
    pub learning: bool,
    #[serde(default = "enabled")]
    pub adaptive_ranking: bool,
    /// A failed host edit must never persist personal evidence.
    #[serde(default = "enabled")]
    pub host_edit_succeeds: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            page_size: default_page_size(),
            script: Script::default(),
            lexicon: LexiconSource::default(),
            learning: true,
            adaptive_ranking: true,
            host_edit_succeeds: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Script {
    #[default]
    Simplified,
    Traditional,
}

impl From<Script> for flower::ChineseScript {
    fn from(value: Script) -> Self {
        match value {
            Script::Simplified => flower::ChineseScript::Simplified,
            Script::Traditional => flower::ChineseScript::Traditional,
        }
    }
}

/// Built-in dictionary by default; a private TSV keeps a scenario hermetic.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LexiconSource {
    #[default]
    Builtin,
    Tsv {
        data: String,
    },
    /// A generated dictionary with `count` distinct words for one reading,
    /// for exercising candidate-volume limits without a huge data file.
    Synthetic {
        reading: String,
        count: usize,
    },
}

/// Personal dictionary state before the session starts, as if the user had
/// been typing with this input method for months.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seed {
    #[serde(default)]
    pub entries: Vec<SeedEntry>,
    #[serde(default)]
    pub learned: Vec<SeedLearned>,
    #[serde(default)]
    pub auto_phrases: Vec<SeedAutoPhrase>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedEntry {
    pub pinyin: String,
    pub text: String,
    pub weight: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedLearned {
    pub pinyin: String,
    pub text: String,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedAutoPhrase {
    pub pinyin: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    pub suite: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Set when the scenario documents a known product limitation. Its
    /// assertions still run and are reported, but they do not fail the run
    /// and its probes stay out of the experience metrics.
    #[serde(default)]
    pub known_issue: Option<String>,
    #[serde(default)]
    pub profile: Profile,
    #[serde(default)]
    pub seed: Seed,
    pub steps: Vec<Step>,
}

/// One simulated user action or one assertion about what the user sees.
// The `expect` variant carries every optional assertion field so a scenario
// file stays flat and readable. Scenarios are parsed once per run, so the
// larger variant costs nothing worth restructuring for.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Step {
    /// Plain character keys, exactly as a user types Pinyin without modifiers.
    Type {
        text: String,
    },
    /// Character keys with Shift held, i.e. explicit uppercase or symbols.
    TypeShift {
        text: String,
    },
    /// One named key (`space`, `enter`, `esc`, `backspace`, `delete`, `left`,
    /// `right`, `up`, `down`, `pageup`, `pagedown`) or a single character,
    /// with optional modifiers.
    Key {
        name: String,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        control: bool,
        #[serde(default)]
        alt: bool,
    },
    /// Select the n-th candidate counting from one across all pages.
    Pick {
        n: usize,
    },
    /// Select a zero-based candidate on the page currently shown.
    PickOnPage {
        index: usize,
    },
    /// Select the first candidate with this text, searching every page.
    PickText {
        text: String,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        optional: bool,
    },
    /// `next` or `prev` candidate page.
    Page {
        direction: String,
    },
    /// Commit the original spelling without learning.
    Raw,
    /// Explicit session commit.
    Commit,
    /// Explicit cancel, as Escape does.
    Cancel,
    /// A scripted AI reply. `stale` simulates a reply for an older composition.
    Ai {
        corrected: String,
        #[serde(default)]
        reading: Option<String>,
        #[serde(default)]
        stale: bool,
        #[serde(default)]
        expect_applied: Option<bool>,
    },
    /// Rebuild the input session from the persisted dictionary, as an app
    /// restart or a new host window would.
    Restart,
    /// Toggle personal learning and adaptive ranking together.
    Learning {
        enabled: bool,
    },
    /// Switch between Chinese composition and English pass-through mode.
    Mode {
        value: String,
    },
    /// Restart keystroke accounting for the next probe.
    Mark,
    /// Replace the simulated host document, e.g. pre-existing text.
    HostText {
        text: String,
    },
    /// Append text to the simulated host document, as an application would.
    HostInsert {
        text: String,
    },
    /// Delete characters from the end of the simulated host document.
    HostBackspace {
        #[serde(default = "one")]
        count: usize,
    },
    Script {
        value: Script,
    },
    PageSize {
        value: usize,
    },
    /// Record UX metrics for `gold` without changing any state.
    Probe {
        gold: String,
        #[serde(default)]
        label: Option<String>,
        /// Override the character count used by the keystroke metric, for
        /// mixed input where the intended text is not only Chinese.
        #[serde(default)]
        chars: Option<usize>,
        /// Set when the probe deliberately measures a wrong input, so the
        /// intended word is not expected to be offered at all.
        #[serde(default)]
        missing_ok: bool,
    },
    /// Assert what the user sees right now. Every field is optional.
    Expect {
        #[serde(default)]
        doc: Option<String>,
        #[serde(default)]
        doc_ends_with: Option<String>,
        #[serde(default)]
        doc_contains: Option<String>,
        #[serde(default)]
        last_commit: Option<String>,
        #[serde(default)]
        last_handled: Option<bool>,
        #[serde(default)]
        cancelled: Option<bool>,
        #[serde(default)]
        preedit: Option<String>,
        #[serde(default)]
        pending: Option<String>,
        #[serde(default)]
        composing: Option<bool>,
        #[serde(default)]
        top1: Option<String>,
        #[serde(default)]
        candidates: Option<Vec<String>>,
        #[serde(default)]
        candidate_count: Option<usize>,
        #[serde(default)]
        contains: Option<String>,
        #[serde(default)]
        contains_anywhere: Option<String>,
        /// Target candidate for the rank and page assertions below.
        #[serde(default)]
        gold: Option<String>,
        #[serde(default)]
        gold_rank: Option<usize>,
        #[serde(default)]
        gold_rank_max: Option<usize>,
        #[serde(default)]
        gold_page: Option<usize>,
        #[serde(default)]
        page: Option<usize>,
        #[serde(default)]
        page_count: Option<usize>,
        #[serde(default)]
        highlighted: Option<String>,
        #[serde(default)]
        learning_events: Option<usize>,
        #[serde(default)]
        no_learning: Option<bool>,
        #[serde(default)]
        phrase_events: Option<usize>,
        #[serde(default)]
        promotions: Option<usize>,
        #[serde(default)]
        has_ai_candidate: Option<bool>,
        #[serde(default)]
        has_spelling_candidate: Option<bool>,
        #[serde(default)]
        has_completion_candidate: Option<bool>,
        #[serde(default)]
        ai_input: Option<bool>,
        #[serde(default)]
        learned_words: Option<usize>,
        /// True when the personal dictionary refused the last learning batch.
        #[serde(default)]
        dictionary_rejected: Option<bool>,
        /// Keys the session refused and handed to the application instead.
        #[serde(default)]
        rejected_keys: Option<usize>,
        #[serde(default)]
        last_error_contains: Option<String>,
        #[serde(default)]
        english: Option<bool>,
        /// The persisted personal dictionary contains a learned word.
        #[serde(default)]
        learned_contains: Option<String>,
        #[serde(default)]
        auto_phrases: Option<usize>,
        #[serde(default)]
        word_links: Option<usize>,
    },
}
