//! Claude Code plugins with tests: `*.test.ts` files that import `claude-code/testing`, run by `claude plugin test <dir>`.
//!
//! The command loads the whole plugin for each test and always runs every test file of it, so the plugin is the smallest
//! thing that can be selected.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use trimtest_core::adapter::{join, parent, under_root};

/// The manifest that makes a directory a plugin.
const MANIFEST: (&str, &str) = (".claude-plugin", "plugin.json");

/// Does the command run this file? It takes every `*.test.ts` of the plugin, and the import tells them from the tests of
/// another runner.
pub fn is_test(rel: &str, src: &str) -> bool {
    rel.ends_with(".test.ts") && ["'claude-code/testing'", "\"claude-code/testing\""].iter().any(|m| src.contains(m))
}

/// Directories of the plugins that have tests.
pub fn find(root: &Path, markers: &BTreeMap<String, Vec<String>>) -> BTreeSet<String> {
    let plugins: BTreeSet<&str> = markers.iter().filter(|(dir, names)| crate::util::file_name(dir) == MANIFEST.0 && names.iter().any(|n| n == MANIFEST.1)).map(|(dir, _)| parent(dir)).collect();
    plugins
        .iter()
        .filter(|plugin| {
            let inside = markers.iter().filter(|(dir, _)| under_root(plugin, dir));
            let own = inside.filter(|(dir, _)| !plugins.iter().any(|p| p != *plugin && under_root(plugin, p) && under_root(p, dir)));
            own.flat_map(|(dir, names)| names.iter().map(move |n| (dir, n))).any(|(dir, n)| n.ends_with(".test.ts") && is_test(&join(dir, n), &crate::read(root, dir, n)))
        })
        .map(|p| p.to_string())
        .collect()
}
