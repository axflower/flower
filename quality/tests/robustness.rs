//! Random typing and keystroke latency budgets.

#[test]
fn random_typing_never_breaks_the_session() {
    let scratch = flower_quality::scratch_root().join("cargo-test-fuzz");
    let report = flower_quality::fuzz::run(40, 80, 0x5eed_1234_abcd, &scratch)
        .expect("fuzz harness must run");
    assert!(
        report.failures.is_empty(),
        "random typing found {} problem(s):\n{}",
        report.failures.len(),
        report.failures.join("\n")
    );
    assert_eq!(report.cases, 40);
}

#[test]
fn keystroke_latency_stays_within_budget() {
    let scratch = flower_quality::scratch_root().join("cargo-test-perf");
    let report = flower_quality::perf::run(1, &scratch).expect("perf harness must run");
    // A debug build is far slower than the shipped one; scale the budget so
    // the test still catches a pathological regression without failing on
    // unoptimized code. CI measures the real numbers with --release.
    let scale = if cfg!(debug_assertions) { 20.0 } else { 1.0 };
    let budget = flower_quality::perf::budget_ms() * scale;
    assert!(
        report.p99_ms <= budget,
        "p99 keystroke latency {} ms exceeds the {} ms budget",
        report.p99_ms,
        budget
    );
}
