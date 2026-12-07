//! UX metrics, quality thresholds, and baseline regression comparison.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::runner::ScenarioOutcome;

/// What a whole suite says about the user experience.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuiteMetrics {
    pub suite: String,
    pub scenarios: usize,
    pub passed: usize,
    pub failed: usize,
    pub known_issues: usize,
    pub probes: usize,
    pub gold_missing: usize,
    /// Share of intended words that are the very first candidate.
    pub top1_rate: f64,
    /// Share of intended words reachable without paging.
    pub first_page_rate: f64,
    pub mean_rank: f64,
    pub p95_rank: f64,
    /// Keystrokes spent per intended character, lower is better.
    pub mean_keystrokes_per_char: f64,
}

pub fn suite_metrics(suite: &str, outcomes: &[ScenarioOutcome]) -> SuiteMetrics {
    let mut probes = 0usize;
    let mut top1 = 0usize;
    let mut first_page = 0usize;
    let mut missing = 0usize;
    let mut ranks: Vec<usize> = Vec::new();
    let mut keystrokes = 0usize;
    let mut chars = 0usize;
    let mut passed = 0usize;
    let mut known_issues = 0usize;

    for outcome in outcomes {
        if outcome.passed() {
            passed += 1;
        }
        if outcome.known_issue.is_some() {
            known_issues += 1;
            // A documented limitation must not drag the experience metrics.
            continue;
        }
        for probe in &outcome.probes {
            if probe.missing_ok {
                // A probe on a deliberately wrong input is not a ranking
                // measurement of an intended word.
                continue;
            }
            probes += 1;
            keystrokes += probe.keystrokes;
            chars += probe.gold_chars;
            if probe.rank == Some(1) {
                top1 += 1;
            }
            if probe.page == Some(0) {
                first_page += 1;
            }
            match probe.rank {
                Some(rank) => ranks.push(rank),
                None => missing += 1,
            }
        }
    }

    ranks.sort_unstable();
    let mean_rank = if ranks.is_empty() {
        0.0
    } else {
        ranks.iter().sum::<usize>() as f64 / ranks.len() as f64
    };
    let p95_rank = if ranks.is_empty() {
        0.0
    } else {
        let index = ((ranks.len() as f64) * 0.95).ceil() as usize;
        ranks[index.saturating_sub(1).min(ranks.len() - 1)] as f64
    };

    SuiteMetrics {
        suite: suite.to_string(),
        scenarios: outcomes.len(),
        passed,
        failed: outcomes.len() - passed,
        known_issues,
        probes,
        gold_missing: missing,
        top1_rate: ratio(top1, probes),
        first_page_rate: ratio(first_page, probes),
        mean_rank: round(mean_rank),
        p95_rank: round(p95_rank),
        mean_keystrokes_per_char: round(if chars == 0 {
            0.0
        } else {
            keystrokes as f64 / chars as f64
        }),
    }
}

fn ratio(part: usize, total: usize) -> f64 {
    if total == 0 {
        1.0
    } else {
        round(part as f64 / total as f64)
    }
}

fn round(value: f64) -> f64 {
    (value * 10000.0).round() / 10000.0
}

/// Minimum acceptable experience for one suite.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub top1_rate_min: f64,
    pub first_page_rate_min: f64,
    pub mean_rank_max: f64,
    pub mean_keystrokes_per_char_max: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thresholds {
    pub default: Bounds,
    #[serde(default)]
    pub suites: BTreeMap<String, Bounds>,
}

impl Thresholds {
    pub fn bounds_for(&self, suite: &str) -> &Bounds {
        self.suites.get(suite).unwrap_or(&self.default)
    }

