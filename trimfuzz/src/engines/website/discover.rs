//! Finds websites in a project by what is certain: a `package.json` that uses a known framework and has a script for it.
use anyhow::Result;
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

/// The package of a framework, the scripts that start it, and the port that its documentation names for each.
const FRAMEWORKS: &[(&str, &[(&str, u16)])] = &[
    ("next", &[("start", 3000), ("dev", 3000)]),
    ("nuxt", &[("preview", 3000), ("dev", 3000)]),
    ("astro", &[("preview", 4321), ("dev", 4321)]),
    ("@angular/core", &[("start", 4200)]),
    ("react-scripts", &[("start", 3000)]),
    // Last, because others are built on it.
    ("vite", &[("preview", 4173), ("dev", 5173)]),
];
/// A command in a script that starts one of them. A script with that name can do anything else.
static STARTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s;&])(?:next (?:start|dev)|nuxi? (?:preview|dev)|astro (?:preview|dev)|ng serve|react-scripts start|vite(?: (?:preview|dev))?(?:\s|$))").expect("a valid pattern")
});
static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:--port[ =]|-p |PORT=)(\d{2,5})\b").expect("a valid pattern"));

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    #[serde(default)]
    scripts: BTreeMap<String, String>,
    #[serde(default)]
    dependencies: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    dev_dependencies: BTreeMap<String, serde_json::Value>,
}

pub fn discover(root: &Path) -> Result<String> {
    let mut found = String::new();
    let mut names = Vec::new();
    let skip = |e: &ignore::DirEntry| e.file_name() != "node_modules";
    for entry in ignore::WalkBuilder::new(root).max_depth(Some(5)).require_git(false).sort_by_file_name(Ord::cmp).filter_entry(skip).build() {
        let Ok(entry) = entry else { continue };
        if entry.file_name() != "package.json" {
            continue;
        }
        let Some(folder) = entry.path().parent().and_then(|p| p.strip_prefix(root).ok()) else { continue };
        let Some(package) = std::fs::read_to_string(entry.path()).ok().and_then(|t| serde_json::from_str::<Package>(&t).ok()) else { continue };
        let Some((script, port)) = script_of(&package) else { continue };
        let folder = folder.to_string_lossy().replace('\\', "/");
        let mut name: String = format!("web-{folder}").trim_end_matches('-').chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        while names.contains(&name) {
            name.push('2');
        }
        found += &propose(&name, &folder, manager(root, entry.path().parent().unwrap_or(root)), &script, port);
        names.push(name);
    }
    Ok(found)
}

fn script_of(package: &Package) -> Option<(String, u16)> {
    let uses = |name: &str| package.dependencies.contains_key(name) || package.dev_dependencies.contains_key(name);
    let (_, scripts) = FRAMEWORKS.iter().find(|(name, _)| uses(name))?;
    scripts.iter().find_map(|(script, usual)| {
        let command = package.scripts.get(*script).filter(|c| STARTS.is_match(c))?;
        let port = PORT.captures(command).and_then(|c| c[1].parse().ok()).unwrap_or(*usual);
        Some((script.to_string(), port))
    })
}

/// By the lock file, in the package's folder or in one above it.
fn manager(root: &Path, folder: &Path) -> &'static str {
    let known = [("pnpm-lock.yaml", "pnpm"), ("yarn.lock", "yarn"), ("bun.lock", "bun"), ("bun.lockb", "bun"), ("package-lock.json", "npm")];
    let folders = folder.ancestors().take_while(|f| f.starts_with(root));
    folders.flat_map(|f| known.iter().filter(move |(file, _)| f.join(file).exists())).map(|(_, name)| *name).next().unwrap_or("npm")
}

fn propose(name: &str, folder: &str, manager: &str, script: &str, port: u16) -> String {
    let place = if folder.is_empty() { String::new() } else { format!(", folder = {}", serde_json::json!(folder)) };
    let build = if script == "dev" { "" } else { "# Install and build it first: trimfuzz does not.\n" };
    format!(
        "# It clicks every button it finds. Make sure that the site uses a test database, and no real service or account.\n{build}\
         [[website]]\nname = \"{name}\"\nurl = \"http://localhost:{port}/\"\nserver = {{ command = [\"{manager}\", \"run\", \"{script}\"]{place} }}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn proposes_a_valid_config_for_every_site_with_a_known_framework() {
        let dir = project(&[
            ("pnpm-lock.yaml", ""),
            ("apps/web/package.json", r#"{"scripts":{"dev":"next dev","start":"next start -p 4000"},"dependencies":{"next":"16"}}"#),
            ("apps/web/node_modules/x/package.json", r#"{"scripts":{"dev":"vite"},"dependencies":{"vite":"7"}}"#),
            ("package.json", r#"{"scripts":{"dev":"vite"},"devDependencies":{"vite":"7"}}"#),
        ]);
        let text = discover(dir.path()).unwrap();
        let config = Config::parse(&text, "/r".into()).unwrap();
        let mut sites: Vec<_> = config.websites.iter().map(|w| (w.name.as_str(), w.url.as_str(), w.server.as_ref().unwrap().command.join(" "))).collect();
        sites.sort();
        assert_eq!(sites, [("web", "http://localhost:5173/", "pnpm run dev".to_string()), ("web-apps-web", "http://localhost:4000/", "pnpm run start".to_string())]);
    }

    #[test]
    fn proposes_nothing_that_is_not_certain() {
        let dir = project(&[
            ("a/package.json", r#"{"scripts":{"start":"node server.js"},"dependencies":{"express":"5"}}"#),
            ("b/package.json", r#"{"scripts":{"start":"node deploy.js"},"dependencies":{"next":"16"}}"#),
            ("c/package.json", r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"7"}}"#),
            ("d/package.json", "not json"),
        ]);
        assert_eq!(discover(dir.path()).unwrap(), "");
    }
}
