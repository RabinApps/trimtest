/// Tiny glob matcher: `*` and `**` both match any run of characters (including `/`),
/// `?` matches one character. A pattern without `/` matches the file's basename.
pub fn matches(pattern: &str, path: &str) -> bool {
    let target = if pattern.contains('/') {
        path
    } else {
        path.rsplit('/').next().unwrap_or(path)
    };
    let pat: Vec<char> = pattern.replace("**", "*").chars().collect();
    let txt: Vec<char> = target.chars().collect();
    rec(&pat, &txt)
}

fn rec(p: &[char], t: &[char]) -> bool {
    match p.first() {
        None => t.is_empty(),
        Some('*') => (0..=t.len()).any(|i| rec(&p[1..], &t[i..])),
        Some('?') => !t.is_empty() && rec(&p[1..], &t[1..]),
        Some(c) => t.first() == Some(c) && rec(&p[1..], &t[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::matches;
    #[test]
    fn basics() {
        assert!(matches("*.lock", "a/b/yarn.lock"));
        assert!(matches("package.json", "web/package.json"));
        assert!(matches("api/src/**", "api/src/x/y.go"));
        assert!(!matches("api/src/**", "web/src/y.go"));
        assert!(!matches("package.json", "package.jsonc"));
    }
}
