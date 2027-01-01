use crate::adapter::{Extracted, Unit};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Most `ignore`-matched files whose content is fingerprinted; beyond this nothing is stored.
pub const MAX_IGNORED_TRACKED: usize = 20_000;
/// 7: a unit can be a type (`UnitKind::Type`), which an older trimtest cannot read.
/// 6: a recording can name files (`RecEntry::whole`) of which it knows only that they were used, beside others it
/// knows function by function. An older trimtest would take the missing functions for ones that never ran.
/// 5: a computed load is stored as one `ANY_SOURCE_SPEC` edge instead of an edge to every non-test file. An older
/// trimtest would read that marker as an edge to a file that does not exist and select too few tests, so it must
/// not load these maps.
pub const MAP_VERSION: u32 = 7;
/// The oldest format this trimtest still reads. A version-4 map names every file a computed load reaches, which
/// selection still follows, so its recordings survive the upgrade.
pub const OLDEST_READABLE_MAP_VERSION: u32 = 4;

/// Can this trimtest read a map written in format `version`?
pub fn readable_version(version: u32) -> bool {
    (OLDEST_READABLE_MAP_VERSION..=MAP_VERSION).contains(&version)
}
/// Written into every map; extractions cached by another trimtest version are not reused.
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CacheEntry {
    pub fp: String,
    pub ex: Extracted,
    /// Resolved import edges (file -> files it depends on) as of recording.
    pub edges: Vec<String>,
    /// Function-level breakdown (None = file-level tracking only).
    #[serde(default)]
    pub units: Option<Vec<Unit>>,
}

/// What a recording that saw every file access knows beside [`RecEntry::files`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Traced {
    /// Folders the test listed: a file that comes or goes there counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listed: Vec<String>,
    /// Folders it used in another way: that they are gone counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Paths it looked for and did not find.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent: Vec<String>,
    /// Links it met, and where they led.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, String>,
    /// Why any change counts all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
}

impl Traced {
    /// A link that leads elsewhere now. To a test that went through it, every path below has changed.
    pub fn turned_link(&self, root: &std::path::Path) -> Option<&String> {
        self.links.iter().find(|(l, to)| std::fs::read_link(root.join(l)).map_or(true, |now| now.to_string_lossy() != to.as_str())).map(|(l, _)| l)
    }

    /// Why the test can notice that `c` is new or gone. `other` are the files on the side of the change that lacks it.
    pub fn notices(&self, c: &str, is_new: bool, other: &BTreeMap<String, String>) -> Option<String> {
        let has = |list: &[String], p: &str| list.iter().any(|x| x == p);
        let there = |p: &str| other.contains_key(p) || other.range(format!("{p}/")..).next().is_some_and(|(f, _)| crate::adapter::under_root(p, f));
        // The path itself and every folder above it that came or went with it.
        let mut p = c;
        loop {
            if p.is_empty() || p != c && there(p) {
                return None;
            }
            if is_new && has(&self.absent, p) {
                return Some(format!("looked for {p} (recorded)"));
            }
            if !is_new && has(&self.folders, p) {
                return Some(format!("uses the folder {p} (recorded)"));
            }
            let above = crate::adapter::parent(p);
            if has(&self.listed, above) {
                return Some(format!("lists the folder of {p} (recorded)"));
            }
            p = above;
        }
    }
}

/// Files a test unit actually executed, measured by the ecosystem's coverage tooling.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RecEntry {
    /// Fingerprint of the test file when it was measured; stale entries are ignored.
    pub fp: String,
    /// Sorted repo-relative files the test executed.
    pub files: Vec<String>,
    /// file -> keys of function units that ran (only for files measured with line data).
    #[serde(default)]
    pub exec: BTreeMap<String, Vec<String>>,
    /// `files` already holds every project file if the run executed code that starts processes. A recording without
    /// this cannot rule out a test that reaches such code.
    #[serde(default)]
    pub spawn_checked: bool,
    /// The same check looked for code that bundles files, too.
    #[serde(default)]
    pub bundles_checked: bool,
    /// Made while the test did not look for build output, so `files` may leave out what is only run from it. Cannot
    /// rule the test out once it does (see [`crate::adapter::ANY_UNBUILT_SPEC`]).
    #[serde(default)]
    pub unbuilt: bool,
    /// Did the run execute code that starts processes or bundles files, so that `files` holds every project file?
    /// `None` in recordings made before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_file: Option<bool>,
    /// Coverage tool version the recording was made with (empty = not recorded).
    #[serde(default)]
    pub tool: String,
    /// The `[playwright] stop_at` globs `files` was built with. Under other globs it may leave out files the test
    /// depends on, so the recording is not used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop_at: Vec<String>,
    /// The `[playwright] by_function` globs `exec` was built with, with the same rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_function: Vec<String>,
    /// Files of `files` that `exec` says nothing about, or not everything, although it has other files: any change to one
    /// counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub whole: Vec<String>,
    /// Files of `whole` that ran nowhere the test was measured and can only read others by running, so a glob in one
    /// does not make the test depend on what it matches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unrun: Vec<String>,
    /// Files of `files` that the test did not run: only a type check reads them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked: Vec<String>,
    /// Part of the run was not measured (a WebKit page). `files` can select the test but cannot rule out that it uses
    /// another file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Wall time, in milliseconds, of the isolated run that measured this test. Only `--shard`
    /// balancing reads it; selection never does. Absent in recordings made before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dur: Option<u64>,
    /// Every file access was seen, data included: no other evidence is needed to rule the test out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traced: Option<Traced>,
}

