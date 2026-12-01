//! Property tests for `trimtest_core::glob`.
//!
use proptest::prelude::*;
use trimtest_core::glob::{matches, matches_trigger, validate};

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// Arbitrary strings never panic, and an invalid pattern matches nothing.
    #[test]
    fn no_panics_and_invalid_matches_nothing(pat in any::<String>(), path in any::<String>()) {
        let ok = validate(&pat).is_ok();
        let m = matches(&pat, &path);
        if !ok {
            assert!(!m, "invalid pattern {pat:?} matched {path:?}");
        }
    }

    /// `matches_trigger` is a superset of `matches`, and an uncompilable pattern matches everything.
    #[test]
    fn trigger_is_superset(pat in any::<String>(), path in any::<String>()) {
        if matches(&pat, &path) {
            assert!(matches_trigger(&pat, &path));
        }
        if validate(&pat).is_err() {
            assert!(matches_trigger(&pat, &path));
        } else {
            assert_eq!(matches_trigger(&pat, &path), matches(&pat, &path));
        }
    }

    #[test]
    fn trigger_superset_metachars(pat in "[a-z*?\\[\\]{},!/.\\\\ -]{0,12}", path in "[a-z/. -]{0,16}") {
        if matches(&pat, &path) || validate(&pat).is_err() {
            assert!(matches_trigger(&pat, &path));
        }
    }

    /// Pattern-ish alphabet: lots of metacharacters, so the compile path is exercised.
    #[test]
    fn metachar_soup_never_panics(pat in "[a-z*?\\[\\]{},!/.\\\\ -]{0,12}", path in "[a-z/. -]{0,16}") {
        let _ = validate(&pat);
        let _ = matches(&pat, &path);
    }

    /// A pattern without `/` looks only at the basename.
    #[test]
    fn basename_pattern_ignores_directories(pat in "[a-z*?.]{1,6}", dirs in "([a-z]{1,3}/){0,3}", name in "[a-z.]{1,6}") {
        let full = format!("{dirs}{name}");
        prop_assert_eq!(matches(&pat, &full), matches(&pat, &name));
    }

    /// A literal path pattern with a `/` matches itself; `lit/**` and `lit/` match everything below it.
    #[test]
    fn literal_and_double_star(segs in proptest::collection::vec("[a-z0-9_ é日-]{1,5}", 1..4), rest in proptest::collection::vec("[a-z]{1,4}", 1..3)) {
        let lit = segs.join("/");
        if lit.contains('/') {
            assert!(matches(&lit, &lit));
        }
        let under = format!("{lit}/{}", rest.join("/"));
        assert!(matches(&format!("{lit}/**"), &under), "{lit}/** vs {under}");
        assert!(matches(&format!("{lit}/"), &under));
        assert!(matches(&format!("{lit}/"), &format!("x/{under}")));
    }

    /// Anchored patterns (with `/`) do not match behind an extra leading directory.
    #[test]
    fn anchored_stays_anchored(a in "[a-z]{1,4}", b in "[a-z]{1,4}", pre in "[a-z]{1,4}") {
        prop_assume!(pre != a);
        let pat = format!("{a}/{b}");
        assert!(!matches(&pat, &format!("{pre}/{a}/{b}")));
    }

    /// The thread-local cache never changes an answer.
    #[test]
    fn deterministic(pat in "[a-z*?/.]{0,8}", path in "[a-z/.]{0,12}") {
        prop_assert_eq!(matches(&pat, &path), matches(&pat, &path));
    }
}

/// Backslash is an escape in patterns, not a separator.
#[test]
fn backslash_is_not_a_separator() {
    assert!(!matches("a/b\\c", "a/b/c"));
}