    pub fn check(&self, metrics: &[SuiteMetrics]) -> Vec<String> {
        let mut problems = Vec::new();
        for suite in metrics {
            let bounds = self.bounds_for(&suite.suite);
            if suite.probes == 0 {
                continue;
            }
            if suite.top1_rate < bounds.top1_rate_min {
                problems.push(format!(
                    "{}: top1_rate {} below minimum {}",
                    suite.suite, suite.top1_rate, bounds.top1_rate_min
                ));
            }
            if suite.first_page_rate < bounds.first_page_rate_min {
                problems.push(format!(
                    "{}: first_page_rate {} below minimum {}",
                    suite.suite, suite.first_page_rate, bounds.first_page_rate_min
                ));
            }
            if suite.mean_rank > bounds.mean_rank_max {
                problems.push(format!(
                    "{}: mean_rank {} above maximum {}",
                    suite.suite, suite.mean_rank, bounds.mean_rank_max
                ));
            }
            if suite.mean_keystrokes_per_char > bounds.mean_keystrokes_per_char_max {
                problems.push(format!(
                    "{}: mean_keystrokes_per_char {} above maximum {}",
                    suite.suite,
                    suite.mean_keystrokes_per_char,
                    bounds.mean_keystrokes_per_char_max
                ));
            }
            if suite.gold_missing > 0 {
                problems.push(format!(
                    "{}: {} intended words are not offered at all",
                    suite.suite, suite.gold_missing
                ));
            }
        }
        problems
    }
}

/// Recorded experience of the last accepted run, per suite.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    #[serde(default)]
    pub suites: BTreeMap<String, BaselineEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineEntry {
    pub top1_rate: f64,
    pub first_page_rate: f64,
    pub mean_rank: f64,
    pub mean_keystrokes_per_char: f64,
    pub failed: usize,
    #[serde(default)]
    pub gold_missing: usize,
}

impl BaselineEntry {
    pub fn from_metrics(metrics: &SuiteMetrics) -> Self {
        Self {
            top1_rate: metrics.top1_rate,
            first_page_rate: metrics.first_page_rate,
            mean_rank: metrics.mean_rank,
            mean_keystrokes_per_char: metrics.mean_keystrokes_per_char,
            failed: metrics.failed,
            gold_missing: metrics.gold_missing,
        }
    }
}

impl Baseline {
    pub fn from_metrics(metrics: &[SuiteMetrics]) -> Self {
        Self {
            suites: metrics
                .iter()
                .map(|suite| (suite.suite.clone(), BaselineEntry::from_metrics(suite)))
                .collect(),
        }
    }

    /// Any suite that got worse than the recorded experience.
    pub fn regressions(&self, current: &[SuiteMetrics]) -> Vec<String> {
        const RATE_TOLERANCE: f64 = 0.005;
        const RANK_TOLERANCE: f64 = 0.05;
        let mut problems = Vec::new();
        for suite in current {
            let Some(baseline) = self.suites.get(&suite.suite) else {
                continue;
            };
            if suite.failed > baseline.failed {
                problems.push(format!(
                    "{}: failing scenarios {} exceed baseline {}",
                    suite.suite, suite.failed, baseline.failed
                ));
            }
            if suite.gold_missing > baseline.gold_missing {
                problems.push(format!(
                    "{}: intended words that are not offered {} exceed baseline {}",
                    suite.suite, suite.gold_missing, baseline.gold_missing
                ));
            }
            if suite.top1_rate + RATE_TOLERANCE < baseline.top1_rate {
                problems.push(format!(
                    "{}: top1_rate {} regressed from {}",
                    suite.suite, suite.top1_rate, baseline.top1_rate
                ));
            }
            if suite.first_page_rate + RATE_TOLERANCE < baseline.first_page_rate {
                problems.push(format!(
                    "{}: first_page_rate {} regressed from {}",
                    suite.suite, suite.first_page_rate, baseline.first_page_rate
                ));
            }
            if suite.mean_rank > baseline.mean_rank + RANK_TOLERANCE {
                problems.push(format!(
                    "{}: mean_rank {} regressed from {}",
                    suite.suite, suite.mean_rank, baseline.mean_rank
                ));
            }
            if suite.mean_keystrokes_per_char > baseline.mean_keystrokes_per_char + RANK_TOLERANCE {
                problems.push(format!(
                    "{}: mean_keystrokes_per_char {} regressed from {}",
                    suite.suite, suite.mean_keystrokes_per_char, baseline.mean_keystrokes_per_char
                ));
            }
        }
        problems
    }
}
