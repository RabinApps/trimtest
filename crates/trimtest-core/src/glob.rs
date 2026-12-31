//! Glob matching for config patterns and adapter triggers.
//!
//! - A pattern without `/` matches the file's basename at any depth (`*.lock`, `package.json`).
//! - A pattern with `/` is anchored at the repo root (`api/src/**`, `.cargo/config.toml`).
//! - A trailing `/` means "this directory and everything below it, at any depth" (`vendor/`).
//! - `*` also crosses `/`; `**/` matches zero or more directories (`src/**/x` matches `src/x`).
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::cell::RefCell;
use std::collections::HashMap;

/// A matcher for one glob. `Glob::compile_matcher` panics on a pattern that is too large for a regex; a set reports it.
fn matcher(glob: &GlobBuilder) -> Result<GlobSet, globset::Error> {
    GlobSetBuilder::new().add(glob.build()?).build()
}

fn compile(pattern: &str) -> Result<(GlobSet, bool), String> {
    let (pat, basename) = if let Some(dir) = pattern.strip_suffix('/') {
        (format!("**/{}/**", dir.trim_start_matches("./")), false)
    } else if pattern.contains('/') {
        (pattern.trim_start_matches("./").to_string(), false)
    } else {
        (pattern.to_string(), true)
    };
    match matcher(GlobBuilder::new(&pat).literal_separator(false).backslash_escape(true)) {
        Ok(m) => Ok((m, basename)),
        // A message about a pattern of 100 KB does not need all of it, twice.
        Err(e) if pattern.len() > 1000 => Err(format!("invalid glob `{}...`: {}", pattern.chars().take(60).collect::<String>(), e.kind())),
        Err(e) => Err(format!("invalid glob `{pattern}`: {e}")),
    }
}

/// Check a pattern is valid. Config loading calls this so a bad pattern fails loudly; adapters that
/// build trigger globs from project files should call it too (or use [`matches_trigger`]).
pub fn validate(pattern: &str) -> Result<(), String> {
    compile(pattern).map(|_| ())
}

thread_local! {
    static CACHE: RefCell<HashMap<String, Option<(GlobSet, bool)>>> = RefCell::new(HashMap::new());
    static NOCASE: RefCell<HashMap<String, Option<(GlobSet, bool)>>> = RefCell::new(HashMap::new());
    static SEGMENTS: RefCell<HashMap<String, Option<GlobSet>>> = RefCell::new(HashMap::new());
}

/// Does `path` match `pattern`? A pattern that does not compile matches nothing. That is the safe
/// answer for exclusions and test discovery; for "force a full run" triggers it is NOT: use
/// [`matches_trigger`].
pub fn matches(pattern: &str, path: &str) -> bool {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let entry = c.entry(pattern.to_string()).or_insert_with(|| compile(pattern).ok());
        match entry {
            Some((m, basename)) => {
                if *basename {
                    m.is_match(path.rsplit('/').next().unwrap_or(path))
                } else {
                    m.is_match(path)
                }
            }
            None => false,
        }
    })
}

/// A glob that matches exactly the path `p`, whatever glob characters it holds.
pub fn escape(p: &str) -> String {
    p.chars().flat_map(|c| if "*?[]{}!\\".contains(c) { vec!['\\', c] } else { vec![c] }).collect()
}

/// Like [`matches`], but as JavaScript runners read globs: `*` stays inside one directory. For patterns whose
/// match means "leave this file out", where matching too much would skip a test.
pub fn matches_segments(pattern: &str, path: &str) -> bool {
    SEGMENTS.with(|c| {
        let mut c = c.borrow_mut();
        let entry = c.entry(pattern.to_string()).or_insert_with(|| matcher(GlobBuilder::new(pattern.trim_start_matches("./")).literal_separator(true).backslash_escape(true)).ok());
        entry.as_ref().is_some_and(|m| m.is_match(path))
    })
}

/// Does `pattern` match all of `name`, a project name such as `xcode@ios/Runner.xcodeproj`? Unlike [`matches`], a
/// pattern without `/` is not compared with the last path segment only: `web` must not match `jest@apps/web`, and
/// `xcode@*` must match a name with a `/` in it. A name also matches itself, whatever glob characters it holds.
pub fn matches_name(pattern: &str, name: &str) -> bool {
    pattern == name || matcher(GlobBuilder::new(pattern).literal_separator(false).backslash_escape(true)).is_ok_and(|m| m.is_match(name))
}

