//! Shared helpers for the integration tests. Include with `mod common;`.
//!
//! Tests that drive a real tool (jest, gradle, dart, psql, ...) skip themselves when the tool is missing, so a
//! contributor without the whole toolchain can still run the suite. CI, which does provision some of them, must
//! not let a broken install turn a test into a silent no-op: set `TRIMTEST_REQUIRE_TOOLS` to `all` or to a comma
//! list of tool names (`jest,python,maven`) and a missing tool fails the test instead.
#![allow(dead_code)]

/// True when `spec` (the value of `TRIMTEST_REQUIRE_TOOLS`) demands `tool`: `all`, or a comma-separated list
/// containing its name. Names are trimmed and compared case-insensitively; an empty spec requires nothing.
pub fn is_required(spec: &str, tool: &str) -> bool {
    spec.split(',').map(str::trim).filter(|s| !s.is_empty()).any(|s| s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case(tool))
}

/// Report that a test cannot run because `tool` is unavailable. Prints the reason and returns, so the caller
/// returns early, unless `TRIMTEST_REQUIRE_TOOLS` requires `tool`, in which case it panics.
pub fn skip_or_fail(tool: &str, reason: &str) {
    let spec = std::env::var("TRIMTEST_REQUIRE_TOOLS").unwrap_or_default();
    if is_required(&spec, tool) {
        panic!("TRIMTEST_REQUIRE_TOOLS requires `{tool}` but the test cannot run: {reason}");
    }
    eprintln!("skipping: {reason}");
}
