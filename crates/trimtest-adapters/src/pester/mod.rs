//! PowerShell tests: `*.Tests.ps1` files that Pester runs.
//!
//! One project covers the whole repository, as scripts and their tests may lie anywhere in it. A test depends on the scripts and
//! the other files that it names (see [`paths`]), and on what those scripts name.
mod lex;
mod paths;

use crate::util::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use trimtest_core::{glob, hash_str, Adapter, Command, Extracted, Index};

/// Marks an import that is a glob of scripts.
const GLOB: &str = "ps:";
/// An import of every script.
const ANY: &str = "ps-any";

pub struct Pester {
    launcher: Vec<String>,
    /// Each name in the repository by its lower case, as Windows finds `Scripts\\X.ps1` in `scripts/x.ps1` too.
    names: BTreeMap<String, BTreeSet<String>>,
}

fn is_script(rel: &str) -> bool {
    paths::SCRIPTS.contains(&ext(rel).to_ascii_lowercase().as_str())
}

fn is_test_file(rel: &str) -> bool {
    file_name(rel).to_ascii_lowercase().ends_with(".tests.ps1")
}

/// Every Pester test has a `Describe` or `Context` block, the `*.Tests.ps1` of another tool has none.
fn describes(src: &str) -> bool {
    lex::tokens(src).iter().any(|t| matches!(&t.kind, lex::Kind::Word(p) if matches!(p.as_slice(), [lex::Part::Text(w)] if w.eq_ignore_ascii_case("describe") || w.eq_ignore_ascii_case("context"))))
}

/// Old scripts are not always UTF-8.
fn read(path: &Path) -> String {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

impl Pester {
    pub fn load(repo: &Path, launcher: Vec<String>) -> Option<Pester> {
        let walker = ignore::WalkBuilder::new(repo).hidden(false).require_git(false).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
        let files: Vec<String> = walker
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|e| Some(trimtest_core::adapter::norm_slashes(&e.path().strip_prefix(repo).ok()?.to_string_lossy())))
            .collect();
        if !files.iter().any(|f| is_test_file(f) && describes(&read(&repo.join(f)))) {
            return None;
        }
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for part in files.iter().flat_map(|f| f.split('/')).collect::<BTreeSet<_>>() {
            names.entry(part.to_lowercase()).or_default().insert(part.to_string());
        }
        // Only a name that is not in lower case, or has several spellings, says anything.
        names.retain(|low, all| all.len() > 1 || !all.contains(low));
        Some(Pester { launcher, names })
    }

    /// A part of a path as a glob that matches each spelling of it.
    fn spell(&self, part: &str) -> String {
        match self.names.get(&part.to_lowercase()) {
            Some(all) if all.len() > 1 => format!("{{{}}}", all.iter().map(|n| escaped(n)).collect::<Vec<_>>().join(",")),
            Some(all) => all.iter().map(|n| escaped(n)).collect(),
            None => escaped(part),
        }
    }
}

/// `*` and `?` stay what they are in PowerShell.
fn escaped(part: &str) -> String {
    part.split_inclusive(['*', '?'])
        .map(|p| match p.strip_suffix(['*', '?']) {
            Some(text) => format!("{}{}", glob::escape(text), &p[text.len()..]),
            None => glob::escape(p),
        })
        .collect::<String>()
        .replace(',', "\\,")
}

