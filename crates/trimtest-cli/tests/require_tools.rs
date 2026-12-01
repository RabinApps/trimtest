//! The `TRIMTEST_REQUIRE_TOOLS` parser, tested from explicit strings so no test touches the process environment.
mod common;
use common::is_required;

#[test]
fn unset_or_empty_requires_nothing() {
    assert!(!is_required("", "jest"));
    assert!(!is_required("  ,, ", "jest"));
}

#[test]
fn all_requires_every_tool() {
    assert!(is_required("all", "jest"));
    assert!(is_required(" ALL ", "pgprove"));
}

#[test]
fn a_list_requires_only_the_names_in_it() {
    let spec = "jest, Python ,maven";
    assert!(is_required(spec, "jest"));
    assert!(is_required(spec, "python"));
    assert!(is_required(spec, "maven"));
    assert!(!is_required(spec, "gradle"));
    assert!(!is_required(spec, "jes"), "names match whole, not by prefix");
}
