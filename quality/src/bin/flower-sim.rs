//! Command line entry point for the out-of-tree scenario harness.

use std::path::PathBuf;
use std::process::ExitCode;

use flower_quality::model::Scenario;
use flower_quality::{corpus, fuzz, guard, metrics, perf, report, run_scenarios, summarize};

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(arguments) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("flower-sim: {error}");
            ExitCode::from(2)
        }
    }
}

fn run(arguments: Vec<String>) -> Result<ExitCode, String> {
    let command = arguments
        .first()
        .cloned()
        .unwrap_or_else(|| "run".to_string());
    let rest = &arguments[arguments.len().min(1)..];
    let options = parse_options(rest)?;

    match command.as_str() {
        "run" => command_run(&options),
        "list" => command_list(&options),
        "guard" => command_guard(),
        "fuzz" => command_fuzz(&options),
        "perf" => command_perf(&options),
        "all" => {
            let mut code = command_run(&options)?;
            if code != ExitCode::SUCCESS {
                return Ok(code);
            }
            code = command_guard()?;
            if code != ExitCode::SUCCESS {
                return Ok(code);
            }
            code = command_fuzz(&options)?;
            if code != ExitCode::SUCCESS {
                return Ok(code);
            }
            command_perf(&options)
        }
        other => Err(format!(
            "unknown command {other:?}; expected run, list, guard, fuzz, perf, or all"
        )),
    }
}

fn parse_options(arguments: &[String]) -> Result<Vec<(String, Option<String>)>, String> {
    let mut options = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        let Some(name) = argument.strip_prefix("--") else {
            return Err(format!("unexpected argument {argument:?}"));
        };
        index += 1;
        let takes_value = !matches!(
            name,
            "update-baseline" | "no-thresholds" | "no-baseline" | "quiet" | "help"
        );
        if takes_value {
            let Some(value) = arguments.get(index) else {
                return Err(format!("--{name} needs a value"));
            };
            index += 1;
            options.push((name.to_string(), Some(value.clone())));
        } else {
            options.push((name.to_string(), None));
        }
    }
    Ok(options)
}

fn values(options: &[(String, Option<String>)], name: &str) -> Vec<String> {
    options
        .iter()
        .filter(|(key, _)| key == name)
        .filter_map(|(_, value)| value.clone())
        .collect()
}

fn value(options: &[(String, Option<String>)], name: &str) -> Option<String> {
    values(options, name).into_iter().next()
}

fn flag(options: &[(String, Option<String>)], name: &str) -> bool {
    options.iter().any(|(key, _)| key == name)
}

fn number(options: &[(String, Option<String>)], name: &str, fallback: usize) -> usize {
    value(options, name)
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(fallback)
}

fn corpus_paths(options: &[(String, Option<String>)]) -> Vec<PathBuf> {
    let given = values(options, "corpus");
    if given.is_empty() {
        return vec![corpus::default_corpus_dir()];
    }
    given.into_iter().map(PathBuf::from).collect()
}

fn select(corpus: corpus::Corpus, options: &[(String, Option<String>)]) -> Vec<Scenario> {
    let suites = values(options, "suite");
    let tags = values(options, "tag");
    let ids = values(options, "id");
    corpus
        .scenarios
        .into_iter()
        .filter(|scenario| suites.is_empty() || suites.contains(&scenario.suite))
        .filter(|scenario| tags.is_empty() || tags.iter().all(|tag| scenario.tags.contains(tag)))
        .filter(|scenario| ids.is_empty() || ids.iter().any(|id| scenario.id.contains(id.as_str())))
        .collect()
}

fn command_list(options: &[(String, Option<String>)]) -> Result<ExitCode, String> {
    let corpus = corpus::load(&corpus_paths(options))?;
    for scenario in select(corpus, options) {
        println!("{}\t{}\t{}", scenario.suite, scenario.id, scenario.title);
    }
    Ok(ExitCode::SUCCESS)
}

