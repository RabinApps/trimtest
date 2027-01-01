//! Path dependencies between separate projects of one repo (`core = { path = "../core" }`): which directories a project
//! builds from besides its own. See `Adapter::path_dependencies`.
//!
//! Every reader takes the text of a manifest and returns the paths it names, relative to the manifest's directory.
use crate::read;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, under_root};

/// The directories the projects at `starts` build from, directly or through one another. `direct` lists those of one
/// directory. The start directories themselves are left out, and so is a path that leaves the repo: nothing there can
/// be part of a change to it.
pub fn closure(starts: impl IntoIterator<Item = String>, direct: impl Fn(&str) -> Vec<String>) -> Vec<String> {
    let mut queue: Vec<String> = starts.into_iter().collect();
    let starts: BTreeSet<String> = queue.iter().cloned().collect();
    let mut seen = starts.clone();
    while let Some(dir) = queue.pop() {
        for d in direct(&dir) {
            if seen.insert(d.clone()) {
                queue.push(d);
            }
        }
    }
    seen.into_iter().filter(|d| !starts.contains(d)).collect()
}

/// `paths` as written in a manifest at `dir`, made repo-relative.
fn from_dir(dir: &str, paths: Vec<String>) -> Vec<String> {
    paths.iter().filter_map(|p| normalize(&join(dir, p))).collect()
}

fn toml_at(repo: &Path, dir: &str, name: &str) -> Option<toml::Value> {
    toml::from_str(&read(repo, dir, name)).ok()
}

/// Every table named `*dependencies` in a manifest, at any depth: `[dev-dependencies]`,
/// `[target.'cfg(unix)'.dependencies]`, `[workspace.dependencies]`, `[tool.poetry.group.test.dependencies]`.
fn dependency_tables<'a>(v: &'a toml::Value, out: &mut Vec<&'a toml::Table>) {
    for (k, inner) in v.as_table().into_iter().flatten() {
        match inner.as_table() {
            Some(t) if k.ends_with("dependencies") => out.push(t),
            _ => dependency_tables(inner, out),
        }
    }
}

/// The `path = ".."` of one dependency. A dependency with a choice per platform is a list of them.
fn dep_paths(dep: &toml::Value) -> Vec<String> {
    let one = |d: &toml::Value| d.get("path").and_then(|p| p.as_str()).map(String::from);
    match dep.as_array() {
        Some(choices) => choices.iter().filter_map(one).collect(),
        None => one(dep).into_iter().collect(),
    }
}

fn from_workspace(dep: &toml::Value) -> bool {
    dep.get("workspace").and_then(|w| w.as_bool()) == Some(true)
}

/// `dir` and the directories above it, nearest first.
fn upwards(dir: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(dir), |d| (!d.is_empty()).then(|| parent(d)))
}

/// Crates the crate (or workspace root) at `dir` names by path.
pub fn cargo(repo: &Path, dir: &str) -> Vec<String> {
    let Some(manifest) = toml_at(repo, dir, "Cargo.toml") else { return vec![] };
    let mut tables = Vec::new();
    dependency_tables(&manifest, &mut tables);
    // `[patch.crates-io]` and `[patch."https://.."]` put a local crate in place of a published one.
    tables.extend(manifest.get("patch").and_then(|p| p.as_table()).into_iter().flat_map(|p| p.values()).filter_map(|t| t.as_table()));
    let mut out = Vec::new();
    for (name, dep) in tables.into_iter().flatten() {
        out.extend(from_dir(dir, dep_paths(dep)));
        if from_workspace(dep) {
            // The path is written once, in the manifest of the workspace.
            let shared = upwards(dir).find_map(|d| Some((d, toml_at(repo, d, "Cargo.toml")?.get("workspace")?.get("dependencies")?.get(name)?.clone())));
            out.extend(shared.map(|(d, dep)| from_dir(d, dep_paths(&dep))).unwrap_or_default());
        }
    }
    out
}

