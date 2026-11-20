//! Per-ecosystem adapters and project detection.
mod cov;
mod dart;
mod go;
mod js;
mod jvm;
mod python;
mod rust;
mod swift;
mod util;
mod zig;

use ignore::WalkBuilder;
use std::collections::BTreeMap;
use std::path::Path;
use trimtest_core::adapter::{join, normalize, under_root};
use trimtest_core::select::SKIP_DIRS;
use trimtest_core::Adapter;

pub use js::Flavor;

fn read(abs: &Path, rel: &str, name: &str) -> String {
    std::fs::read_to_string(abs.join(rel).join(name)).unwrap_or_default()
}

fn nested(roots: &[String], dir: &str) -> bool {
    roots.iter().any(|r| r != dir && under_root(r, dir))
}

/// Find projects by marker files (package.json, Cargo.toml, go.mod, ...) up to a few levels deep.
pub fn detect(root: &Path) -> Vec<Box<dyn Adapter>> {
    // dir -> file names present
    let mut markers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .max_depth(Some(6))
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(e.file_type().map(|t| t.is_dir()).unwrap_or(false) && SKIP_DIRS.contains(&n.as_ref()))
        })
        .build();
    for e in walker.flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if let Ok(rel) = e.path().strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            let (dir, name) = rel.rsplit_once('/').map(|(d, n)| (d.to_string(), n.to_string())).unwrap_or((String::new(), rel.clone()));
            markers.entry(dir).or_default().push(name);
        }
    }
    let has = |names: &[String], pats: &[&str]| names.iter().any(|n| pats.iter().any(|p| trimtest_core::glob::matches(p, n)));

    let test_dir_re = regex::Regex::new(r#"testDir\s*:\s*['"`]([^'"`]+)['"`]"#).unwrap();
    let mut out: Vec<Box<dyn Adapter>> = Vec::new();
    let mut taken: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut claim = |kind: &'static str, dir: &str| -> bool {
        let list = taken.entry(kind).or_default();
        if nested(list, dir) || list.iter().any(|r| under_root(r, dir)) {
            return false;
        }
        list.push(dir.to_string());
        true
    };

    for (dir, names) in &markers {
        // Python
        if has(names, &["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini", "conftest.py"]) && claim("python", dir) {
            out.push(Box::new(python::Python { root: dir.clone() }));
        }
        // JavaScript / TypeScript runners
        if names.iter().any(|n| n == "package.json") {
            let pkg: serde_json::Value = serde_json::from_str(&read(root, dir, "package.json")).unwrap_or_default();
            let mut deps: Vec<String> = Vec::new();
            for k in ["dependencies", "devDependencies", "optionalDependencies"] {
                if let Some(o) = pkg[k].as_object() {
                    deps.extend(o.keys().cloned());
                }
            }
            let dep = |ns: &[&str]| deps.iter().any(|d| ns.contains(&d.as_str()));
            let jest = dep(&["jest", "ts-jest", "babel-jest", "@jest/core"]) || has(names, &["jest.config.*"]);
            let vitest = dep(&["vitest"]) || has(names, &["vitest.config.*", "vitest.workspace.*"]);
            let pw = dep(&["@playwright/test"]) || has(names, &["playwright.config.*"]);
            let mut aliases = Vec::new();
            let ts = read(root, dir, "tsconfig.json");
            if !ts.is_empty() {
                aliases = js::tsconfig_aliases(dir, &ts);
            }
            // Playwright test dir(s): configured `testDir`, else conventional e2e/tests folders.
            let mut e2e: Vec<String> = Vec::new();
            if pw {
                let cfg_name = names.iter().find(|n| n.starts_with("playwright.config."));
                let cfg = cfg_name.map(|n| read(root, dir, n)).unwrap_or_default();
                if let Some(c) = test_dir_re.captures(&cfg) {
                    if let Some(p) = normalize(&join(dir, &c[1])) {
                        e2e.push(p);
                    }
                } else {
                    e2e.extend(["e2e", "tests/e2e", "playwright"].iter().map(|d| join(dir, d)));
                    if !jest && !vitest {
                        e2e.push(join(dir, "tests"));
                    }
                }
            }
            for (flag, flavor, kind) in [(jest, Flavor::Jest, "jest"), (vitest, Flavor::Vitest, "vitest"), (pw, Flavor::Playwright, "playwright")] {
                if flag && claim(kind, dir) {
                    out.push(Box::new(js::Js { root: dir.clone(), flavor, e2e_dirs: e2e.clone(), aliases: aliases.clone(), peer_unit_runner: jest && vitest }));
                }
            }
        }
        // Rust
        if names.iter().any(|n| n == "Cargo.toml") && claim("rust", dir) {
            let mut crates = BTreeMap::new();
            for (d, ns) in &markers {
                if under_root(dir, d) && ns.iter().any(|n| n == "Cargo.toml") {
                    if let Some(name) = rust::parse_crate_name(&read(root, d, "Cargo.toml")) {
                        crates.insert(d.clone(), name);
                    }
                }
            }
            out.push(Box::new(rust::Rust { root: dir.clone(), crates, opaque: Default::default() }));
        }
        // Go
        if names.iter().any(|n| n == "go.mod") && claim("go", dir) {
            let module = read(root, dir, "go.mod").lines().find_map(|l| l.trim().strip_prefix("module ").map(|m| m.trim().trim_matches('"').to_string())).unwrap_or_default();
            out.push(Box::new(go::Go { root: dir.clone(), module }));
        }
        // Dart / Flutter
        if names.iter().any(|n| n == "pubspec.yaml") {
            let spec = read(root, dir, "pubspec.yaml");
            let package = spec.lines().find_map(|l| l.strip_prefix("name:").map(|n| n.trim().trim_matches('"').to_string())).unwrap_or_default();
            let flutter = spec.contains("sdk: flutter");
            if claim("dart", dir) {
                out.push(Box::new(dart::Dart { root: dir.clone(), package, flutter }));
            }
        }
        // JVM (Java + Kotlin)
        if has(names, &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]) && claim("jvm", dir) {
            let gradle = has(names, &["*.gradle", "*.gradle.kts"]);
            let wrapper = names.iter().any(|n| n == if gradle { "gradlew" } else { "mvnw" });
            out.push(Box::new(jvm::Jvm { root: dir.clone(), gradle, wrapper, files: Default::default(), opaque: Default::default() }));
        }
        // SwiftPM
        if names.iter().any(|n| n == "Package.swift") && claim("swift", dir) {
            out.push(Box::new(swift::Swift { root: dir.clone(), abs: root.join(dir) }));
        }
        // Zig
        if names.iter().any(|n| n == "build.zig") && claim("zig", dir) {
            out.push(Box::new(zig::Zig { root: dir.clone() }));
        }
    }
    out
}