impl RecEntry {
    /// Did the recording look for everything `a` knows to use files that the measurement cannot see?
    pub fn checked_for(&self, a: &dyn crate::adapter::Adapter) -> bool {
        self.spawn_checked && (self.bundles_checked || !a.bundles_code())
    }
    /// Was it made with `tool`, the version `a` measures with now? An unknown version passes, unless `a` retired those.
    pub fn made_with(&self, a: &dyn crate::adapter::Adapter, tool: &str) -> bool {
        self.tool == tool || (self.tool.is_empty() && !a.retires_unversioned_recordings())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Map {
    pub version: u32,
    /// trimtest version that wrote this map; cached extractions from other versions are ignored.
    #[serde(default)]
    pub tool: String,
    pub created: u64,
    pub commit: String,
    /// repo-relative path -> fingerprint (semantic where an adapter owns the file, raw otherwise).
    pub snap: BTreeMap<String, String>,
    /// Files whose fingerprint leaves something out (comments, layout): path -> hash of the whole text. Only a test that
    /// hands the files to another program is selected by it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub text: BTreeMap<String, String>,
    /// Files git tracks that the recorded run rewrote: `snap` has them as they were before it, this as they were after
    /// it (`None`: gone). Neither state counts as a change.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rewritten: BTreeMap<String, Option<String>>,
    /// adapter name -> path -> cached extraction.
    pub cache: BTreeMap<String, BTreeMap<String, CacheEntry>>,
    /// Recorded tier: adapter name -> test -> measured files (absent until `record --coverage`).
    #[serde(default)]
    pub rec: BTreeMap<String, BTreeMap<String, RecEntry>>,
    /// Files matched by `ignore` globs: path -> content fingerprint. They never enter the graph; the
    /// fingerprints only let a Map baseline report an edit, addition or deletion as `unobserved`.
    #[serde(default)]
    pub ignored: BTreeMap<String, String>,
    /// More ignored files than `MAX_IGNORED_TRACKED`: none were fingerprinted.
    #[serde(default)]
    pub ignored_truncated: bool,
    /// adapter name -> hash of what decided its cached extractions (see `Adapter::discovery_key`).
    #[serde(default)]
    pub discovery: BTreeMap<String, String>,
}

impl Map {
    /// Is this the state of `path` the baseline was made with (`None`: the file does not exist)?
    pub fn has_state(&self, path: &str, fp: Option<&String>) -> bool {
        self.snap.get(path) == fp || self.rewritten.get(path).is_some_and(|after| after.as_ref() == fp)
    }
    pub fn dir(root: &Path) -> PathBuf {
        root.join(".trimtest")
    }
    pub fn path(root: &Path) -> PathBuf {
        Self::dir(root).join("map.json")
    }
    /// A missing, unreadable or corrupt map counts as "no map" (with a warning) rather than aborting.
    pub fn load(root: &Path) -> Result<Option<Map>> {
        let p = Self::path(root);
        if !p.exists() {
            return Ok(None);
        }
        let text = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("trimtest: warning: cannot read {} ({e}); treating it as missing", p.display());
                return Ok(None);
            }
        };
        match serde_json::from_str::<Map>(&text) {
            // An older format is treated as "no map" rather than trusted.
            Ok(map) if readable_version(map.version) => Ok(Some(map)),
            Ok(_) => Ok(None),
            Err(e) => {
                eprintln!("trimtest: warning: {} is corrupt ({e}); treating it as missing, run `trimtest record` to rebuild it", p.display());
                Ok(None)
            }
        }
    }
    /// Written to a temporary file and renamed, so a crash or a concurrent reader never sees a
    /// half-written map.
    pub fn save(&self, root: &Path) -> Result<()> {
        write_atomic(&Self::path(root), serde_json::to_string(self)?.as_bytes())
    }
}