impl Adapter for Pester {
    fn name(&self) -> String {
        "pester".into()
    }
    fn root(&self) -> &str {
        ""
    }
    fn holds_projects(&self) -> bool {
        false
    }
    fn owns(&self, rel: &str) -> bool {
        is_script(rel)
    }
    /// A script may be run by the tests of any other runner.
    fn shares_data(&self, rel: &str) -> bool {
        self.owns(rel)
    }
    /// The whole text: comments are help that scripts print, and tests read scripts as text.
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        hash_str(src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let uses = paths::uses(rel, src, &|p| self.spell(p));
        let is_test = is_test_file(rel) && describes(src);
        let mut globs = uses.globs;
        if is_test {
            // `Get-Thing.Tests.ps1` tests `Get-Thing.ps1`, which a template finds by its name.
            let name = file_name(rel);
            let base = glob::escape(&name[..name.len() - ".tests.ps1".len()]);
            globs.extend(paths::SCRIPTS.iter().map(|e| format!("**/{base}.{e}")));
        }
        // What looks through the whole repository reads it as data. It does not run each script there, so what those use is not
        // its concern.
        let mut imports: Vec<String> = globs.iter().filter(|g| *g != "**").map(|g| format!("{GLOB}{g}")).collect();
        imports.extend(uses.any_script.then(|| ANY.to_string()));
        Extracted { imports, provides: vec![], is_test, reads: globs.into_iter().collect() }
    }
    fn reads_skip(&self, glob: &str, changed: &str) -> bool {
        glob == "**" && trimtest_core::select::is_doc_noise(changed)
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let found = |f: &&String| match spec.strip_prefix(GLOB) {
            Some(g) => glob::matches(g, f),
            None => spec == ANY && !is_test_file(f),
        };
        idx.files.iter().filter(found).filter(|f| *f != from).cloned().collect()
    }
    fn discovery_key(&self) -> String {
        hash_str(&format!("{:?}", self.names))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["PesterConfiguration.psd1", "*.PesterConfiguration.psd1", "requirements.psd1", "*.depend.psd1"].iter().map(|s| s.to_string()).collect()
    }
    fn batch_size(&self) -> Option<usize> {
        Some(200)
    }
    /// The bare command would take the tests below the current directory only, and those of other tools too.
    fn full_run_needs_files(&self) -> bool {
        true
    }
    fn run_commands(&self, tests: &[String], _all: bool) -> Vec<Command> {
        if tests.is_empty() {
            return vec![];
        }
        // Pester takes patterns. Up to version 4 it reads the file it found as a pattern once more, so no escape makes it run a
        // file with brackets in its name, and the run passes without it. Such a file runs with its folder.
        let pattern = |p: &str| p.contains(['[', ']', '*', '?', '`']);
        let mut paths: Vec<&str> = vec![];
        for t in tests {
            let mut path = t.as_str();
            while pattern(path) {
                path = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            }
            paths.push(path);
        }
        let folders: Vec<&str> = tests.iter().zip(&paths).filter(|(t, p)| t != *p).map(|(_, p)| *p).collect();
        let within = |p: &str, dir: &str| dir.is_empty() || p.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
        // Pester looks into no hidden folder below the one it is given.
        let hidden = |p: &str, dir: &str| p[dir.len()..].split('/').any(|x| x.starts_with('.'));
        paths.retain(|p| !folders.iter().any(|dir| p != dir && within(p, dir) && !hidden(p, dir)));
        paths.sort_unstable();
        paths.dedup();
        // PowerShell ends a quoted text at a curly quote too.
        let quoted = |p: &&str| format!("'./{}'", p.chars().flat_map(|c| std::iter::repeat_n(c, if matches!(c, '\'' | '\u{2018}'..='\u{201b}') { 2 } else { 1 })).collect::<String>());
        let files: Vec<String> = paths.iter().map(quoted).collect();
        // Each version of Pester has its own switch for the exit code, but all of them give the result. Version 5 counts a
        // file that fails to load apart from the tests.
        let script = format!("$r = Invoke-Pester {} -PassThru; if (-not $r -or $r.FailedCount -or $r.FailedBlocksCount -or $r.FailedContainersCount) {{ exit 1 }}", files.join(","));
        vec![Command { cwd: String::new(), argv: self.launcher.iter().cloned().chain(["-Command".to_string(), script]).collect() }]
    }
}

#[cfg(test)]
mod tests;
