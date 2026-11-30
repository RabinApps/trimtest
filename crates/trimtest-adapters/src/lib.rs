//! Per-ecosystem adapters and project detection.
mod cov;
mod dart;
mod dotnet;
mod elixir;
mod go;
mod js;
mod jsconfig;
mod jsrunners;
mod jvm;
mod php;
mod python;
mod ruby;
mod rust;
mod sql;
mod pbxproj;
mod swift;
mod xcode;
mod util;
mod zig;
mod android_instr;
mod detox;
mod maestro;
mod mobile;

use ignore::WalkBuilder;
use std::collections::BTreeMap;
use std::path::Path;
use trimtest_core::adapter::{join, normalize, under_root};
use trimtest_core::Adapter;

pub use js::Flavor;

fn read(abs: &Path, rel: &str, name: &str) -> String {
    std::fs::read_to_string(abs.join(rel).join(name)).unwrap_or_default()
}

/// Command prefix for a runner: explicit `[runner]` config first, then the project's lockfile.
fn runner_prefix(cfg: &trimtest_core::config::Config, kinds: &[&str], root: &Path, dir: &str, lockfiles: &[(&str, &[&str])]) -> Vec<String> {
    for k in kinds {
        if let Some(v) = cfg.runner.get(*k) {
            return trimtest_core::proc::split_runner_prefix(v);
        }
    }
    // Lockfile in the project dir or any ancestor up to the repo root.
    let mut d = dir.to_string();
    loop {
        for (file, prefix) in lockfiles {
            if root.join(&d).join(file).exists() {
                return prefix.iter().map(|s| s.to_string()).collect();
            }
        }
        if d.is_empty() {
            break;
        }
        d = trimtest_core::adapter::parent(&d).to_string();
    }
    Vec::new()
}