fn command_run(options: &[(String, Option<String>)]) -> Result<ExitCode, String> {
    let corpus = corpus::load(&corpus_paths(options))?;
    let scenarios = select(corpus, options);
    if scenarios.is_empty() {
        return Err("no scenarios matched the given filters".to_string());
    }
    let scratch = flower_quality::scratch_root();
    let outcomes = run_scenarios(&scenarios, &scratch);
    let suites = summarize(&outcomes);

    let mut problems = Vec::new();
    for outcome in &outcomes {
        if outcome.known_issue.is_some() {
            // Documented product limitations are reported, never fatal.
            continue;
        }
        for failure in &outcome.failures {
            problems.push(format!("{}: {failure}", outcome.id));
        }
    }

    if !flag(options, "no-thresholds") {
        let path = value(options, "thresholds")
            .map(PathBuf::from)
            .unwrap_or_else(flower_quality::default_thresholds_path);
        let thresholds = flower_quality::load_thresholds(&path)?;
        problems.extend(thresholds.check(&suites));
    }

    let baseline_path = value(options, "baseline")
        .map(PathBuf::from)
        .unwrap_or_else(flower_quality::default_baseline_path);
    if flag(options, "update-baseline") {
        let baseline = metrics::Baseline::from_metrics(&suites);
        let text = serde_json::to_string_pretty(&baseline)
            .map_err(|error| format!("baseline: {error}"))?;
        std::fs::write(&baseline_path, text)
            .map_err(|error| format!("write {}: {error}", baseline_path.display()))?;
        println!("baseline updated: {}", baseline_path.display());
    } else if !flag(options, "no-baseline") && baseline_path.exists() {
        let baseline = flower_quality::load_baseline(&baseline_path)?;
        problems.extend(baseline.regressions(&suites));
    }

    if let Some(path) = value(options, "json") {
        std::fs::write(&path, report::json(&outcomes, &suites, &problems))
            .map_err(|error| format!("write {path}: {error}"))?;
    }
    if let Some(path) = value(options, "md") {
        std::fs::write(&path, report::markdown(&outcomes, &suites, &problems))
            .map_err(|error| format!("write {path}: {error}"))?;
    }

    if !flag(options, "quiet") {
        println!("{}", report::markdown(&outcomes, &suites, &problems));
    }

    if problems.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn command_guard() -> Result<ExitCode, String> {
    let problems = guard::check();
    if problems.is_empty() {
        println!("isolation guard: the scenario harness is outside the product build");
        return Ok(ExitCode::SUCCESS);
    }
    for problem in &problems {
        println!("isolation guard: {problem}");
    }
    Ok(ExitCode::from(1))
}

fn command_fuzz(options: &[(String, Option<String>)]) -> Result<ExitCode, String> {
    let cases = number(options, "cases", 200);
    let keys = number(options, "keys", 120);
    let seed = value(options, "seed")
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(0x5eed_1234_abcd);
    let scratch = flower_quality::scratch_root().join("fuzz");
    let report = fuzz::run(cases, keys, seed, &scratch)?;
    println!(
        "fuzz: {} cases, {} keys, {} failures, {} rejected learning batches",
        report.cases,
        report.keys,
        report.failures.len(),
        report.rejected_learning
    );
    for failure in report.failures.iter().take(20) {
        println!("fuzz: {failure}");
    }
    for example in &report.rejected_examples {
        println!("fuzz: rejected learning batch: {example}");
    }
    if report.failures.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn command_perf(options: &[(String, Option<String>)]) -> Result<ExitCode, String> {
    let iterations = number(options, "iterations", 3);
    let scratch = flower_quality::scratch_root().join("perf");
    let report = perf::run(iterations, &scratch)?;
    let budget = value(options, "budget-ms")
        .and_then(|raw| raw.parse::<f64>().ok())
        .unwrap_or_else(perf::budget_ms);
    let cold_budget = value(options, "cold-budget-ms")
        .and_then(|raw| raw.parse::<f64>().ok())
        .unwrap_or_else(perf::cold_budget_ms);
    println!(
        "perf: {} keystrokes, p50 {} ms, p95 {} ms, p99 {} ms, max {} ms, budget {} ms",
        report.samples, report.p50_ms, report.p95_ms, report.p99_ms, report.max_ms, budget
    );
    println!(
        "perf: cold first key {} ms, budget {} ms",
        report.cold_first_key_ms, cold_budget
    );
    if cfg!(debug_assertions) {
        println!("perf: measured in a debug build; use --release for meaningful numbers");
    }
    if report.p99_ms <= budget && report.cold_first_key_ms <= cold_budget {
        Ok(ExitCode::SUCCESS)
    } else {
        println!("perf: latency exceeds the budget");
        Ok(ExitCode::from(1))
    }
}
