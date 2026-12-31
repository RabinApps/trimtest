//! Finds the files that a config names with globs.
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// The files below `root` that match, in a steady order. None at all is an error, because it is a mistake in the config.
pub fn matching(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let glob = globset::GlobBuilder::new(pattern).literal_separator(true).build()?.compile_matcher();
    let mut paths = Vec::new();
    // Only what is below the part without wildcards, so that `seeds/*` does not read the whole repository.
    let fixed: PathBuf = Path::new(pattern).components().take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?', '[', '{'])).collect();
    for entry in ignore::WalkBuilder::new(root.join(fixed)).standard_filters(false).build() {
        let path = entry.with_context(|| format!("looking for {pattern:?}"))?.into_path();
        if path.is_file() && path.strip_prefix(root).is_ok_and(|p| glob.is_match(p)) {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        bail!("no file matches {pattern:?}");
    }
    paths.sort();
    Ok(paths)
}
