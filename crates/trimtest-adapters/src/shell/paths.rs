//! Which paths end in a pattern.
//!
//! The scripts of a large repository ask this tens of thousands of times, and every time of every file. So the paths lie
//! in one text, which is searched for the longest fixed part of the pattern: most patterns have one that is nowhere.
use memchr::memmem;

/// Does a name or path match a pattern with `*`?
pub fn component(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = name.strip_prefix(first) else { return false };
    let Some(last) = parts.next_back() else { return rest.is_empty() };
    for p in parts {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Does `path` end in `comps`? A `*` can stand for more than one folder: what a variable holds is not known.
pub fn ends_in(path: &str, comps: &[String]) -> bool {
    if comps.iter().any(|c| c.contains('*')) {
        return ends_in_pattern(path, &comps.join("/"));
    }
    let mut names = path.rsplit('/');
    comps.iter().rev().all(|c| names.next() == Some(c))
}

/// The same for a pattern that has a `*`. Only the first folder that fits the start of the pattern counts: what follows a
/// later one follows this one too.
fn ends_in_pattern(path: &str, pattern: &str) -> bool {
    let first = pattern.split('*').next().unwrap_or("");
    let starts = std::iter::once(0).chain(memchr::memchr_iter(b'/', path.as_bytes()).map(|i| i + 1));
    starts.map(|i| &path[i..]).find(|p| p.starts_with(first)).is_some_and(|p| component(pattern, p))
}

/// The paths of a repository.
#[derive(Default)]
pub struct Paths {
    /// All of them in order, each with a NUL behind it.
    text: String,
    /// Where each begins, and the end of the text.
    starts: Vec<usize>,
}

impl Paths {
    pub fn new<'a>(files: impl Iterator<Item = &'a String>) -> Paths {
        let mut files: Vec<&String> = files.collect();
        files.sort();
        let (mut text, mut starts) = (String::new(), vec![0]);
        for f in files {
            text.push_str(f);
            text.push('\0');
            starts.push(text.len());
        }
        Paths { text, starts }
    }

    fn path(&self, n: usize) -> &str {
        &self.text[self.starts[n]..self.starts[n + 1] - 1]
    }

    /// Those that end in a pattern with a `*`, in order.
    pub fn ending_in(&self, pattern: &str) -> Vec<String> {
        let fixed = pattern.split('*').max_by_key(|p| p.len()).unwrap_or("");
        let find = memmem::Finder::new(fixed);
        let (mut out, mut at) = (Vec::new(), 0);
        while let Some(i) = self.text.as_bytes().get(at..).and_then(|t| find.find(t)) {
            let n = self.starts.partition_point(|s| *s <= at + i) - 1;
            if n + 1 == self.starts.len() {
                break;
            }
            if ends_in_pattern(self.path(n), pattern) {
                out.push(self.path(n).to_string());
            }
            at = self.starts[n + 1];
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a pattern means, without any shortcut.
    fn plainly(pattern: &str) -> regex::Regex {
        regex::Regex::new(&format!("(?s)^(?:.*/)?{}$", regex::escape(pattern).replace("\\*", ".*"))).unwrap()
    }

    fn comps(p: &str) -> Vec<String> {
        p.split('/').map(String::from).collect()
    }

    #[test]
    fn a_search_finds_what_each_path_says() {
        // Every path and pattern of up to six of these characters, so each way to overlap or repeat is there.
        let words = |chars: &[char], max: u32| -> Vec<String> {
            let n = chars.len();
            (1..=max).flat_map(|len| (0..n.pow(len)).map(move |i| (0..len).map(|d| chars[i / n.pow(d) % n]).collect::<String>())).collect()
        };
        let files = words(&['a', 'b', '/'], 6);
        let paths = Paths::new(files.iter());
        for pattern in words(&['a', '*', '/', 'b'], 4) {
            let plain = plainly(&pattern);
            let expect: Vec<&String> = files.iter().filter(|f| plain.is_match(f)).collect();
            assert_eq!(files.iter().filter(|f| ends_in(f, &comps(&pattern))).collect::<Vec<_>>(), expect, "{pattern}");
            if pattern.contains('*') {
                let mut sorted = expect.clone();
                sorted.sort();
                assert_eq!(paths.ending_in(&pattern).iter().collect::<Vec<_>>(), sorted, "{pattern}");
            }
        }
    }

    #[test]
    fn odd_patterns_find_no_more_than_they_should() {
        let files: Vec<String> = ["a/é b.sh", "a/b\nc.sh", "lib/x.sh"].map(String::from).into();
        let paths = Paths::new(files.iter());
        for (pattern, found) in [("*", 3), ("**", 3), ("é*", 1), ("*\n*", 1), ("*\0*", 0), ("*sh\0lib*", 0), ("*.sh", 3), ("a/*", 2), ("x*/", 0)] {
            assert_eq!(paths.ending_in(pattern).len(), found, "{pattern:?}");
        }
        assert!(Paths::new([].iter()).ending_in("*").is_empty());
    }
}