/// Projects a Python project installs from a directory of the repo: uv sources, Poetry and Pipenv paths, and local
/// lines of a requirements file.
pub fn python(repo: &Path, dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    for file in ["pyproject.toml", "Pipfile"] {
        let Some(manifest) = toml_at(repo, dir, file) else { continue };
        let mut tables = Vec::new();
        dependency_tables(&manifest, &mut tables);
        tables.extend(["packages", "dev-packages"].iter().filter_map(|k| manifest.get(*k)?.as_table()));
        let sources = manifest.get("tool").and_then(|t| t.get("uv")?.get("sources")?.as_table());
        tables.extend(sources);
        out.extend(tables.into_iter().flatten().flat_map(|(_, dep)| from_dir(dir, dep_paths(dep))));
        for (name, _) in sources.into_iter().flatten().filter(|(_, dep)| from_workspace(dep)) {
            out.extend(uv_member(repo, dir, name));
        }
    }
    let names = std::fs::read_dir(repo.join(dir)).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    for file in names.filter(|n| n.starts_with("requirements") && (n.ends_with(".txt") || n.ends_with(".in"))) {
        out.extend(from_dir(dir, requirement_paths(&read(repo, dir, &file))));
    }
    out
}

/// The member called `name` of the uv workspace `dir` belongs to.
fn uv_member(repo: &Path, dir: &str, name: &str) -> Option<String> {
    let plain = |n: &str| n.to_ascii_lowercase().replace(['_', '.'], "-");
    let (top, members) = upwards(dir).find_map(|d| {
        let manifest = toml_at(repo, d, "pyproject.toml")?;
        Some((d, manifest.get("tool")?.get("uv")?.get("workspace")?.get("members")?.as_array()?.clone()))
    })?;
    members
        .iter()
        .filter_map(|m| m.as_str())
        .flat_map(|m| member_dirs(repo, top, m))
        .find(|d| toml_at(repo, d, "pyproject.toml").and_then(|v| Some(plain(v.get("project")?.get("name")?.as_str()?))).is_some_and(|n| n == plain(name)))
}

/// Directories a pattern (`packages/*`, `../packages/*`) names, seen from `top`.
fn member_dirs(repo: &Path, top: &str, pattern: &str) -> Vec<String> {
    let mut dirs = vec![top.to_string()];
    for part in pattern.split('/').filter(|p| !matches!(*p, "" | ".")) {
        dirs = if part.contains('*') {
            let below = |d: &String| -> Vec<String> {
                let names = std::fs::read_dir(repo.join(d)).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
                names.filter(|n| trimtest_core::glob::matches(part, n)).map(|n| join(d, &n)).collect()
            };
            dirs.iter().flat_map(below).collect()
        } else {
            dirs.iter().filter_map(|d| normalize(&join(d, part))).collect()
        };
    }
    dirs
}

/// `-e ../core`, `../core[extra]` and `core @ file:../core` lines of a requirements file.
fn requirement_paths(text: &str) -> Vec<String> {
    static LINE: OnceLock<Regex> = OnceLock::new();
    let line = LINE.get_or_init(|| Regex::new(r"(?m)^[ \t]*(?:(?:-e|--editable)[ \t=]*)?(?:[\w.\[\],-]+[ \t]*@[ \t]*)?(?:file:)?(\.\.?/[^\s\[;#]*)").unwrap());
    line.captures_iter(text).map(|c| c[1].to_string()).collect()
}

fn json_at(repo: &Path, dir: &str, name: &str) -> serde_json::Value {
    serde_json::from_str(&read(repo, dir, name)).unwrap_or_default()
}

/// Packages a `package.json` takes from a directory: `file:`, `link:` or `portal:` in place of a version.
pub fn npm(repo: &Path, dir: &str) -> Vec<String> {
    let manifest = json_at(repo, dir, "package.json");
    let versions = |v: &serde_json::Value| v.as_object().into_iter().flatten().filter_map(|(_, x)| x.as_str().map(String::from)).collect::<Vec<_>>();
    let mut paths: Vec<String> = ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies", "resolutions", "overrides"].iter().flat_map(|k| versions(&manifest[*k])).collect();
    paths.extend(versions(&manifest["pnpm"]["overrides"]));
    from_dir(dir, paths.iter().filter_map(|v| ["file:", "link:", "portal:"].iter().find_map(|p| v.strip_prefix(p))).map(String::from).collect())
}

