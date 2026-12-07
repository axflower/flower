//! Keystroke latency. A correct candidate that arrives late is still a bad
//! experience, so the harness measures real per-key latency on the built-in
//! dictionary and fails when it exceeds a budget.

use std::path::Path;
use std::time::Instant;

use crate::host::{key_event, Host};
use crate::model::{Profile, Seed};

#[derive(Debug, Clone, Default)]
pub struct PerfReport {
    pub samples: usize,
    pub cold_first_key_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
}

pub const DEFAULT_BUDGET_MS: f64 = 25.0;
pub const DEFAULT_COLD_BUDGET_MS: f64 = 1500.0;

pub fn budget_ms() -> f64 {
    let configured = std::env::var("FLOWER_QUALITY_PERF_BUDGET_MS").ok();
    let parsed = configured.and_then(|value| value.parse::<f64>().ok());
    parsed.unwrap_or(DEFAULT_BUDGET_MS)
}

pub fn cold_budget_ms() -> f64 {
    let configured = std::env::var("FLOWER_QUALITY_COLD_BUDGET_MS").ok();
    let parsed = configured.and_then(|value| value.parse::<f64>().ok());
    parsed.unwrap_or(DEFAULT_COLD_BUDGET_MS)
}

/// Everyday phrases a user actually types, including long sentences.
const PHRASES: &[&str] = &[
    "nihao",
    "jintiantianqizhenhao",
    "wozaigongsijiabanshenme",
    "mingtianxiangwuyixiawuquyijian",
    "zhegeshuru_fa_de_zhunquedu_hen_gao",
    "qingwen_nin_shifou_keyi_bangwo_chakan_yixia_zhege_wenti",
    "wo_men_xia_wu_san_dian_kai_hui",
    "xiexie_ni_de_bangzhu",
];

pub fn run(iterations: usize, scratch: &Path) -> Result<PerfReport, String> {
    let mut host = Host::new(Profile::default(), &Seed::default(), &scratch.join("perf"))?;
    // The very first key of a fresh process pays for dictionary start-up. It
    // is reported separately because it is not a typing-latency regression.
    let cold = Instant::now();
    host.press(key_event("n", false, false, false)?)?;
    let cold_first_key_ms = cold.elapsed().as_secs_f64() * 1000.0;
    host.restart()?;

    let mut samples: Vec<f64> = Vec::new();
    for _ in 0..iterations.max(1) {
        host.restart()?;
        for phrase in PHRASES {
            for value in phrase.chars() {
                let event = key_event(&value.to_string(), false, false, false)?;
                let started = Instant::now();
                host.press(event)?;
                samples.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            let started = Instant::now();
            host.press(key_event("space", false, false, false)?)?;
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    samples.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let pick = |quantile: f64| -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let index = ((samples.len() as f64) * quantile).ceil() as usize;
        samples[index.saturating_sub(1).min(samples.len() - 1)]
    };
    Ok(PerfReport {
        samples: samples.len(),
        cold_first_key_ms: round(cold_first_key_ms),
        p50_ms: round(pick(0.50)),
        p95_ms: round(pick(0.95)),
        p99_ms: round(pick(0.99)),
        max_ms: round(samples.last().copied().unwrap_or(0.0)),
    })
}

fn round(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}
