//! Finds fuzz crates from what their Cargo.toml says. The folder can have any name, and so can that of the targets.
use anyhow::Result;
use std::collections::HashSet;
use std::path::Path;
use toml::{Table, Value};

/// The fuzz targets of a crate, found as cargo-fuzz does.
pub fn bins(manifest: &Table) -> Vec<String> {
    let bins = manifest.get("bin").and_then(Value::as_array).into_iter().flatten();
    let mut names: Vec<String> = bins.filter_map(|b| b.get("name")?.as_str().map(String::from)).collect();
    names.sort();
    names
}

fn is_fuzz_crate(manifest: &Table) -> bool {
    let flag = || manifest.get("package")?.get("metadata")?.get("cargo-fuzz")?.as_bool();
    flag() == Some(true)
}

/// Config for every fuzz crate in a project, leaving out what git ignores.
pub fn discover(root: &Path) -> Result<String> {
    let (mut found, mut names) = (Vec::new(), HashSet::new());
    for entry in ignore::WalkBuilder::new(root).sort_by_file_path(Path::cmp).build().flatten() {
        if entry.file_name() != "Cargo.toml" {
            continue;
        }
        // One that cannot be read is not ours to report: a project can hold broken ones as test data.
        let Some(manifest) = std::fs::read_to_string(entry.path()).ok().and_then(|t| t.parse::<Table>().ok()) else { continue };
        let targets = bins(&manifest);
        let folder = entry.path().parent().and_then(|p| p.strip_prefix(root).ok()).filter(|_| is_fuzz_crate(&manifest) && !targets.is_empty());
        if let Some(folder) = folder {
            let folder = folder.to_string_lossy().replace('\\', "/");
            let name = name_for(&folder, &mut names);
            found.push(propose(root, &name, if folder.is_empty() { "." } else { &folder }, &targets));
        }
    }
    Ok(found.join("\n"))
}

/// `fuzz` for the usual folder, and the whole path for one further down.
fn name_for(folder: &str, taken: &mut HashSet<String>) -> String {
    let clean: String = folder.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).collect();
    let base = if clean.is_empty() { "fuzz" } else { clean.trim_matches('-') };
    let numbered = (2..).map(|n| format!("{base}-{n}"));
    let name = std::iter::once(base.to_string()).chain(numbered).find(|n| !taken.contains(&n.to_ascii_lowercase())).expect("the numbers do not end");
    taken.insert(name.to_ascii_lowercase());
    name
}

fn propose(root: &Path, name: &str, folder: &str, targets: &[String]) -> String {
    let text = |s: &str| Value::from(s).to_string();
    let mut config = format!("# Fuzz targets: {}\n[[cargo_fuzz]]\nname = {}\nfolder = {}\n", targets.join(", "), text(name), text(folder));
    if targets.iter().any(|t| root.join(folder).join("seeds").join(t).is_dir()) {
        config += &format!("seeds = [{}]\n", text(&format!("{folder}/seeds/{{target}}/**")));
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_folders_become_different_names_of_tables() {
        let mut taken = HashSet::new();
        let names: Vec<String> = ["fuzz", "crates/a b/fuzz", "crates/a-b/fuzz", ""].iter().map(|f| name_for(f, &mut taken)).collect();
        assert_eq!(names, ["fuzz", "crates-a-b-fuzz", "crates-a-b-fuzz-2", "fuzz-2"]);
    }
}
