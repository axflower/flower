//! Out-of-tree user-scenario harness for Flower.
//!
//! This crate is deliberately outside the product workspace: nothing here is
//! compiled into `flower.dll`, the helper executables, or a release package.
//! It drives the public engine and user-dictionary APIs the same way the
//! Windows platform layer does, so a scenario reads like a user session rather
//! than a unit test.

pub mod corpus;
pub mod fuzz;
pub mod guard;
pub mod host;
pub mod metrics;
pub mod model;
pub mod perf;
pub mod report;
pub mod runner;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use metrics::SuiteMetrics;
use model::Scenario;
use runner::ScenarioOutcome;

/// Scratch root for simulated personal dictionaries. Never the real profile.
pub fn scratch_root() -> PathBuf {
    let configured = std::env::var("FLOWER_QUALITY_SCRATCH").ok();
    if let Some(path) = configured.map(PathBuf::from) {
        if path.is_absolute() {
            return path;
        }
    }
    std::env::temp_dir().join("flower-quality")
}

pub fn run_scenarios(scenarios: &[Scenario], scratch: &Path) -> Vec<ScenarioOutcome> {
    scenarios
        .iter()
        .map(|scenario| runner::run_scenario(scenario, scratch))
        .collect()
}

pub fn summarize(outcomes: &[ScenarioOutcome]) -> Vec<SuiteMetrics> {
    let mut grouped: BTreeMap<String, Vec<ScenarioOutcome>> = BTreeMap::new();
    for outcome in outcomes {
        grouped
            .entry(outcome.suite.clone())
            .or_default()
            .push(outcome.clone());
    }
    grouped
        .iter()
        .map(|(suite, outcomes)| metrics::suite_metrics(suite, outcomes))
        .collect()
}

pub fn load_thresholds(path: &Path) -> Result<metrics::Thresholds, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn load_baseline(path: &Path) -> Result<metrics::Baseline, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn default_thresholds_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("thresholds.json")
}

pub fn default_baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("baseline.json")
}
