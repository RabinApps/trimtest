use trimtest_core::hash_str;

/// Fingerprint that ignores blank lines, leading/trailing whitespace and lines the
/// `is_comment` predicate flags. Used by languages without a tree-sitter grammar here.
pub fn fp_lines(src: &str, is_comment: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let t = line.trim();
        if t.is_empty() || is_comment(t) {
            continue;
        }
        out.push_str(t);
        out.push('\n');
    }
    hash_str(&out)
}

pub fn ext(rel: &str) -> &str {
    match rel.rsplit_once('.') {
        Some((_, e)) if !e.contains('/') => e,
        _ => "",
    }
}

pub fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

pub fn stem(rel: &str) -> &str {
    let n = file_name(rel);
    n.rsplit_once('.').map(|(s, _)| s).unwrap_or(n)
}

/// `relative_to_root` for command args.
pub fn rel_args(root: &str, tests: &[String]) -> Vec<String> {
    tests.iter().map(|t| trimtest_core::adapter::strip_root(root, t).to_string()).collect()
}
