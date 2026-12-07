//! Machine and human readable run reports.

use serde::Serialize;

use crate::metrics::SuiteMetrics;
use crate::runner::ScenarioOutcome;

#[derive(Serialize)]
struct ProbeView {
    gold: String,
    label: String,
    rank: Option<usize>,
    page: Option<usize>,
    top1: Option<String>,
    keystrokes: usize,
    gold_chars: usize,
    missing_ok: bool,
}

#[derive(Serialize)]
struct ScenarioView {
    id: String,
    suite: String,
    title: String,
    tags: Vec<String>,
    passed: bool,
    known_issue: Option<String>,
    keystrokes: usize,
    steps: usize,
    failures: Vec<String>,
    probes: Vec<ProbeView>,
}

#[derive(Serialize)]
struct ReportView<'a> {
    tool: &'a str,
    scenarios: Vec<ScenarioView>,
    suites: &'a [SuiteMetrics],
    problems: &'a [String],
}

pub fn json(outcomes: &[ScenarioOutcome], suites: &[SuiteMetrics], problems: &[String]) -> String {
    let view = ReportView {
        tool: "flower-sim",
        scenarios: outcomes
            .iter()
            .map(|outcome| ScenarioView {
                id: outcome.id.clone(),
                suite: outcome.suite.clone(),
                title: outcome.title.clone(),
                tags: outcome.tags.clone(),
                passed: outcome.passed(),
                known_issue: outcome.known_issue.clone(),
                keystrokes: outcome.keystrokes,
                steps: outcome.steps,
                failures: outcome.failures.clone(),
                probes: outcome
                    .probes
                    .iter()
                    .map(|probe| ProbeView {
                        gold: probe.gold.clone(),
                        label: probe.label.clone(),
                        rank: probe.rank,
                        page: probe.page,
                        top1: probe.top1.clone(),
                        keystrokes: probe.keystrokes,
                        gold_chars: probe.gold_chars,
                        missing_ok: probe.missing_ok,
                    })
                    .collect(),
            })
            .collect(),
        suites,
        problems,
    };
    serde_json::to_string_pretty(&view).unwrap_or_else(|error| format!("{{\"error\":\"{error}\"}}"))
}

pub fn markdown(
    outcomes: &[ScenarioOutcome],
    suites: &[SuiteMetrics],
    problems: &[String],
) -> String {
    let mut out = String::new();
    out.push_str("# Flower user-scenario report\n\n");
    out.push_str("| suite | scenarios | failed | probes | top1 | first page | mean rank | p95 rank | keys/char |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for suite in suites {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} |\n",
            suite.suite,
            suite.scenarios,
            suite.failed,
            suite.probes,
            suite.top1_rate,
            suite.first_page_rate,
            suite.mean_rank,
            suite.p95_rank,
            suite.mean_keystrokes_per_char
        ));
    }
    out.push('\n');
    if !problems.is_empty() {
        out.push_str("## Problems\n\n");
        for problem in problems {
            out.push_str(&format!("- {problem}\n"));
        }
        out.push('\n');
    }
    let failures: Vec<&ScenarioOutcome> = outcomes
        .iter()
        .filter(|outcome| outcome.has_failures() && outcome.known_issue.is_none())
        .collect();
    if failures.is_empty() {
        out.push_str("All scenarios passed.\n");
    } else {
        out.push_str("## Failing scenarios\n\n");
        for outcome in failures {
            out.push_str(&format!("### {}\n\n", outcome.id));
            if !outcome.title.is_empty() {
                out.push_str(&format!("{}\n\n", outcome.title));
            }
            for failure in &outcome.failures {
                out.push_str(&format!("- {failure}\n"));
            }
            out.push('\n');
        }
    }
    let known: Vec<&ScenarioOutcome> = outcomes
        .iter()
        .filter(|outcome| outcome.known_issue.is_some())
        .collect();
    if !known.is_empty() {
        out.push_str("## Known product limitations\n\n");
        for outcome in known {
            let reason = outcome.known_issue.clone().unwrap_or_default();
            out.push_str(&format!("### {} — {reason}\n\n", outcome.id));
            for failure in &outcome.failures {
                out.push_str(&format!("- {failure}\n"));
            }
            out.push('\n');
        }
    }
    out
}
