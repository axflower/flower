//! The harness must stay outside the product build and release package.

#[test]
fn harness_is_not_part_of_the_product_build() {
    let problems = flower_quality::guard::check();
    assert!(
        problems.is_empty(),
        "scenario harness leaked into the product:\n{}",
        problems.join("\n")
    );
}