/// Packages a `composer.json` takes from a directory: repositories of the type `path`, whose url may be a glob.
pub fn composer(repo: &Path, dir: &str) -> Vec<String> {
    let manifest = json_at(repo, dir, "composer.json");
    // A list, or an object that names each repository.
    let list: Vec<&serde_json::Value> = match &manifest["repositories"] {
        serde_json::Value::Array(a) => a.iter().collect(),
        serde_json::Value::Object(o) => o.values().collect(),
        _ => vec![],
    };
    list.into_iter().filter(|r| r["type"] == "path").filter_map(|r| r["url"].as_str()).flat_map(|url| member_dirs(repo, dir, url)).collect()
}

/// Every match of `re` in the file `name` at `dir`, comment lines aside.
fn quoted(repo: &Path, dir: &str, name: &str, comment: &str, re: &Regex) -> Vec<String> {
    let text = read(repo, dir, name);
    let code = text.lines().filter(|l| !l.trim_start().starts_with(comment)).collect::<Vec<_>>().join("\n");
    from_dir(dir, re.captures_iter(&code).map(|c| c[1].to_string()).collect())
}

/// Builds a Gradle build includes (`includeBuild("../core")`), and projects of it that lie outside its directory. One
/// inside, wherever `projectDir` puts it, is an ordinary part of the build.
pub fn gradle(repo: &Path, dir: &str) -> Vec<String> {
    static BUILD: OnceLock<Regex> = OnceLock::new();
    static PROJECT: OnceLock<Regex> = OnceLock::new();
    let build = BUILD.get_or_init(|| Regex::new(r#"\bincludeBuild\s*\(?\s*["']([^"'$]+)["']"#).unwrap());
    let project = PROJECT.get_or_init(|| Regex::new(r#"\.projectDir\s*=\s*(?:new\s+)?(?:File|file)\s*\(\s*(?:(?:rootDir|settingsDir)\s*,\s*)?["']([^"'$]+)["']"#).unwrap());
    let in_settings = |re: &Regex| ["settings.gradle", "settings.gradle.kts"].iter().flat_map(|f| quoted(repo, dir, f, "//", re)).collect::<Vec<_>>();
    let mut out = in_settings(build);
    out.extend(in_settings(project).into_iter().filter(|d| !under_root(dir, d)));
    out
}

/// Gems a Gemfile takes from a directory (`gem "core", path: "../core"`, `path "../core" do`).
pub fn bundler(repo: &Path, dir: &str) -> Vec<String> {
    static PATH: OnceLock<Regex> = OnceLock::new();
    let path = PATH.get_or_init(|| Regex::new(r#"(?m)(?:\bpath:\s*|:path\s*=>\s*|^\s*path\s*\(?\s*)["']([^"'#]+)["']"#).unwrap());
    ["Gemfile", "gems.rb"].iter().flat_map(|f| quoted(repo, dir, f, "#", path)).collect()
}

/// Mix projects a `mix.exs` takes from a directory (`{:core, path: "../core"}`).
pub fn mix(repo: &Path, dir: &str) -> Vec<String> {
    static PATH: OnceLock<Regex> = OnceLock::new();
    let path = PATH.get_or_init(|| Regex::new(r##"\bpath:\s*"([^"#]+)""##).unwrap());
    quoted(repo, dir, "mix.exs", "#", path)
}

/// Packages a `build.zig.zon` takes from a directory (`.path = "../core"`).
pub fn zig(repo: &Path, dir: &str) -> Vec<String> {
    static PATH: OnceLock<Regex> = OnceLock::new();
    let path = PATH.get_or_init(|| Regex::new(r#"\.path\s*=\s*"([^"]+)""#).unwrap());
    quoted(repo, dir, "build.zig.zon", "//", path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, text) in files {
            std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(p), text).unwrap();
        }
        d
    }

    #[test]
    fn a_closure_follows_every_step_and_ends_in_a_cycle() {
        let direct = |d: &str| match d {
            "a" => vec!["b".to_string()],
            "b" => vec!["c".to_string(), "a".to_string()],
            _ => vec![],
        };
        assert_eq!(closure(["a".to_string()], direct), vec!["b", "c"]);
    }

    #[test]
    fn cargo_paths_in_every_kind_of_table() {
        let d = repo(&[
            ("w/Cargo.toml", "[workspace.dependencies]\nshared = { path = \"../shared\" }\n[patch.crates-io]\nserde = { path = \"../serde\" }\n"),
            (
                "w/a/Cargo.toml",
                "[dependencies]\nshared.workspace = true\nout = { path = \"../../../out\" }\nplain = \"1\"\n[target.'cfg(unix)'.dev-dependencies]\nunix = { path = \"../../unix\" }\n[build-dependencies]\ngen = { path = \"gen\" }\n",
            ),
        ]);
        let mut a = cargo(d.path(), "w/a");
        a.sort();
        assert_eq!(a, vec!["shared", "unix", "w/a/gen"], "a path that leaves the repo is dropped");
        assert!(cargo(d.path(), "w").contains(&"serde".to_string()));
        assert!(cargo(d.path(), "missing").is_empty());
    }

    #[test]
    fn python_paths_in_every_tool() {
        let d = repo(&[
            ("pyproject.toml", "[tool.uv.workspace]\nmembers = [\"packages/*\"]\n"),
            ("packages/my_core/pyproject.toml", "[project]\nname = \"My.Core\"\n"),
            (
                "packages/app/pyproject.toml",
                "[tool.uv.sources]\nmy-core = { workspace = true }\nsplit = [{ path = \"../../s1\", marker = \"x\" }, { path = \"../../s2\", marker = \"y\" }]\n[tool.poetry.group.dev.dependencies]\npoet = { path = \"../../poet\", develop = true }\n",
            ),
            ("packages/app/Pipfile", "[dev-packages]\npip = { path = \"../../pip\" }\n"),
            ("packages/app/requirements-dev.txt", "requests==2\n# -e ../../commented\n-e ../../r1[extra]\n../../r2 ; python_version > '3'\nr3 @ file:../../r3\n-r ../../other.txt\n"),
        ]);
        let mut got = python(d.path(), "packages/app");
        got.sort();
        assert_eq!(got, vec!["packages/my_core", "pip", "poet", "r1", "r2", "r3", "s1", "s2"]);
    }

    #[test]
    fn npm_and_composer_paths() {
        let d = repo(&[
            ("a/package.json", r#"{"dependencies": {"one": "file:../one", "x": "^1"}, "devDependencies": {"two": "link:../two"}, "pnpm": {"overrides": {"three": "file:../three"}}}"#),
            ("a/composer.json", r#"{"repositories": [{"type": "path", "url": "../packages/*"}, {"type": "path", "url": "../one"}, {"type": "vcs", "url": "../no"}]}"#),
            ("b/composer.json", r#"{"repositories": {"one": {"type": "path", "url": "../one"}}}"#),
            ("packages/p/composer.json", "{}"),
        ]);
        assert_eq!(npm(d.path(), "a"), vec!["one", "two", "three"]);
        assert_eq!(composer(d.path(), "a"), vec!["packages/p", "one"]);
        assert_eq!(composer(d.path(), "b"), vec!["one"]);
        assert!(npm(d.path(), "b").is_empty() && composer(d.path(), "missing").is_empty());
    }

    #[test]
    fn paths_in_gradle_bundler_mix_and_zig() {
        let d = repo(&[
            ("a/settings.gradle", "includeBuild '../one'\n// includeBuild '../no'\ninclude ':x'\nproject(':x').projectDir = new File(settingsDir, '../two')\nproject(':y').projectDir = file('y')\n"),
            ("a/Gemfile", "gem 'a', path: '../one'\ngem 'b', :path => \"../two\"\n# gem 'c', path: '../no'\npath '../three' do\nend\n"),
            ("a/mix.exs", "deps: [{:one, path: \"../one\"}, {:two, \"~> 1.0\"}]\n"),
            ("a/build.zig.zon", ".{ .dependencies = .{ .one = .{ .path = \"../one\" }, .two = .{ .url = \"https://x\" } } }\n"),
        ]);
        assert_eq!(gradle(d.path(), "a"), vec!["one", "two"]);
        assert_eq!(bundler(d.path(), "a"), vec!["one", "two", "three"]);
        assert_eq!(mix(d.path(), "a"), vec!["one"]);
        assert_eq!(zig(d.path(), "a"), vec!["one"]);
    }
}