/// Like [`matches`] for patterns whose match means "run more tests" (full-run triggers): a pattern
/// that does not compile matches everything, so a typo can only cause extra runs, never skipped ones.
pub fn matches_trigger(pattern: &str, path: &str) -> bool {
    validate(pattern).is_err() || matches(pattern, path) || matches_ignoring_case(pattern, path)
}

/// Like [`matches`], but letters match whatever their case: `dockerfile` and `MAKEFILE` are the files a build
/// reads on a case-insensitive file system (macOS, Windows), so a trigger written for one spelling covers both.
pub fn matches_ignoring_case(pattern: &str, path: &str) -> bool {
    NOCASE.with(|c| {
        let mut c = c.borrow_mut();
        let entry = c.entry(pattern.to_string()).or_insert_with(|| {
            let (pat, basename) = if let Some(dir) = pattern.strip_suffix('/') {
                (format!("**/{}/**", dir.trim_start_matches("./")), false)
            } else if pattern.contains('/') {
                (pattern.trim_start_matches("./").to_string(), false)
            } else {
                (pattern.to_string(), true)
            };
            matcher(GlobBuilder::new(&pat).literal_separator(false).backslash_escape(true).case_insensitive(true)).ok().map(|m| (m, basename))
        });
        match entry {
            Some((m, true)) => m.is_match(path.rsplit('/').next().unwrap_or(path)),
            Some((m, false)) => m.is_match(path),
            None => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glob_too_large_to_compile_is_an_error_and_a_trigger_that_always_matches() {
        let huge = "?".repeat(200_000);
        let error = validate(&huge).unwrap_err();
        assert!(error.starts_with("invalid glob `???") && error.len() < 500, "{}", error.len());
        assert!(!matches(&huge, "a.rs") && !matches_segments(&huge, "a.rs") && !matches_name(&huge, "a.rs"));
        assert!(matches_trigger(&huge, "a.rs"));
    }

    #[test]
    fn repeated_segment_matches_compile_the_pattern_once() {
        let start = std::time::Instant::now();
        for _ in 0..100_000 {
            assert!(matches_segments("fixtures/**/*.{json,yaml}", "fixtures/a/b.json"));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn an_escaped_path_matches_itself_only() {
        for p in ["a/b[1].txt", "a/{x,y}.c", "a/st*r", "a/!b"] {
            assert!(matches(&escape(p), p), "{p}");
        }
        assert!(!matches(&escape("a/b[1].txt"), "a/b1.txt"));
    }

    #[test]
    fn basics() {
        assert!(matches("*.lock", "a/b/yarn.lock"));
        assert!(matches("package.json", "web/package.json"));
        assert!(matches("api/src/**", "api/src/x/y.go"));
        assert!(!matches("api/src/**", "web/src/y.go"));
        assert!(!matches("package.json", "web/package.jsonc"));
    }

    #[test]
    fn double_star_matches_zero_directories() {
        assert!(matches("src/**/x.py", "src/x.py"));
        assert!(matches("src/**/x.py", "src/a/b/x.py"));
        assert!(!matches("src/**/x.py", "other/src/x.py"));
    }

    #[test]
    fn trailing_slash_is_a_directory_at_any_depth() {
        assert!(matches("vendor/", "vendor/a.go"));
        assert!(matches("vendor/", "pkg/vendor/a/b.go"));
        assert!(!matches("vendor/", "vendored/a.go"));
    }

    #[test]
    fn a_name_is_matched_whole() {
        assert!(matches_name("xcode@*", "xcode@ios/Runner.xcodeproj"));
        assert!(matches_name("*@android", "ruby@android") && !matches_name("*@android", "ruby@android/app"));
        assert!(!matches_name("web", "jest@apps/web") && !matches_name("jest", "jest@web"));
        assert!(matches_name("jest@apps/[id]", "jest@apps/[id]"), "a name copied from `detect` matches itself");
    }

    #[test]
    fn anchored_patterns_stay_anchored() {
        assert!(matches(".cargo/config.toml", ".cargo/config.toml"));
        assert!(!matches("gen/**", "src/gen/x.go"));
    }

    #[test]
    fn invalid_patterns_are_reported() {
        assert!(validate("a/[b").is_err());
        assert!(validate("a/**").is_ok());
        assert!(!matches("a/[b", "a/b"));
    }

    #[test]
    fn invalid_trigger_patterns_match_everything() {
        assert!(matches_trigger("a/[b", "anything/at/all"));
        assert!(matches_trigger("api/**", "api/x.go"));
        assert!(!matches_trigger("api/**", "web/x.go"));
    }
}
