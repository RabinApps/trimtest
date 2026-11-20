use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What an adapter learns about one file. Cached in the map by fingerprint.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Extracted {
    /// Opaque, adapter-defined import specs (resolved later by `Adapter::resolve`).
    pub imports: Vec<String>,
    /// Symbols this file provides (e.g. fully qualified class names).
    pub provides: Vec<String>,
    /// True when this file is a test unit (a test file, or a source file with inline tests).
    pub is_test: bool,
}

/// All files an adapter owns, plus a symbol -> files table.
#[derive(Default)]
pub struct Index {
    pub files: BTreeSet<String>,
    pub provides: BTreeMap<String, Vec<String>>,
}

impl Index {
    pub fn has(&self, path: &str) -> bool {
        self.files.contains(path)
    }
    pub fn in_dir(&self, dir: &str) -> Vec<String> {
        let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir.trim_end_matches('/')) };
        self.files
            .iter()
            .filter(|f| f.starts_with(&prefix) && !f[prefix.len()..].contains('/'))
            .cloned()
            .collect()
    }
    pub fn under(&self, dir: &str) -> Vec<String> {
        let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir.trim_end_matches('/')) };
        self.files.iter().filter(|f| f.starts_with(&prefix)).cloned().collect()
    }
    pub fn provided(&self, sym: &str) -> Vec<String> {
        self.provides.get(sym).cloned().unwrap_or_default()
    }
}

/// A process to spawn: working directory (repo-relative, "" = repo root) and argv.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub cwd: String,
    pub argv: Vec<String>,
}

pub type EnvVars = Vec<(String, String)>;

/// A measured execution of one test unit: run the steps, then `parse` yields the
/// repo-relative files that were executed.
pub struct CoverageRun {
    /// Cleanup/prep run just before the steps (e.g. removing stale profiles).
    pub before: Box<dyn Fn() + Send + Sync>,
    pub steps: Vec<(Command, EnvVars)>,
    pub parse: Box<dyn Fn() -> anyhow::Result<std::collections::BTreeSet<String>> + Send + Sync>,
}

pub trait Adapter: Send + Sync {
    /// Display name, unique per project, e.g. `vitest@web`.
    fn name(&self) -> String;
    /// Project root relative to the repo ("" for the repo root).
    fn root(&self) -> &str;
    /// Does this adapter parse/track this repo-relative file?
    fn owns(&self, rel: &str) -> bool;
    /// Semantic fingerprint: must not change for formatting/comment-only edits,
    /// and must change for anything that can alter behavior.
    fn fingerprint(&self, rel: &str, src: &str) -> String;
    fn extract(&self, rel: &str, src: &str) -> Extracted;
    /// Resolve one import spec from `from` to files in `idx`.
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String>;
    /// Globs (see `glob::matches`) that force a full run of this project when changed.
    fn full_run_triggers(&self) -> Vec<String>;
    /// Files whose change affects every test below the returned directory (conftest.py, ...).
    fn scope_dir(&self, _rel: &str) -> Option<String> {
        None
    }
    /// Native commands that run `tests` (or everything when `all`).
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command>;
    /// Run one test unit under the ecosystem's coverage tooling. `scratch` is a private,
    /// empty directory for outputs. `None` = this adapter has no recorded tier.
    fn coverage(&self, _test: &str, _abs_root: &std::path::Path, _scratch: &std::path::Path) -> Option<CoverageRun> {
        None
    }
}

/// True when `rel` lies under `root` ("" matches everything).
pub fn under_root(root: &str, rel: &str) -> bool {
    root.is_empty() || rel == root || rel.starts_with(&format!("{}/", root.trim_end_matches('/')))
}

/// Path relative to the project root.
pub fn strip_root<'a>(root: &str, rel: &'a str) -> &'a str {
    if root.is_empty() {
        rel
    } else {
        rel.strip_prefix(root).map(|s| s.trim_start_matches('/')).unwrap_or(rel)
    }
}

/// Normalize `a/b/../c` style paths (no filesystem access). Returns None if it escapes the root.
pub fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

pub fn parent(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

pub fn join(dir: &str, rest: &str) -> String {
    if dir.is_empty() {
        rest.to_string()
    } else {
        format!("{dir}/{rest}")
    }
}