/// `project(":x").projectDir = file("modules/x")` overrides in settings.gradle(.kts): dir -> `:x`.
fn gradle_project_dirs(groovy: &str, kts: &str) -> BTreeMap<String, String> {
    let re = regex::Regex::new(r#"project\(\s*['"](:[\w:.-]+)['"]\s*\)\.projectDir\s*=\s*(?:new\s+)?(?:File|file)\(\s*['"]([^'"]+)['"]"#).unwrap();
    let mut out = BTreeMap::new();
    for text in [groovy, kts] {
        for c in re.captures_iter(text) {
            out.insert(c[2].trim_start_matches("./").trim_end_matches('/').to_string(), c[1].to_string());
        }
    }
    out
}

/// `pythonpath` entries and the doctest switch from pyproject.toml / pytest.ini / tox.ini / setup.cfg.
fn pytest_config(root: &Path, dir: &str, names: &[String]) -> (Vec<String>, bool) {
    let mut text = String::new();
    for n in ["pyproject.toml", "pytest.ini", "tox.ini", "setup.cfg"] {
        if names.iter().any(|x| x == n) {
            text.push_str(&read(root, dir, n));
            text.push('\n');
        }
    }
    let doctest = text.contains("--doctest-modules") || text.contains("doctest_modules");
    let mut paths = Vec::new();
    // pyproject: pythonpath = ["src", "lib"]   pytest.ini: pythonpath = src lib
    let re = regex::Regex::new(r"(?m)^\s*pythonpath\s*=\s*(\[[^\]]*\]|[^\n]*)").unwrap();
    let quoted = regex::Regex::new(r#"['"]([^'"]+)['"]"#).unwrap();
    for c in re.captures_iter(&text) {
        let v = &c[1];
        let items: Vec<String> = if v.trim_start().starts_with('[') { quoted.captures_iter(v).map(|q| q[1].to_string()).collect() } else { v.split_whitespace().map(String::from).collect() };
        for i in items {
            if let Some(p) = normalize(&join(dir, &i)) {
                paths.push(p);
            }
        }
    }
    (paths, doctest)
}

/// `name: my_app # comment` -> `my_app`
fn pubspec_name(spec: &str) -> String {
    spec.lines().find_map(|l| l.strip_prefix("name:")).map(|n| n.split('#').next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').to_string()).unwrap_or_default()
}

/// Path dependencies and pub-workspace members of a pubspec: (package name, repo-relative dir).
fn dart_local_packages(root: &Path, dir: &str, spec: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let nested = regex::Regex::new(r"(?m)^[ \t]+(\w+):[ \t]*\n[ \t]+path:[ \t]*(\S+)").unwrap();
    let inline = regex::Regex::new(r"(\w+):[ \t]*\{[^}]*path:[ \t]*([^,}\s]+)").unwrap();
    for c in nested.captures_iter(spec).chain(inline.captures_iter(spec)) {
        if let Some(d) = normalize(&join(dir, c[2].trim_matches(|ch| ch == '"' || ch == '\''))) {
            out.push((c[1].to_string(), d));
        }
    }
    // pub workspaces: `workspace:` lists member directories.
    if let Some(i) = spec.find("\nworkspace:") {
        for l in spec[i + 1..].lines().skip(1) {
            let t = l.trim();
            match t.strip_prefix("- ") {
                Some(m) => {
                    if let Some(d) = normalize(&join(dir, m.trim())) {
                        let name = pubspec_name(&read(root, &d, "pubspec.yaml"));
                        if !name.is_empty() {
                            out.push((name, d));
                        }
                    }
                }
                None if t.is_empty() || t.starts_with('#') => {}
                None => break,
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Globs of the assets, fonts and shaders a pubspec's `flutter:` section declares (repo-relative). A directory entry
/// (`assets/images/`) covers everything below it.
fn dart_assets(dir: &str, spec: &str) -> Vec<String> {
    let clean = |v: &str| v.split(" #").next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').to_string();
    let mut out: Vec<String> = Vec::new();
    let (mut in_flutter, mut section) = (false, "");
    for l in spec.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if !l.starts_with(' ') && !l.starts_with('\t') && !l.starts_with('-') {
            in_flutter = t.starts_with("flutter:");
            section = "";
            continue;
        }
        if !in_flutter {
            continue;
        }
        let item = t.strip_prefix("- ").map(str::trim).unwrap_or(t);
        let value = if let Some(k) = item.strip_suffix(':') {
            section = match k {
                "assets" => "assets",
                "shaders" => "shaders",
                "fonts" => "fonts",
                _ => "",
            };
            continue;
        } else if let Some(v) = item.strip_prefix("asset:").or_else(|| item.strip_prefix("path:")) {
            Some(clean(v))
        } else if t.starts_with("- ") && matches!(section, "assets" | "shaders") && !item.contains(": ") {
            Some(clean(item))
        } else {
            None
        };
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            let Some(p) = normalize(&join(dir, &v)) else { continue };
            if v.ends_with('/') {
                out.push(format!("{p}/**"));
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Local modules a Go module can import: `replace x => ../x` and `go.work` members.
fn go_local_modules(root: &Path, dir: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let module_of = |d: &str| read(root, d, "go.mod").lines().find_map(|l| l.trim().strip_prefix("module ").map(|m| m.trim().trim_matches('"').to_string()));
    let replace = regex::Regex::new(r"(?m)^\s*(?:replace\s+)?(\S+)(?:\s+v\S+)?\s*=>\s*(\.{1,2}[/\\]\S*)").unwrap();
    for c in replace.captures_iter(&read(root, dir, "go.mod")) {
        if let Some(d) = normalize(&join(dir, &c[2])) {
            out.push((c[1].to_string(), d));
        }
    }
    // go.work in the project dir or an ancestor
    let item = regex::Regex::new(r"(?m)^\s*(?:use\s+)?(\.{1,2}(?:[/\\]\S*)?)\s*$").unwrap();
    let mut d = dir.to_string();
    loop {
        let work = read(root, &d, "go.work");
        if !work.is_empty() {
            for c in item.captures_iter(&work) {
                if let Some(m) = normalize(&join(&d, &c[1])) {
                    if m != dir {
                        if let Some(name) = module_of(&m) {
                            out.push((name, m));
                        }
                    }
                }
            }
            break;
        }
        if d.is_empty() {
            break;
        }
        d = trimtest_core::adapter::parent(&d).to_string();
    }
    out.sort();
    out.dedup();
    out
}

/// Is `dir` (below `outer`) a workspace member of the `kind` project rooted at `outer`?
/// Kinds without a workspace notion always count as members, so their nested markers stay skipped.
fn is_member(root: &Path, kind: &str, outer: &str, dir: &str) -> bool {
    match kind {
        "jest" | "vitest" | "playwright" | "mocha" | "node-test" | "bun" | "deno" | "cypress" | "wdio" => jsconfig::workspace_packages(root, outer).iter().any(|p| p.dir == dir),
        "go" => go_local_modules(root, outer).iter().any(|(_, d)| d == dir),
        "python" => {
            let t = read(root, outer, "pyproject.toml");
            t.contains("tool.uv.workspace") || t.contains("tool.hatch.envs") || t.contains("tool.pdm") || t.contains("tool.poetry.packages")
        }
        _ => true,
    }
}

/// Find projects by marker files (package.json, Cargo.toml, go.mod, ...) up to a few levels deep.
pub fn detect(root: &Path, cfg: &trimtest_core::config::Config) -> Vec<Box<dyn Adapter>> {
    // dir -> file names present
    let mut markers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .max_depth(Some(cfg.max_depth.unwrap_or(6)))
        .follow_links(true)
        .filter_entry(|e| !trimtest_core::select::skip_entry(e))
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
    for pr in &cfg.project {
        let marker = match pr.kind.as_str() {
            "python" => "pyproject.toml",
            "js" => "package.json",
            "rust" => "Cargo.toml",
            "go" => "go.mod",
            "dart" => "pubspec.yaml",
            "jvm" => "pom.xml",
            "swift" => "Package.swift",
            "zig" => "build.zig",
            "patrol" => "pubspec.yaml",
            "maestro" => ".trimtest-maestro",
            "detox" => "package.json",
            "android-instrumented" => "build.gradle",
            "dotnet" => ".csproj",
            "elixir" => "mix.exs",
            "ruby" => "Gemfile",
            "php" => "composer.json",
            "sql" => sql::MARKER,
            other => {
                eprintln!("trimtest: warning: [[project]] kind `{other}` is not recognised (python, js, rust, go, dart, jvm, swift, zig, patrol, maestro, detox, android-instrumented, dotnet, elixir, ruby, php, sql)");
                continue;
            }
        };
        let dir = pr.dir.trim_matches('/').to_string();
        let names = markers.entry(dir).or_default();
        if !names.iter().any(|n| n == marker) {
            names.push(marker.to_string());
        }
    }
    let has = |names: &[String], pats: &[&str]| names.iter().any(|n| pats.iter().any(|p| trimtest_core::glob::matches(p, n)));

    let test_dir_re = regex::Regex::new(r#"testDir\s*:\s*(?:(?:path\.)?(?:join|resolve)\(\s*__dirname\s*,\s*)?['"`]([^'"`]+)['"`]"#).unwrap();
    let mut out: Vec<Box<dyn Adapter>> = Vec::new();
    let mut taken: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut claim = |kind: &'static str, dir: &str| -> bool {
        let list = taken.entry(kind).or_default();
        // A project nested under a claimed one is skipped only when it is a workspace member of it;
        // a separate project that happens to live below gets its own adapter.
        if list.iter().any(|r| under_root(r, dir) && (r == dir || is_member(root, kind, r, dir))) {
            return false;
        }
        list.push(dir.to_string());
        true
    };
    let strong_py: Vec<String> = markers
        .iter()
        .filter(|(_, n)| has(n, &["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini"]))
        .map(|(d, _)| d.clone())
        .collect();

    // `[[project]] kind = "patrol" | "maestro" | "detox" | "android-instrumented"` forces that adapter at `dir`.
    let forced = |kind: &str, dir: &str| cfg.project.iter().any(|p| p.kind == kind && p.dir.trim_matches('/') == dir);
    let mut maestro_roots: std::collections::BTreeSet<String> = Default::default();

    for (dir, names) in &markers {
        // Python
        // A lone conftest.py only makes a project when no real Python project config encloses or sits below it.
        let weak_py = !has(names, &["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini"]);
        let py_ok = has(names, &["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini"])
            || (names.iter().any(|n| n == "conftest.py") && weak_py && !strong_py.iter().any(|d| under_root(d, dir) || under_root(dir, d)));
        let py_ok = py_ok || has(names, &["unittest.cfg", "nose2.cfg"]);
        if py_ok && claim("python", dir) {
            out.push(Box::new({
                let (pythonpath, doctest) = pytest_config(root, dir, names);
                let runner = python::detect_runner(root, dir, &markers);
                python::Python { runner, root: dir.clone(), prefix: runner_prefix(cfg, runner.kinds(), root, dir, &[("uv.lock", &["uv", "run"]), ("poetry.lock", &["poetry", "run"])]), extra_roots: cfg.import_roots.iter().cloned().chain(pythonpath).collect(), doctest }
            }));
        }
        // JavaScript / TypeScript runners
        let has_pkg = names.iter().any(|n| n == "package.json");
        // Bun, Deno, Mocha, Cypress projects can exist without a package.json.
        if has_pkg || has(names, &["deno.json", "deno.jsonc", "bunfig.toml", ".mocharc.*", "cypress.config.*"]) {
            let pkg: serde_json::Value = serde_json::from_str(&read(root, dir, "package.json")).unwrap_or_default();
            let mut deps: Vec<String> = Vec::new();
            for k in ["dependencies", "devDependencies", "optionalDependencies"] {
                if let Some(o) = pkg[k].as_object() {
                    deps.extend(o.keys().cloned());
                }
            }
            let dep = |ns: &[&str]| deps.iter().any(|d| ns.contains(&d.as_str()));
            let jest = has_pkg && (dep(&["jest", "ts-jest", "babel-jest", "@jest/core"]) || has(names, &["jest.config.*"]));
            let vitest = has_pkg && (dep(&["vitest"]) || has(names, &["vitest.config.*", "vitest.workspace.*"]));
            let pw = has_pkg && (dep(&["@playwright/test"]) || has(names, &["playwright.config.*"]));
            let tsconfig = jsconfig::load_tsconfig(root, dir);
            let mut aliases = tsconfig.aliases.clone();
            aliases.extend(jsconfig::package_imports(root, dir));
            let workspace = jsconfig::workspace_packages(root, dir);
            // Member packages declare their own `#imports`; treat them as aliases too (over-approximate, never misses).
            for p in &workspace {
                if p.dir != *dir {
                    aliases.extend(jsconfig::package_imports(root, &p.dir));
                }
            }
            let extra_dirs: Vec<String> = workspace.iter().filter(|p| !under_root(dir, &p.dir)).map(|p| p.dir.clone()).collect();
            let rc = jsconfig::runner_config(root, dir, names);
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
                    eprintln!("trimtest: warning: no literal `testDir` in the Playwright config under `{}`; assuming e2e/ and tests/e2e/ (declare it as a string, or add [tests] globs)", if dir.is_empty() { "." } else { dir.as_str() });
                    e2e.extend(["e2e", "tests/e2e", "playwright"].iter().map(|d| join(dir, d)));
                    if !jest && !vitest {
                        e2e.push(join(dir, "tests"));
                    }
                }
            }
            // Detox (Jest-driven device e2e): its tests must not be handed to Jest/Vitest.
            if detox_present(&pkg, names, forced("detox", dir)) && !pw {
                e2e.extend(detox::e2e_dirs(dir, &detox_config_text(root, dir, names, &pkg)));
            }
            // Mocha, node:test, Bun, Deno, Cypress, WebdriverIO: detected from config, scripts and sources.
            let mut peers = jsrunners::detect(root, dir, names, &pkg, &deps, has_pkg);
            if peers.wdio_guess {
                eprintln!("trimtest: warning: no literal `specs` in the WebdriverIO config under `{}`; assuming test/specs/, e2e/ and *.e2e.* (declare it as a string array, or add [tests] globs)", if dir.is_empty() { "." } else { dir.as_str() });
            }
            let (deno_aliases, exact_imports) = jsrunners::deno_imports(root, dir, names);
            if peers.has(Flavor::Deno) {
                aliases.extend(deno_aliases);
            }
            let scripts: Vec<String> = pkg["scripts"].as_object().map(|o| o.values().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            for (flag, f) in [(jest, Flavor::Jest), (vitest, Flavor::Vitest), (pw, Flavor::Playwright)] {
                if flag {
                    peers.flavors.push(f);
                }
            }
            let new_flavors: Vec<Flavor> = peers.flavors.iter().copied().filter(|f| f.is_new()).collect();
            let lockfiles: &[(&str, &[&str])] = &[("pnpm-lock.yaml", &["pnpm", "exec"]), ("yarn.lock", &["yarn"]), ("bun.lock", &["bunx"]), ("bun.lockb", &["bunx"])];
            for (flag, flavor, kind) in [(jest, Flavor::Jest, "jest"), (vitest, Flavor::Vitest, "vitest"), (pw, Flavor::Playwright, "playwright")]
                .into_iter()
                .chain(new_flavors.iter().map(|f| (true, *f, match f { Flavor::Mocha => "mocha", Flavor::NodeTest => "node-test", Flavor::Bun => "bun", Flavor::Deno => "deno", Flavor::Cypress => "cypress", _ => "wdio" })))
            {
                if flag && claim(kind, dir) {
                    let mut setup_files = rc.setup_files.clone();
                    match flavor {
                        Flavor::Mocha => setup_files.extend(jsrunners::mocha_setup(root, dir, names, &pkg, &scripts)),
                        Flavor::NodeTest => setup_files.extend(jsrunners::node_setup(dir, &scripts)),
                        Flavor::Bun => setup_files.extend(jsrunners::bun_setup(root, dir)),
                        _ => {}
                    }
                    setup_files.sort();
                    setup_files.dedup();
                    // `bunx`/`pnpm exec` launchers are for npm-installed tools; node, bun and deno run directly.
                    let launcher_lock: &[(&str, &[&str])] = if matches!(flavor, Flavor::NodeTest | Flavor::Bun | Flavor::Deno) { &[] } else { lockfiles };
                    out.push(Box::new(js::Js { root: dir.clone(), flavor, e2e_dirs: e2e.clone(), aliases: aliases.clone(), base_url: tsconfig.base_url.clone(), workspace: workspace.clone(), extra_dirs: extra_dirs.clone(), test_globs: rc.test_globs.clone(), setup_files, peer_unit_runner: jest && vitest, prefix: runner_prefix(cfg, &[kind, "js"], root, dir, launcher_lock), peers: peers.clone(), exact_imports: exact_imports.clone() }));
                }
            }
        }
        if names.iter().any(|n| n == "package.json") {
            let pkg: serde_json::Value = serde_json::from_str(&read(root, dir, "package.json")).unwrap_or_default();
            if detox_present(&pkg, names, forced("detox", dir)) && claim("detox", dir) {
                let prefix = runner_prefix(cfg, &["detox", "js"], root, dir, &[("pnpm-lock.yaml", &["pnpm", "exec"]), ("yarn.lock", &["yarn"]), ("bun.lock", &["bunx"]), ("bun.lockb", &["bunx"])]);
                out.push(Box::new(detox::Detox { root: dir.clone(), e2e_dirs: detox::e2e_dirs(dir, &detox_config_text(root, dir, names, &pkg)), prefix }));
            }
        }
        // Rust
        if names.iter().any(|n| n == "Cargo.toml") && claim("rust", dir) {
            let mut crates = BTreeMap::new();
            for (d, ns) in &markers {
                if under_root(dir, d) && ns.iter().any(|n| n == "Cargo.toml") {
                    // Vendored crates are dependencies, not part of this project's tests.
                    if d.split('/').any(|c| c == "vendor") {
                        continue;
                    }
                    if let Some(info) = rust::parse_crate(&read(root, d, "Cargo.toml")) {
                        crates.insert(d.clone(), info);
                    }
                }
            }
            out.push(Box::new(rust::Rust { root: dir.clone(), crates, opaque: Default::default(), expr: Default::default() }));
        }
        // Go
        if names.iter().any(|n| n == "go.mod") && claim("go", dir) {
            let module = read(root, dir, "go.mod").lines().find_map(|l| l.trim().strip_prefix("module ").map(|m| m.trim().trim_matches('"').to_string())).unwrap_or_default();
            out.push(Box::new(go::Go { root: dir.clone(), module, local_modules: go_local_modules(root, dir) }));
        }
        // Dart / Flutter
        if names.iter().any(|n| n == "pubspec.yaml") {
            let spec = read(root, dir, "pubspec.yaml");
            let package = pubspec_name(&spec);
            let flutter = spec.contains("sdk: flutter");
            if claim("dart", dir) {
                let patrol = dart::patrol_config(root, dir, &spec).or_else(|| forced("patrol", dir).then(Default::default));
                let dart = dart::Dart { root: dir.clone(), package, flutter, local_packages: dart_local_packages(root, dir, &spec), assets: dart_assets(dir, &spec), patrol: patrol.clone() };
                out.push(Box::new(dart.clone()));
                if patrol.is_some() {
                    // Patrol tests run on a device through `patrol test`: a separate adapter over the same sources.
                    out.push(Box::new(dart::DartPatrol { dart, prefix: runner_prefix(cfg, &["patrol"], root, dir, &[]) }));
                }
            }
        }
        // JVM (Java + Kotlin)
        if has(names, &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]) && claim("jvm", dir) {
            // Maven wins when both exist (a pom.xml is the build; stray *.gradle files are not).
            let gradle = has(names, &["*.gradle", "*.gradle.kts"]) && !names.iter().any(|n| n == "pom.xml");
            // `gradlew.bat` / `mvnw.cmd` alone is enough on Windows, where the shell script is often absent.
            let wrapper = names.iter().any(|n| if gradle { n == "gradlew" || n == "gradlew.bat" } else { n == "mvnw" || n == "mvnw.cmd" });
            out.push(Box::new(jvm::Jvm { root: dir.clone(), gradle, wrapper, abs: root.join(dir), project_dirs: gradle_project_dirs(&read(root, dir, "settings.gradle"), &read(root, dir, "settings.gradle.kts")), files: Default::default(), opaque: Default::default(), own_agent: Default::default() }));
        }
        // SwiftPM
        if names.iter().any(|n| n == "Package.swift") && claim("swift", dir) {
            out.push(Box::new(swift::Swift { root: dir.clone(), abs: root.join(dir), targets: swift::parse_package(&read(root, dir, "Package.swift")) }));
        }
        // Xcode projects: `Foo.xcodeproj/project.pbxproj`, one adapter per project bundle.
        if dir.ends_with(".xcodeproj") && names.iter().any(|n| n == "project.pbxproj") && !dir.split('/').any(|c| matches!(c, "Carthage" | "Pods" | "SourcePackages" | "DerivedData")) && claim("xcode", dir) {
            let prefix = runner_prefix(cfg, &["xcode", "xcodebuild"], root, trimtest_core::adapter::parent(dir), &[]);
            let destination = std::env::var("TRIMTEST_XCODE_DESTINATION").ok().filter(|d| !d.trim().is_empty());
            match xcode::Xcode::load(root, dir, &markers, prefix, destination) {
                Some(x) => out.push(Box::new(x)),
                None => eprintln!("trimtest: warning: could not read `{dir}/project.pbxproj`; its tests are not tracked"),
            }
        }
        // Zig
        if names.iter().any(|n| n == "build.zig") && claim("zig", dir) {
            out.push(Box::new(zig::Zig { root: dir.clone() }));
        }
        // Maestro: flows live in `.maestro/` beside the app; each such folder is its own project.
        let maestro_root = if names.iter().any(|n| n == ".trimtest-maestro") { Some(dir.clone()) } else { maestro_root_of(dir) };
        if let Some(r) = maestro_root {
            if maestro_roots.insert(r.clone()) {
                out.push(Box::new(maestro::Maestro { root: r }));
            }
        }
        // Android instrumented tests (`src/androidTest`) of a Gradle project.
        let gradle_here = has(names, &["*.gradle", "*.gradle.kts"]) && !names.iter().any(|n| n == "pom.xml");
        if gradle_here && (markers.keys().any(|d| under_root(dir, d) && jvm::is_android_test(&format!("{d}/"))) || forced("android-instrumented", dir)) && claim("android-instrumented", dir) {
            let wrapper = names.iter().any(|n| n == "gradlew" || n == "gradlew.bat");
            out.push(Box::new(android_instr::AndroidInstr { jvm: jvm::Jvm { root: dir.clone(), gradle: true, wrapper, abs: root.join(dir), project_dirs: gradle_project_dirs(&read(root, dir, "settings.gradle"), &read(root, dir, "settings.gradle.kts")), files: Default::default(), opaque: Default::default(), own_agent: Default::default() } }));
        }
        // Elixir (ExUnit): the topmost mix.exs claims its umbrella children.
        if names.iter().any(|n| n == "mix.exs") && claim("elixir", dir) {
            out.push(Box::new(elixir::Elixir::load(root, dir, &markers)));
        }
        // Ruby (RSpec, Minitest)
        if let Some(r) = ruby::detect(root, dir, names, &markers, cfg) {
            if claim("ruby", dir) {
                out.push(Box::new(r));
            }
        }
        // PHP (PHPUnit, Pest)
        if let Some(p) = php::detect(root, dir, names, cfg) {
            if claim("php", dir) {
                out.push(Box::new(p));
            }
        }
    }
    // Behave: Gherkin features run by `python -m behave` (beside, or instead of, a pytest/unittest suite).
    // A marker-less project root (only `features/steps/` below it) never shows up in the loop above.
    for dir in python::behave_dirs(root, &markers) {
        if claim("behave", &dir) {
            let runner = python::PyRunner::Behave;
            out.push(Box::new(python::Python { runner, prefix: runner_prefix(cfg, runner.kinds(), root, &dir, &[("uv.lock", &["uv", "run"]), ("poetry.lock", &["poetry", "run"])]), root: dir, extra_roots: cfg.import_roots.clone(), doctest: false }));
        }
    }
    // .NET (xUnit/NUnit/MSTest): roots group projects that reference each other, so every edge stays inside one adapter.
    for dir in dotnet::roots(&markers, &|rel| std::fs::read_to_string(root.join(rel)).unwrap_or_default()) {
        if claim("dotnet", &dir) {
            out.push(Box::new(dotnet::Dotnet::load(root, &dir, &markers)));
        }
    }
    // SQL (pgTAP, psql scripts): detected last, so a plain script folder only counts when no other project shares its root.
    let others: Vec<String> = out.iter().map(|a| a.root().to_string()).collect();
    for dir in sql::roots(root, &markers, &others) {
        if claim("sql", &dir) {
            let prefix = runner_prefix(cfg, &["sql", "pg_prove", "psql"], root, &dir, &[]);
            out.push(Box::new(sql::Sql { root: dir, repo: root.to_path_buf(), prefix }));
        }
    }
    out
}

// ---- device-bound frameworks: helpers

/// The directory holding a `.maestro/` folder that `dir` is (or lies below).
fn maestro_root_of(dir: &str) -> Option<String> {
    let parts: Vec<&str> = dir.split('/').collect();
    let i = parts.iter().position(|p| *p == ".maestro")?;
    Some(parts[..i].join("/"))
}

/// Does this package.json directory use Detox: dependency, `detox` key, or a Detox config file?
fn detox_present(pkg: &serde_json::Value, names: &[String], forced: bool) -> bool {
    let dep = ["dependencies", "devDependencies"].iter().any(|k| pkg[*k].get("detox").is_some());
    forced || dep || pkg.get("detox").is_some() || names.iter().any(|n| n.starts_with(".detoxrc") || n.starts_with("detox.config."))
}

/// Text of every Detox configuration source (package.json `detox` key, `.detoxrc*`, `detox.config.*`).
fn detox_config_text(root: &Path, dir: &str, names: &[String], pkg: &serde_json::Value) -> String {
    let mut text = pkg.get("detox").map(|d| d.to_string()).unwrap_or_default();
    for n in names.iter().filter(|n| n.starts_with(".detoxrc") || n.starts_with("detox.config.")) {
        text.push('\n');
        text.push_str(&read(root, dir, n));
    }
    text
}
