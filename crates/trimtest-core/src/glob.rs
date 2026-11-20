//! Glob matching for config patterns and adapter triggers.
//!
//! - A pattern without `/` matches the file's basename at any depth (`*.lock`, `package.json`).
//! - A pattern with `/` is anchored at the repo root (`api/src/**`, `.cargo/config.toml`).
//! - A trailing `/` means "this directory and everything below it, at any depth" (`vendor/`).
//! - `*` also crosses `/`; `**/` matches zero or more directories (`src/**/x` matches `src/x`).
use globset::{Glob, GlobBuilder, GlobMatcher};
use std::cell::RefCell;
use std::collections::HashMap;

fn compile(pattern: &str) -> Result<(GlobMatcher, bool), String> {
    let (pat, basename) = if let Some(dir) = pattern.strip_suffix('/') {
        (format!("**/{}/**", dir.trim_start_matches("./")), false)
    } else if pattern.contains('/') {
        (pattern.trim_start_matches("./").to_string(), false)
    } else {
        (pattern.to_string(), true)
    };
    let g: Glob = GlobBuilder::new(&pat).literal_separator(false).backslash_escape(true).build().map_err(|e| format!("invalid glob `{pattern}`: {e}"))?;
    Ok((g.compile_matcher(), basename))
}

/// Check a pattern is valid (used when loading config).
pub fn validate(pattern: &str) -> Result<(), String> {
    compile(pattern).map(|_| ())
}

thread_local! {
    static CACHE: RefCell<HashMap<String, Option<(GlobMatcher, bool)>>> = RefCell::new(HashMap::new());
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