/// Keep `.trimtest/` out of `git status` whether or not `trimtest init` ever ran: the directory ignores itself.
/// An existing `.gitignore` there is the user's and is left alone. Best effort.
fn ignore_in_git(dir: &Path) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(".gitignore")) {
        let _ = f.write_all(b"# Written by trimtest: everything in this directory is local state.\n*\n");
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    if dir.file_name().is_some_and(|n| n == ".trimtest") {
        ignore_in_git(dir);
    }
    let tmp = dir.join(format!(".{}.{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), std::process::id()));
    std::fs::write(&tmp, bytes)?;
    // On Windows a rename onto a file another process has open (an indexer, antivirus, a concurrent
    // `select`) fails with a sharing violation for a moment; retry briefly instead of failing the run.
    let mut attempt = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 40 && is_transient_rename_error(&e) => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
    }
}

/// ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32) and ERROR_LOCK_VIOLATION (33), which Windows
/// returns while another process briefly holds the target open.
fn is_transient_rename_error(e: &std::io::Error) -> bool {
    cfg!(windows) && (e.kind() == std::io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32 | 33)))
}

#[derive(Serialize, Deserialize, Default)]
struct Failed {
    /// Baseline the failures were observed against (map commit or git merge-base).
    base: String,
    tests: Vec<String>,
}

/// Tests that failed the last time they ran, whatever baseline that run used. A failure stays until a run of that
/// test passes: a `--full` run, a re-record or a rebase changes the baseline but not the fact that the test failed.
///
/// `None` means the record exists but cannot be read or parsed, so what failed last time is
/// unknown (a warning is printed): callers that must not skip a failing test should run everything.
/// A missing file is `Some(vec![])`: there is nothing to carry over.
pub fn load_failed_checked(root: &Path, _base: &str) -> Option<Vec<String>> {
    let path = Map::dir(root).join("lastfailed.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(e) => {
            eprintln!("trimtest: warning: cannot read {}: {e}; last run's failures are unknown", path.display());
            return None;
        }
    };
    match serde_json::from_str::<Failed>(&text) {
        Ok(f) => Some(f.tests),
        Err(e) => {
            eprintln!("trimtest: warning: {} is corrupt ({e}); last run's failures are unknown", path.display());
            None
        }
    }
}

/// Like [`load_failed_checked`], treating an unreadable record as no failures (the warning is still
/// printed). Prefer `load_failed_checked` where an unknown state can be handled.
pub fn load_failed(root: &Path, base: &str) -> Vec<String> {
    load_failed_checked(root, base).unwrap_or_default()
}

pub fn save_failed(root: &Path, base: &str, failed: &[String]) -> Result<()> {
    let f = Failed { base: base.to_string(), tests: failed.to_vec() };
    write_atomic(&Map::dir(root).join("lastfailed.json"), serde_json::to_string(&f)?.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_without_a_duration_still_load_and_stay_byte_identical() {
        // A recording written before `dur` existed.
        let old = r#"{"fp":"x","files":["a.py"],"exec":{},"tool":""}"#;
        let e: RecEntry = serde_json::from_str(old).unwrap();
        assert_eq!(e.dur, None);
        assert!(!serde_json::to_string(&e).unwrap().contains("dur"), "absent stays absent");
        let timed = RecEntry { dur: Some(42), ..e };
        let back: RecEntry = serde_json::from_str(&serde_json::to_string(&timed).unwrap()).unwrap();
        assert_eq!(back.dur, Some(42));
    }

    #[test]
    fn corrupt_and_missing_maps_are_no_map() {
        let d = tempfile::tempdir().unwrap();
        assert!(Map::load(d.path()).unwrap().is_none());
        std::fs::create_dir_all(Map::dir(d.path())).unwrap();
        std::fs::write(Map::path(d.path()), "{ not json").unwrap();
        assert!(Map::load(d.path()).unwrap().is_none());
    }

    #[test]
    fn failed_tests_survive_a_new_baseline_and_writes_leave_no_temp_files() {
        let d = tempfile::tempdir().unwrap();
        save_failed(d.path(), "abc", &["t1".to_string(), "t2".to_string()]).unwrap();
        assert_eq!(load_failed(d.path(), "abc"), vec!["t1".to_string(), "t2".to_string()]);
        assert_eq!(load_failed(d.path(), "other"), vec!["t1".to_string(), "t2".to_string()], "failures outlive a change of baseline");
        let leftovers: Vec<_> = std::fs::read_dir(Map::dir(d.path())).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn corrupt_failed_file_is_unknown_not_empty() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_failed_checked(d.path(), "abc"), Some(vec![]), "no file: nothing failed");
        std::fs::create_dir_all(Map::dir(d.path())).unwrap();
        std::fs::write(Map::dir(d.path()).join("lastfailed.json"), "{ not json").unwrap();
        assert_eq!(load_failed_checked(d.path(), "abc"), None);
        save_failed(d.path(), "abc", &["t1".to_string()]).unwrap();
        assert_eq!(load_failed_checked(d.path(), "abc"), Some(vec!["t1".to_string()]));
        assert_eq!(load_failed_checked(d.path(), "zzz"), Some(vec!["t1".to_string()]));
    }
}
