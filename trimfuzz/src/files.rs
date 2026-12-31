//! Finds the files that a config names with globs.
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// The files below `root` that match, in a steady order. None at all is an error, because it is a mistake in the config.
pub fn matching(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let paths = matching_if_any(root, pattern)?;
    if paths.is_empty() {
        bail!("no file matches {pattern:?}");
    }
    Ok(paths)
}

pub fn matching_if_any(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let glob = globset::GlobBuilder::new(pattern).literal_separator(true).build()?.compile_matcher();
    // Only what is below the part without wildcards, so that `seeds/*` does not read the whole repository.
    let fixed: PathBuf = Path::new(pattern).components().take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?', '[', '{'])).collect();
    let start = root.join(fixed);
    if !start.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in ignore::WalkBuilder::new(start).standard_filters(false).build() {
        let path = entry.with_context(|| format!("looking for {pattern:?}"))?.into_path();
        if path.is_file() && path.strip_prefix(root).is_ok_and(|p| glob.is_match(p)) {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}
