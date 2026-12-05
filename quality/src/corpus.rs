//! Scenario corpus loading with strict key checking, so a typo in a scenario
//! file fails loudly instead of silently dropping an assertion.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::Scenario;

#[derive(Debug, Default)]
pub struct Corpus {
    pub scenarios: Vec<Scenario>,
    pub sources: Vec<String>,
}

pub fn default_corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("corpora")
}

pub fn load(paths: &[PathBuf]) -> Result<Corpus, String> {
    let mut files = Vec::new();
    for path in paths {
        collect_files(path, &mut files)?;
    }
    files.sort();
    if files.is_empty() {
        return Err("no scenario files found".to_string());
    }

    let mut corpus = Corpus::default();
    let mut seen = BTreeSet::new();
    for file in files {
        let text = std::fs::read_to_string(&file)
            .map_err(|error| format!("read {}: {error}", file.display()))?;
        let source = file.display().to_string();
        for (number, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                continue;
            }
            let scenario =
                parse_line(trimmed).map_err(|error| format!("{source}:{}: {error}", number + 1))?;
            if !seen.insert(scenario.id.clone()) {
                return Err(format!(
                    "{source}:{}: duplicate scenario id {}",
                    number + 1,
                    scenario.id
                ));
            }
            corpus.scenarios.push(scenario);
        }
        corpus.sources.push(source);
    }
    Ok(corpus)
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("corpus path {}: {error}", path.display()))?;
    if metadata.is_dir() {
        let entries = std::fs::read_dir(path)
            .map_err(|error| format!("corpus dir {}: {error}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("corpus dir {}: {error}", path.display()))?;
            collect_files(&entry.path(), files)?;
        }
    } else {
        files.push(path.to_path_buf());
    }
    Ok(())
}

pub fn parse_line(line: &str) -> Result<Scenario, String> {
    let value: Value = serde_json::from_str(line).map_err(|error| format!("json: {error}"))?;
    validate(&value)?;
    serde_json::from_value(value).map_err(|error| format!("schema: {error}"))
}

fn validate(value: &Value) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "a scenario must be a JSON object".to_string())?;
    check_keys(
        "scenario",
        object,
        &[
            "id",
            "suite",
            "title",
            "tags",
            "known_issue",
            "profile",
            "seed",
            "steps",
        ],
    )?;
    if let Some(profile) = object.get("profile") {
        let profile = profile
            .as_object()
            .ok_or_else(|| "profile must be an object".to_string())?;
        check_keys(
            "profile",
            profile,
            &[
                "page_size",
                "script",
                "lexicon",
                "learning",
                "adaptive_ranking",
                "host_edit_succeeds",
            ],
        )?;
        if let Some(lexicon) = profile.get("lexicon") {
            let lexicon = lexicon
                .as_object()
                .ok_or_else(|| "lexicon must be an object".to_string())?;
            check_keys("lexicon", lexicon, &["kind", "data", "reading", "count"])?;
        }
    }
    if let Some(seed) = object.get("seed") {
        let seed = seed
            .as_object()
            .ok_or_else(|| "seed must be an object".to_string())?;
        check_keys("seed", seed, &["entries", "learned", "auto_phrases"])?;
    }
    let steps = object
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| "steps must be an array".to_string())?;
    for (index, step) in steps.iter().enumerate() {
        let step = step
            .as_object()
            .ok_or_else(|| format!("step {} must be an object", index + 1))?;
        let op = step
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("step {} needs an op", index + 1))?;
        let allowed = allowed_step_keys(op)
            .ok_or_else(|| format!("step {} has unknown op {op:?}", index + 1))?;
        check_keys(&format!("step {} ({op})", index + 1), step, allowed)?;
    }
    Ok(())
}

fn check_keys(
    what: &str,
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), String> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{what} has unknown field {key:?}"));
        }
    }
    Ok(())
}

fn allowed_step_keys(op: &str) -> Option<&'static [&'static str]> {
    Some(match op {
        "type" => &["op", "text"],
        "type_shift" => &["op", "text"],
        "key" => &["op", "name", "shift", "control", "alt"],
        "pick" => &["op", "n"],
        "pick_on_page" => &["op", "index"],
        "pick_text" => &["op", "text", "kind", "optional"],
        "page" => &["op", "direction"],
        "raw" => &["op"],
        "commit" => &["op"],
        "cancel" => &["op"],
        "ai" => &["op", "corrected", "reading", "stale", "expect_applied"],
        "restart" => &["op"],
        "learning" => &["op", "enabled"],
        "mode" => &["op", "value"],
        "mark" => &["op"],
        "host_text" => &["op", "text"],
        "host_insert" => &["op", "text"],
        "host_backspace" => &["op", "count"],
        "script" => &["op", "value"],
        "page_size" => &["op", "value"],
        "probe" => &["op", "gold", "label", "chars", "missing_ok"],
        "expect" => &[
            "op",
            "doc",
            "doc_ends_with",
            "doc_contains",
            "last_commit",
            "last_handled",
            "cancelled",
            "preedit",
            "pending",
            "composing",
            "top1",
            "candidates",
            "candidate_count",
            "contains",
            "contains_anywhere",
            "gold",
            "gold_rank",
            "gold_rank_max",
            "gold_page",
            "page",
            "page_count",
            "highlighted",
            "learning_events",
            "no_learning",
            "phrase_events",
            "promotions",
            "has_ai_candidate",
            "has_spelling_candidate",
            "has_completion_candidate",
            "ai_input",
            "learned_words",
            "dictionary_rejected",
            "rejected_keys",
            "last_error_contains",
            "english",
            "learned_contains",
            "auto_phrases",
            "word_links",
        ],
        _ => return None,
    })
}
