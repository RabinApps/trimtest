//! The `CTestTestfile.cmake` files CMake writes: which tests a build registers and what each one runs. They are read
//! directly because `ctest --show-only=json-v1` leaves out the command of a test whose program is not built yet, and
//! `select` runs before the build.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// One registered test.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Test {
    pub name: String,
    /// Program and arguments, as registered (paths are absolute).
    pub argv: Vec<String>,
    pub props: BTreeMap<String, Vec<String>>,
}

impl Test {
    pub fn prop(&self, name: &str) -> &[String] {
        self.props.get(name).map_or(&[], Vec::as_slice)
    }

    /// The `CMakeLists.txt` whose processing registered the test: the outermost frame of its backtrace.
    pub fn declared_in(&self) -> Option<&str> {
        // Triples of file, line and command, innermost first.
        self.prop("_BACKTRACE_TRIPLES").chunks(3).last().map(|t| t[0].as_str())
    }

    /// `gtest_discover_tests` and its kin register this stand-in until the program is built.
    pub fn stands_in_for(&self) -> Option<&str> {
        let target = self.name.strip_suffix("_NOT_BUILT")?;
        (self.argv.first() == Some(&self.name) || self.argv.is_empty()).then_some(target)
    }
}

/// Everything the test files under one build directory say.
#[derive(Default, Debug)]
pub struct Registered {
    pub tests: Vec<Test>,
    /// Text of the included files that list their tests only when CTest runs (`DISCOVERY_MODE PRE_TEST`). They name the
    /// program, so whoever knows the programs can tell which one it is.
    pub deferred: Vec<String>,
}

/// Read `build/CTestTestfile.cmake` and every file it leads to.
pub fn read(build: &Path) -> Registered {
    let mut out = Registered::default();
    let mut seen = BTreeSet::new();
    let mut names = HashMap::new();
    read_file(&build.join("CTestTestfile.cmake"), build, &mut out, &mut names, &mut seen);
    // The stand-in counts only while the real list is missing.
    let listed: BTreeSet<String> = seen.iter().filter_map(|p| p.file_name()?.to_str()?.strip_suffix("_tests.cmake").map(|n| n.split('[').next().unwrap_or(n).to_string())).collect();
    out.tests.retain(|t| t.stands_in_for().is_none_or(|n| !listed.contains(n)));
    out
}

fn read_file(file: &Path, dir: &Path, out: &mut Registered, names: &mut HashMap<String, Vec<usize>>, seen: &mut BTreeSet<PathBuf>) {
    if seen.contains(file) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(file) else { return };
    seen.insert(file.to_path_buf());
    for (name, args) in commands(&text) {
        // Conditions are not evaluated: a multi-configuration build lists each test once per configuration, and a test
        // that only some configuration has is still a test.
        match name.to_ascii_lowercase().as_str() {
            "add_test" if args.len() >= 2 => {
                let test = Test { name: args[0].clone(), argv: args[1..].to_vec(), props: BTreeMap::new() };
                let same = names.entry(test.name.clone()).or_default();
                if !same.iter().any(|&i| out.tests[i].argv == test.argv) {
                    same.push(out.tests.len());
                    out.tests.push(test);
                }
            }
            "set_tests_properties" => {
                let Some(at) = args.iter().position(|a| a == "PROPERTIES") else { continue };
                for &i in args[..at].iter().filter_map(|n| names.get(n)).flatten() {
                    for kv in args[at + 1..].chunks(2).filter(|kv| kv.len() == 2) {
                        out.tests[i].props.insert(kv[0].clone(), list(&kv[1]));
                    }
                }
            }
            "subdirs" => {
                for d in &args {
                    let sub = dir.join(d);
                    read_file(&sub.join("CTestTestfile.cmake"), &sub, out, names, seen);
                }
            }
            "include" if !args.is_empty() => {
                let path = dir.join(&args[0]);
                if let Ok(t) = std::fs::read_to_string(&path) {
                    if t.contains("discover_tests") {
                        out.deferred.push(t);
                    }
                }
                read_file(&path, dir, out, names, seen);
            }
            _ => {}
        }
    }
}

/// A CMake list: `a;b\;c` is `a` and `b;c`.
fn list(v: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&';') => out.last_mut().unwrap().push(chars.next().unwrap()),
            ';' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

/// The command invocations of a CMake script: name and arguments, with quoting undone. Variables are not expanded.
pub fn commands(text: &str) -> Vec<(String, Vec<String>)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'#' {
            i = skip_comment(text, i);
            continue;
        }
        if !(b[i].is_ascii_alphabetic() || b[i] == b'_') {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        let name = &text[start..i];
        let mut j = i;
        while j < b.len() && matches!(b[j], b' ' | b'\t') {
            j += 1;
        }
        if b.get(j) != Some(&b'(') {
            continue;
        }
        let (args, end) = arguments(text, j + 1);
        out.push((name.to_string(), args));
        i = end;
    }
    out
}

