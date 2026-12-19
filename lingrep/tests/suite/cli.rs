//! Snapshot tests for the `ling` CLI surface.

#[cfg(feature = "web")]
#[test]
fn cli_snapshots() {
    trycmd::TestCases::new().case("tests/cli/*.trycmd");
}
