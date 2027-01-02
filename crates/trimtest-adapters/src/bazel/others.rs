//! Which projects of other runners a BUILD or `.bzl` file can matter to.
//!
//! Hardly any: only Bazel reads these files as such. But a CMake project can take its list of sources from a `.bzl` file, and
//! a test can start Bazel. Both show in the files of that project, so those are searched for it. A path that is put
//! together in another way is not seen, as with any other file that a program opens.
use super::is_code;
use crate::util::{ext, file_name, re};
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use trimtest_core::select::{in_parallel, is_doc_noise};
use trimtest_core::Adapter;

/// Generated code and data. A project reads no build file through these.
const MAX_SIZE: u64 = 2_000_000;

/// What the files of one project say about Bazel.
#[derive(Debug, Default)]
pub struct Mentions {
    starts_bazel: bool,
    /// Lines with the name of a build file in them.
    lines: Vec<String>,
    /// Paths with `..` in them, as paths in the repository.
    above: BTreeSet<String>,
}

fn starts_bazel(line: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"(?i)\bbazel(isk|w)?(\.exe)?(["'`]\s*([,)\]]|$)|["'`,\s]+(-\S+\s+)*["'`]?(build|run|test|query|cquery|aquery|coverage|info)\b)"#).is_match(line)
}

fn is_comment(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with("//") || l.starts_with("* ") || l.starts_with('#') && !l.starts_with("#!") && !l.starts_with("#[")
}

impl Mentions {
    /// `files` are all files of the repository.
    pub fn load(repo: &Path, files: &BTreeSet<String>, other: &dyn Adapter) -> Mentions {
        let own: Vec<&String> = files.iter().filter(|f| under_root(other.root(), f) && !is_doc_noise(f) && !matches!(ext(f), "md" | "markdown" | "rst") && !super::reads_as_build_file(f)).collect();
        let texts: Vec<(&String, String)> = in_parallel(&own, |f| {
            let path = repo.join(f);
            let small = path.metadata().is_ok_and(|m| m.len() <= MAX_SIZE);
            (*f, if small { std::fs::read_to_string(path).unwrap_or_default() } else { String::new() })
        })
        .into_iter()
        .collect();
        let found = in_parallel(&texts, |(f, text)| {
            let mut out = Mentions::default();
            for line in text.lines().filter(|l| !is_comment(l)) {
                out.starts_bazel |= starts_bazel(line);
                if ["BUILD", ".bzl"].iter().any(|n| line.contains(n)) {
                    out.lines.push(line.to_string());
                }
                out.above.extend(above(line).flat_map(|p| [parent(f), other.root()].map(|d| normalize(&join(d, p)))).flatten());
            }
            out
        });
        // A script in another language counts when something of the project names it.
        let (mut scripts, mut counted): (Vec<usize>, Vec<usize>) = (0..texts.len()).partition(|i| is_code(texts[*i].0) && !other.owns(texts[*i].0));
        let mut starts = counted.iter().any(|i| found[*i].starts_bazel);
        scripts.retain(|i| found[*i].starts_bazel || texts[*i].1.contains(".sh") || texts[*i].1.contains(".py"));
        while !starts && !counted.is_empty() {
            let named = |i: &usize| counted.iter().any(|c| texts[*c].1.contains(file_name(texts[*i].0)));
            let (new, rest): (Vec<usize>, Vec<usize>) = scripts.iter().partition(|i| named(i));
            starts = new.iter().any(|i| found[*i].starts_bazel);
            (counted, scripts) = (new, rest);
        }
        let mut out = Mentions { starts_bazel: starts, ..Mentions::default() };
        for f in found {
            out.lines.extend(f.lines);
            out.above.extend(f.above);
        }
        out
    }

    /// Can a change of the build file `rel` change what the project at `root` does?
    pub fn reach(&self, root: &str, rel: &str) -> bool {
        // `../shared` leads to one folder. What lies above the project itself, such as `../..`, would be everything.
        let folder = |d: &String| under_root(d, rel) && !under_root(d, root);
        self.starts_bazel || self.lines.iter().any(|l| names(l, rel)) || self.above.iter().any(folder)
    }
}

/// The paths in a line that start with `..`.
fn above(line: &str) -> impl Iterator<Item = &str> {
    static R: OnceLock<Regex> = OnceLock::new();
    line.contains("../").then(|| re(&R, r"(?:\.\./)+[\w./@+-]*").find_iter(line)).into_iter().flatten().map(|m| m.as_str().trim_end_matches('/'))
}

/// Does a line name the file `rel`, as far as it says which one it means?
fn names(line: &str, rel: &str) -> bool {
    let name = file_name(rel);
    let bzl = name.ends_with(".bzl");
    if bzl && ["*.bzl", "\".bzl", "'.bzl", "`.bzl", "}.bzl", ").bzl"].iter().any(|p| line.contains(p)) {
        return true;
    }
    let in_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    line.match_indices(name).any(|(i, _)| {
        let (before, after) = (&line[..i], &line[i + name.len()..]);
        if after.starts_with(in_name) {
            return false;
        }
        match before.strip_suffix('/') {
            // As far as it is written out: a variable, `..` or a wildcard can be any folder.
            Some(mut b) => {
                let mut folders = parent(rel).rsplit('/');
                loop {
                    let start = b.rfind(|c| !in_name(c)).map_or(0, |j| j + b[j..].chars().next().map_or(1, char::len_utf8));
                    let last = &b[start..];
                    if last.is_empty() || last.starts_with('.') || b[..start].ends_with('$') {
                        return true;
                    }
                    match folders.next() {
                        Some(f) if f == last => {}
                        f => return f.is_none_or(str::is_empty),
                    }
                    match b[..start].strip_suffix('/') {
                        Some(rest) => b = rest,
                        None => return true,
                    }
                }
            }
            None if bzl => !before.ends_with(in_name),
            None => before.ends_with(['"', '\'', '`']),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_names_a_build_file() {
        for l in ["file(STRINGS ../lib/vars.bzl X)", "open('vars.bzl')", "${ROOT}/vars.bzl", "$ROOT/vars.bzl", "glob(\"**/*.bzl\")", "name + \".bzl\"", "//lib:vars.bzl"] {
            assert!(names(l, "a/lib/vars.bzl"), "{l}");
        }
        for l in ["other/vars.bzl", "myvars.bzl", "vars.bzl.txt", "defs.bzl"] {
            assert!(!names(l, "a/lib/vars.bzl"), "{l}");
        }
        for l in ["\"../a/BUILD\"", "join(root, 'a', 'BUILD')", "**/BUILD", "{dir}/BUILD", "\"/work/x/a/BUILD\"", "$D/a/BUILD", "$D/BUILD"] {
            assert!(names(l, "x/a/BUILD"), "{l}");
        }
        for l in ["BUILD=1", "b/BUILD", "\"y/a/BUILD\"", "set(BUILD_TESTS ON)", "\"a/BUILD.gn\""] {
            assert!(!names(l, "x/a/BUILD"), "{l}");
        }
    }

    #[test]
    fn a_line_starts_bazel() {
        for l in ["bazel build //a", "[\"bazel\", \"test\", x]", "execa('bazel', args)", "\"pretest\": \"bazelisk run //a:gen\"", "bazel --batch build //a", "npx bazel query x"] {
            assert!(starts_bazel(l), "{l}");
        }
        for l in ["the Bazel rule", "bazel-bin/a", "// for bazelbuild"] {
            assert!(!starts_bazel(l), "{l}");
        }
    }
}