/// The length of the bracket opening (`[==[`) at `i`, if there is one.
fn bracket(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i) != Some(&b'[') {
        return None;
    }
    let mut j = i + 1;
    while b.get(j) == Some(&b'=') {
        j += 1;
    }
    (b.get(j) == Some(&b'[')).then_some(j + 1 - i)
}

/// The text between a bracket opening at `i` and its closing, and where that ends.
fn bracket_text(text: &str, i: usize, open: usize) -> (&str, usize) {
    let body = i + open;
    let close = format!("]{}]", "=".repeat(open - 2));
    match text[body..].find(&close) {
        Some(e) => (&text[body..body + e], body + e + close.len()),
        None => (&text[body..], text.len()),
    }
}

fn skip_comment(text: &str, i: usize) -> usize {
    match bracket(text.as_bytes(), i + 1) {
        Some(open) => bracket_text(text, i + 1, open).1,
        None => text[i..].find('\n').map_or(text.len(), |e| i + e),
    }
}

fn arguments(text: &str, mut i: usize) -> (Vec<String>, usize) {
    let b = text.as_bytes();
    let mut args = Vec::new();
    let mut depth = 1;
    while i < b.len() {
        match b[i] {
            b'#' => i = skip_comment(text, i),
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    break;
                }
            }
            c if c.is_ascii_whitespace() || c == b';' => i += 1,
            b'[' if bracket(b, i).is_some() => {
                let (t, end) = bracket_text(text, i, bracket(b, i).unwrap());
                // A newline right after the opening is not part of the text.
                args.push(t.strip_prefix('\n').unwrap_or(t).to_string());
                i = end;
            }
            q => {
                let quoted = q == b'"';
                let start = i + usize::from(quoted);
                let mut j = start;
                while j < b.len() {
                    match b[j] {
                        b'\\' => j += 1,
                        b'"' if quoted => break,
                        c if !quoted && (c.is_ascii_whitespace() || matches!(c, b'(' | b')' | b'#' | b'"')) => break,
                        _ => {}
                    }
                    j += 1;
                }
                let end = j.min(b.len());
                args.push(unescape(&text[start..end]));
                // An unquoted argument always takes at least one character, so the scan moves on.
                i = if quoted { end + 1 } else { end.max(i + 1) };
            }
        }
    }
    (args, i)
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            // `\;` keeps its backslash: `list` tells it from a separator.
            Some(';') => out.push_str("\\;"),
            Some('\n') | None => {}
            Some(c) => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_is_undone() {
        let c = commands("# x(\nadd_test([=[A.b/(1)]=] \"/b/a b\" \"--f=\\\"q\\\"\" [==[--g=]=]]==] plain)\nif(EXISTS \"x\")\nendif()\n");
        assert_eq!(c[0].0, "add_test");
        assert_eq!(c[0].1, ["A.b/(1)", "/b/a b", "--f=\"q\"", "--g=]=]", "plain"]);
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn truncated_text_ends() {
        for t in ["add_test(", "add_test(\"a", "add_test([=[a", "add_test(a \\", "#[[", "add_test(é"] {
            let _ = commands(t);
        }
    }

    #[test]
    fn properties_are_lists() {
        assert_eq!(list("A=1;B=2\\;3"), ["A=1", "B=2;3"]);
    }

    #[test]
    fn discovered_tests_replace_their_stand_in() {
        let d = tempfile::tempdir().unwrap();
        let w = |n: &str, t: &str| std::fs::write(d.path().join(n), t).unwrap();
        w("CTestTestfile.cmake", "include(\"gt[1]_include.cmake\")\nsubdirs(\"sub\")\n");
        w("gt[1]_include.cmake", "if(EXISTS \"gt[1]_tests.cmake\")\n include(\"gt[1]_tests.cmake\")\nelse()\n add_test(gt_NOT_BUILT gt_NOT_BUILT)\nendif()\n");
        std::fs::create_dir(d.path().join("sub")).unwrap();
        w("sub/CTestTestfile.cmake", "add_test(t \"/x\")\nset_tests_properties(t PROPERTIES  LABELS \"a;b\" _BACKTRACE_TRIPLES \"/f.cmake;4;add_test;/CMakeLists.txt;6;mk;/CMakeLists.txt;0;\")\n");
        let r = read(d.path());
        assert_eq!(r.tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["gt_NOT_BUILT", "t"]);
        assert_eq!(r.tests[0].stands_in_for(), Some("gt"));
        assert_eq!(r.tests[1].declared_in(), Some("/CMakeLists.txt"));
        assert_eq!(r.tests[1].prop("LABELS"), ["a", "b"]);
        w("gt[1]_tests.cmake", "add_test([=[S.a]=]  /b/gt [==[--gtest_filter=S.a]==])\n");
        assert_eq!(read(d.path()).tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["S.a", "t"]);
    }
}
