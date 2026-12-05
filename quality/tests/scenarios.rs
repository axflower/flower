//! Every scenario in `quality/corpora` must pass, must meet the UX
//! thresholds, and must not regress against the recorded baseline.

use flower_quality::{corpus, metrics, run_scenarios, summarize};

fn load() -> Vec<flower_quality::model::Scenario> {
    let corpus = corpus::load(&[corpus::default_corpus_dir()]).expect("corpora must load");
    assert!(
        !corpus.scenarios.is_empty(),
        "the scenario corpus must not be empty"
    );
    corpus.scenarios
}

#[test]
fn every_scenario_passes() {
    let scenarios = load();
    let scratch = flower_quality::scratch_root().join("cargo-test-scenarios");
    let outcomes = run_scenarios(&scenarios, &scratch);
    let failures: Vec<String> = outcomes
        .iter()
        .filter(|outcome| !outcome.passed())
        .flat_map(|outcome| {
            outcome
                .failures
                .iter()
                .map(move |failure| format!("{}: {failure}", outcome.id))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} scenario step(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn suites_meet_quality_thresholds() {
    let scenarios = load();
    let scratch = flower_quality::scratch_root().join("cargo-test-thresholds");
    let outcomes = run_scenarios(&scenarios, &scratch);
    let suites = summarize(&outcomes);
    let thresholds = flower_quality::load_thresholds(&flower_quality::default_thresholds_path())
        .expect("thresholds.json must load");
    let problems = thresholds.check(&suites);
    assert!(
        problems.is_empty(),
        "user experience thresholds violated:\n{}",
        problems.join("\n")
    );
}

#[test]
fn no_regression_against_baseline() {
    let path = flower_quality::default_baseline_path();
    if !path.exists() {
        // A fresh checkout without a recorded baseline still runs the suites.
        return;
    }
    let scenarios = load();
    let scratch = flower_quality::scratch_root().join("cargo-test-baseline");
    let outcomes = run_scenarios(&scenarios, &scratch);
    let suites = summarize(&outcomes);
    let baseline = flower_quality::load_baseline(&path).expect("baseline.json must load");
    let regressions = baseline.regressions(&suites);
    assert!(
        regressions.is_empty(),
        "user experience regressed against baseline:\n{}",
        regressions.join("\n")
    );
}

#[test]
fn baseline_matches_current_metrics_shape() {
    let path = flower_quality::default_baseline_path();
    if !path.exists() {
        return;
    }
    let baseline = flower_quality::load_baseline(&path).expect("baseline.json must load");
    for (suite, entry) in &baseline.suites {
        assert!(
            entry.top1_rate >= 0.0 && entry.top1_rate <= 1.0,
            "{suite} has an impossible top1 rate"
        );
        assert!(
            entry.first_page_rate >= 0.0 && entry.first_page_rate <= 1.0,
            "{suite} has an impossible first page rate"
        );
    }
    let _ = metrics::Baseline::default();
}
