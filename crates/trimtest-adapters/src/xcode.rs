//! Xcode projects (`*.xcodeproj`): Swift and Objective-C targets that SwiftPM does not describe, run with `xcodebuild test`.
//!
//! The target graph comes from `project.pbxproj`: which files each target compiles (build phases and Xcode 16 synchronised
//! folders), which targets it depends on, and which targets hold tests. Selection is target-level, like SwiftPM's: a change
//! to a file reaches the tests of every test target that builds, hosts or links the target containing it.
use crate::pbxproj::{self, Target};
use crate::swift::{fp_native, native_imports, objc_classes, objc_named_test_case, objc_test_method, resolve_header, swift_imports, swift_is_test, swift_types, NATIVE, SWIFT_STYLE};
use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent};
use trimtest_core::{hash_str, Adapter, Command, CoverageRun, Covered, Extracted, Index, Unit};
use trimtest_graph::swift_units;

/// Where a scheme lives, which decides the `xcodebuild` container flag.
#[derive(Clone, Debug, PartialEq)]
pub enum Container {
    Project,
    /// File name of the `.xcworkspace` beside the project.
    Workspace(String),
}

/// A shared scheme and the test targets it runs.
#[derive(Clone, Debug)]
pub struct Scheme {
    pub name: String,
    pub container: Container,
    pub tests: BTreeSet<String>,
    /// The test action (or its test plan) measures coverage of only some targets, so a recording misses the rest.
    pub restricts_coverage: bool,
}

/// Does the scheme's test action measure coverage of only the targets it names?
pub fn scheme_restricts_coverage(xml: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"onlyGenerateCoverageForSpecifiedTargets\s*=\s*"YES""#).unwrap()).is_match(xml)
}

/// Does an `.xctestplan` list the targets coverage is gathered for?
pub fn plan_restricts_coverage(json: &str) -> bool {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let restricted = |o: &serde_json::Value| o["codeCoverage"]["targets"].is_array();
    restricted(&v["defaultOptions"]) || v["testTargets"].as_array().is_some_and(|a| a.iter().any(|t| restricted(&t["testOptions"])))
}

/// `container:` paths of the test plans a scheme references.
fn plan_refs(xml: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<TestPlanReference\b[^>]*?reference\s*=\s*"container:([^"]+)""#).unwrap()).captures_iter(xml).map(|c| c[1].to_string()).collect()
}

/// Targets a scheme's test action runs: `<TestableReference>` entries that are not skipped, and the targets of a
/// referenced test plan (`plan_targets` reads one by its `container:` path).
pub fn scheme_tests(xml: &str, plan_targets: &dyn Fn(&str) -> Vec<String>) -> BTreeSet<String> {
    static REF: OnceLock<Regex> = OnceLock::new();
    static NAME: OnceLock<Regex> = OnceLock::new();
    static PLAN: OnceLock<Regex> = OnceLock::new();
    static SKIPPED: OnceLock<Regex> = OnceLock::new();
    let r = REF.get_or_init(|| Regex::new(r"(?s)<TestableReference\b(.*?)</TestableReference>").unwrap());
    let n = NAME.get_or_init(|| Regex::new(r#"BlueprintName\s*=\s*"([^"]+)""#).unwrap());
    let p = PLAN.get_or_init(|| Regex::new(r#"<TestPlanReference\b[^>]*?reference\s*=\s*"container:([^"]+)""#).unwrap());
    let skipped = SKIPPED.get_or_init(|| Regex::new(r#"skipped\s*=\s*"YES""#).unwrap());
    let mut out = BTreeSet::new();
    for c in r.captures_iter(xml) {
        let body = &c[1];
        let head = body.split('>').next().unwrap_or("");
        if skipped.is_match(head) {
            continue;
        }
        out.extend(n.captures_iter(body).map(|m| m[1].to_string()));
    }
    for c in p.captures_iter(xml) {
        out.extend(plan_targets(&c[1]));
    }
    out
}

/// Target names listed in an `.xctestplan` (JSON).
pub fn plan_test_targets(json: &str) -> Vec<String> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v["testTargets"].as_array().map(|a| a.iter().filter(|t| t["enabled"].as_bool().unwrap_or(true)).filter_map(|t| t["target"]["name"].as_str().map(String::from)).collect()).unwrap_or_default()
}

#[derive(Clone)]
pub struct Xcode {
    /// Directory (repo-relative, "" = repo root) that holds the `.xcodeproj`; `xcodebuild` runs here.
    pub root: String,
    /// Repo-relative path of the `.xcodeproj` bundle.
    pub proj: String,
    pub project: pbxproj::Project,
    pub schemes: Vec<Scheme>,
    /// Builds go through this workspace (CocoaPods) rather than the bare project.
    pub workspace: Option<String>,
    pub prefix: Vec<String>,
    /// `-destination` given by the user, for every platform.
    pub destination: Option<String>,
    /// The repository's absolute path, to read test sources when naming the classes to run.
    pub abs: PathBuf,
    /// `-collect-test-diagnostics ...`, or nothing (see [`diagnostics_args`]).
    pub diagnostics: Vec<String>,
}

/// After a failing test `xcodebuild` collects simulator diagnostics (`simctl diagnose`, which it allows ten minutes), and a
/// failing test is the normal outcome of a run that has found a change's effect: on a simulator that turned a 6 s failing run
/// into one of up to 10 minutes. trimtest reads the log and the result bundle, not those diagnostics, so it asks for none.
/// `TRIMTEST_XCODE_DIAGNOSTICS` (`on-failure`, `never`; empty = pass nothing) overrides it. `help` is `xcodebuild -help`:
/// Xcode 14 and older do not know the flag and would refuse every run.
pub fn diagnostics_args(env: Option<&str>, help: &str) -> Vec<String> {
    let value = match env {
        Some(v) if v.trim().is_empty() => return vec![],
        Some(v) => v.trim(),
        None => "never",
    };
    if help.contains("-collect-test-diagnostics") {
        vec!["-collect-test-diagnostics".into(), value.into()]
    } else {
        vec![]
    }
}

fn is_under(dir: &str, rel: &str) -> bool {
    rel.len() > dir.len() && rel.starts_with(dir) && rel.as_bytes()[dir.len()] == b'/'
}

impl Xcode {
    /// Read the project at `proj` (repo-relative `.xcodeproj` path). `None` when its `project.pbxproj` cannot be read.
    pub fn load(abs_root: &Path, proj: &str, markers: &BTreeMap<String, Vec<String>>, prefix: Vec<String>, destination: Option<String>) -> Option<Xcode> {
        let root = parent(proj).to_string();
        let text = std::fs::read_to_string(abs_root.join(proj).join("project.pbxproj")).ok()?;
        // A project that cannot be read is kept, failing closed: dropping it would leave its tests silently untracked.
        let read_file = |p: &str| std::fs::read_to_string(abs_root.join(p)).ok();
        let project = pbxproj::read_with(&text, &root, &read_file).unwrap_or_else(pbxproj::unreadable);
        let mut schemes = Vec::new();
        let names_in = |dir: &str| markers.get(dir).cloned().unwrap_or_default();
        let mut containers: Vec<(String, Container)> = vec![(format!("{proj}/xcshareddata/xcschemes"), Container::Project)];
        // Workspaces beside the project (not the one Xcode keeps inside the bundle).
        let mut workspace = None;
        for d in markers.keys() {
            if parent(d) == root && d.ends_with(".xcworkspace") && !d.contains(".xcodeproj/") {
                let w = d.rsplit('/').next().unwrap_or(d).to_string();
                containers.push((format!("{d}/xcshareddata/xcschemes"), Container::Workspace(w.clone())));
                // CocoaPods builds only through its workspace.
                if markers.get(&root).is_some_and(|n| n.iter().any(|f| f == "Podfile")) && w.trim_end_matches(".xcworkspace") == file_name(proj).trim_end_matches(".xcodeproj") {
                    workspace = Some(w);
                }
            }
        }
        for (dir, container) in containers {
            for f in names_in(&dir).iter().filter(|f| f.ends_with(".xcscheme")) {
                let xml = std::fs::read_to_string(abs_root.join(&dir).join(f)).unwrap_or_default();
                let plan = |p: &str| normalize(&join(&root, p)).map(|p| plan_test_targets(&std::fs::read_to_string(abs_root.join(p)).unwrap_or_default())).unwrap_or_default();
                let tests = scheme_tests(&xml, &plan);
                let restricts_coverage = scheme_restricts_coverage(&xml)
                    || plan_refs(&xml).iter().any(|p| normalize(&join(&root, p)).is_some_and(|p| plan_restricts_coverage(&std::fs::read_to_string(abs_root.join(p)).unwrap_or_default())));
                schemes.push(Scheme { name: f.trim_end_matches(".xcscheme").to_string(), container: container.clone(), tests, restricts_coverage });
            }
        }
        let help = std::process::Command::new("xcodebuild").arg("-help").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)).unwrap_or_default();
        let diagnostics = diagnostics_args(std::env::var("TRIMTEST_XCODE_DIAGNOSTICS").ok().as_deref(), &help);
        Some(Xcode { root, proj: proj.to_string(), project, schemes, workspace, prefix, destination, abs: abs_root.to_path_buf(), diagnostics })
    }

    fn member(t: &Target, rel: &str) -> bool {
        // A file reference may be a directory (`Assets.xcassets`, a `.bundle`): everything below it belongs too.
        if t.files.contains(rel) || t.files.iter().any(|d| is_under(d, rel)) {
            return true;
        }
        t.folders.iter().any(|(dir, except)| is_under(dir, rel) && !except.contains(rel) && !except.iter().any(|d| is_under(d, rel)))
    }

    fn targets_of(&self, rel: &str) -> Vec<&Target> {
        self.project.targets.iter().filter(|t| Self::member(t, rel)).collect()
    }

    fn target(&self, name: &str) -> Option<&Target> {
        self.project.targets.iter().find(|t| t.name == name)
    }

    /// The target and everything it is built after, hosted by or linked against.
    fn closure(&self, start: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![start.to_string()];
        while let Some(n) = todo.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            if let Some(t) = self.target(&n) {
                todo.extend(t.deps.iter().cloned());
            }
        }
        seen
    }

    fn is_test_target(t: &Target) -> bool {
        t.unit_test || t.ui_test
    }

    /// A scheme that runs the test target `t`.
    fn scheme_for(&self, t: &str) -> Option<&Scheme> {
        self.schemes.iter().find(|s| s.tests.contains(t))
    }

    fn container_args(&self, s: &Scheme) -> Vec<String> {
        match (&s.container, &self.workspace) {
            (_, Some(w)) | (Container::Workspace(w), None) => vec!["-workspace".into(), w.clone()],
            (Container::Project, None) => vec!["-project".into(), file_name(&self.proj).to_string()],
        }
    }

    /// `-destination` for a test target: the user's, else this machine for macOS, else an installed simulator.
    fn destination_for(&self, t: &Target) -> Vec<String> {
        let dest = self.destination.clone().or_else(|| match t.sdk.as_str() {
            "macosx" => Some("platform=macOS".to_string()),
            sdk => simulator_destination(sdk),
        });
        dest.map(|d| vec!["-destination".into(), d]).unwrap_or_default()
    }

    /// `-only-testing:` identifiers naming the tests of `file`, inside test target `t`. A file whose classes cannot be
    /// read selects its whole target, which is more than needed and so still sound.
    fn only_testing(&self, t: &str, file: &str) -> Vec<String> {
        let src = std::fs::read_to_string(self.abs.join(file)).unwrap_or_default();
        let names = if matches!(ext(file), "m" | "mm") { objc_classes(&src) } else { swift_types(&src) };
        if names.is_empty() {
            vec![format!("-only-testing:{t}")]
        } else {
            names.iter().map(|n| format!("-only-testing:{t}/{n}")).collect()
        }
    }

    /// One `xcodebuild test` per scheme: the scheme, and the `-only-testing` filters of the tests it runs.
    fn commands(&self, tests: &[String], all: bool, extra: &[String]) -> Vec<Command> {
        // scheme name -> (scheme, target -> filters; empty = the whole target)
        let mut plan: BTreeMap<String, (&Scheme, BTreeMap<String, BTreeSet<String>>)> = BTreeMap::new();
        if self.project.unreadable {
            // The targets are unknown: every scheme runs whole.
            return self
                .schemes
                .iter()
                .map(|s| {
                    let mut argv = self.prefix.clone();
                    argv.extend(["xcodebuild".to_string(), "test".to_string()]);
                    argv.extend(self.container_args(s));
                    argv.extend(["-scheme".to_string(), s.name.clone()]);
                    if let Some(d) = &self.destination {
                        argv.extend(["-destination".to_string(), d.clone()]);
                    }
                    argv.extend(self.diagnostics.iter().cloned());
                    argv.extend(extra.iter().cloned());
                    Command { cwd: self.root.clone(), argv }
                })
                .collect();
        }
        if all {
            for t in self.project.targets.iter().filter(|t| Self::is_test_target(t)) {
                if let Some(s) = self.scheme_for(&t.name) {
                    plan.entry(s.name.clone()).or_insert((s, BTreeMap::new())).1.entry(t.name.clone()).or_default();
                }
            }
        } else {
            for test in tests {
                for t in self.targets_of(test).into_iter().filter(|t| Self::is_test_target(t)) {
                    let Some(s) = self.scheme_for(&t.name) else { continue };
                    let e = plan.entry(s.name.clone()).or_insert((s, BTreeMap::new())).1.entry(t.name.clone()).or_default();
                    e.extend(self.only_testing(&t.name, test));
                }
            }
        }
        plan.into_values()
            .map(|(s, targets)| {
                let mut argv = self.prefix.clone();
                argv.extend(["xcodebuild".to_string(), "test".to_string()]);
                argv.extend(self.container_args(s));
                argv.extend(["-scheme".to_string(), s.name.clone()]);
                // One destination per command: the first test target's platform (a scheme normally covers one).
                if let Some(t) = targets.keys().find_map(|n| self.target(n)) {
                    argv.extend(self.destination_for(t));
                }
                for (name, filters) in &targets {
                    // A target with no filter in a partial run still needs one to run in full; in `all` it runs unfiltered.
                    if !all {
                        if filters.is_empty() {
                            argv.push(format!("-only-testing:{name}"));
                        }
                        argv.extend(filters.iter().cloned());
                    }
                }
                argv.extend(self.diagnostics.iter().cloned());
                argv.extend(extra.iter().cloned());
                Command { cwd: self.root.clone(), argv }
            })
            .collect()
    }
}

/// An installed simulator for an SDK (`iphoneos`, `appletvos`, `watchos`, `xros`): a booted one first, else the newest runtime.
fn simulator_destination(sdk: &str) -> Option<String> {
    let (key, name) = match sdk {
        "iphoneos" | "iphonesimulator" => ("iOS", "iOS Simulator"),
        "appletvos" | "appletvsimulator" => ("tvOS", "tvOS Simulator"),
        "watchos" | "watchsimulator" => ("watchOS", "watchOS Simulator"),
        "xros" | "xrsimulator" | "visionos" => ("xrOS", "visionOS Simulator"),
        _ => return None,
    };
    let out = trimtest_core::proc::output_with_timeout(std::process::Command::new("xcrun").args(["simctl", "list", "devices", "available", "-j"]), std::time::Duration::from_secs(30)).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let mut best: Option<(bool, String, String)> = None;
    for (runtime, devices) in v["devices"].as_object()? {
        // `com.apple.CoreSimulator.SimRuntime.iOS-18-4`; visionOS runtimes are named `xrOS`.
        let tail = runtime.rsplit('.').next().unwrap_or("");
        if !tail.starts_with(&format!("{key}-")) && !(key == "xrOS" && tail.starts_with("visionOS-")) {
            continue;
        }
        for d in devices.as_array()? {
            let (Some(id), Some(dev)) = (d["udid"].as_str(), d["name"].as_str()) else { continue };
            // Phones and TVs and watches and headsets; an iPad works too but an iPhone is the common target.
            if key == "iOS" && !dev.starts_with("iPhone") {
                continue;
            }
            let booted = d["state"].as_str() == Some("Booted");
            let cand = (booted, tail.to_string(), id.to_string());
            if best.as_ref().is_none_or(|b| (cand.0, &cand.1) > (b.0, &b.1)) {
                best = Some(cand);
            }
        }
    }
    best.map(|(_, _, id)| format!("platform={name},id={id}"))
}

/// Executed lines of one file from `xccov view --archive --file`: lines are `N: count`, `*` for lines with no code.
fn xccov_lines(text: &str) -> BTreeSet<u32> {
    text.lines().filter_map(|l| l.split_once(": ")).filter(|(_, c)| c.trim().parse::<u64>().map(|n| n > 0).unwrap_or(false)).filter_map(|(n, _)| n.trim().parse().ok()).collect()
}

fn xccov(args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let o = std::process::Command::new("xcrun").arg("xccov").args(args).output()?;
    anyhow::ensure!(o.status.success(), "xccov {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    Ok(o.stdout)
}

/// What an `xccov` report says was executed. `unmapped` when nothing was (the filter matched no test, so nothing was
/// measured) or when the scheme measures only some targets: either way the report cannot prove what the test did not reach.
fn report_coverage(report: &serde_json::Value, root: &Path, restricted: bool, lines_of: &dyn Fn(&str) -> anyhow::Result<BTreeSet<u32>>) -> anyhow::Result<Covered> {
    anyhow::ensure!(report["targets"].is_array(), "xcodebuild produced no coverage report");
    let mut cov = Covered::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for t in report["targets"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        for f in t["files"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            let (Some(path), covered, executable) = (f["path"].as_str(), f["coveredLines"].as_u64().unwrap_or(0), f["executableLines"].as_u64().unwrap_or(0)) else { continue };
            let Some(rel) = crate::cov::to_repo_rel(root, root, path) else { continue };
            if executable == 0 {
                cov.opaque.insert(rel.clone());
            }
            if covered > 0 {
                cov.files.insert(rel.clone());
                if seen.insert(path.to_string()) {
                    cov.lines.entry(rel).or_default().extend(lines_of(path)?);
                }
            }
        }
    }
    cov.unmapped = restricted || cov.files.is_empty();
    Ok(cov)
}

impl Adapter for Xcode {
    fn name(&self) -> String {
        format!("xcode@{}", self.proj)
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        !self.targets_of(rel).is_empty()
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        match ext(rel) {
            "swift" => fp_clike(src, &SWIFT_STYLE),
            "modulemap" => hash_str(src),
            e if NATIVE.contains(&e) => fp_native(rel, src),
            _ => hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let targets = self.targets_of(rel);
        let mut imports: BTreeSet<String> = match ext(rel) {
            "swift" => swift_imports(src),
            e if NATIVE.contains(&e) => native_imports(src),
            _ => BTreeSet::new(),
        };
        // `self:` is SwiftPM's spelling; here a module is a target.
        imports.remove("self:");
        let in_tests = targets.iter().any(|t| Self::is_test_target(t));
        for t in &targets {
            // A test bundle runs against its host app, the targets it depends on and what it links: all of them.
            let reach = if Self::is_test_target(t) { self.closure(&t.name) } else { BTreeSet::from([t.name.clone()]) };
            imports.extend(reach.into_iter().map(|n| format!("tgt:{n}")));
        }
        let is_test = in_tests
            && match ext(rel) {
                "swift" => swift_is_test(src),
                "m" | "mm" => objc_test_method().is_match(src) || objc_named_test_case().is_match(src),
                _ => false,
            };
        Extracted { imports: imports.into_iter().collect(), provides: vec![], is_test, reads: vec![] }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if let Some(path) = spec.strip_prefix("hdr:") {
            return resolve_header(from, path, idx);
        }
        if let Some(name) = spec.strip_prefix("tgt:") {
            let Some(t) = self.target(name) else { return vec![] };
            return idx.files.iter().filter(|f| Self::member(t, f)).cloned().collect();
        }
        let Some(m) = spec.strip_prefix("mod:") else { return vec![] };
        let mut out = BTreeSet::new();
        for t in self.project.targets.iter().filter(|t| t.module == m || t.name == m) {
            out.extend(idx.files.iter().filter(|f| Self::member(t, f)).cloned());
        }
        out.into_iter().collect()
    }
    fn full_run_triggers(&self) -> Vec<String> {
        // Anything that changes how targets build or which tests a scheme runs, without being source.
        let mut t: Vec<String> = [
            join(&self.proj, "project.pbxproj"),
            "*.xcconfig".into(),
            "*.xctestplan".into(),
            "*.xcscheme".into(),
            "Info.plist".into(),
            "*.entitlements".into(),
            "Podfile.lock".into(),
            "Package.resolved".into(),
            "*.xcprivacy".into(),
        ]
        .to_vec();
        // Without a readable project nothing is known about what a file builds into; another project's targets are
        // built from files this one does not list.
        if self.project.unreadable {
            t.push("**".into());
        }
        t.extend(self.project.external.iter().map(|p| if p.is_empty() { "**".to_string() } else { format!("{p}/**") }));
        // A local Swift package is built by Xcode but described to SwiftPM: its files are not in this graph.
        t.extend(self.project.local_packages.iter().map(|p| if p.is_empty() { "**".to_string() } else { format!("{p}/**") }));
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        self.commands(tests, all, &[])
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        tests.iter().filter(|t| !self.targets_of(t).iter().any(|tt| Self::is_test_target(tt) && self.scheme_for(&tt.name).is_some())).cloned().collect()
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "swift" {
            return None;
        }
        Some(swift_units(src)?.into_iter().map(crate::util::raw_unit).collect())
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        crate::util::re(&RE, r"\bProcess\(\)|\bNSTask\b|posix_spawn|\bPipe\(\)|\bNSPipe\b|\bpopen\(|\bsystem\(|\bfork\(|\bexecv[pe]?\(").is_match(src)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        tool_output(&["xcodebuild", "-version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        if !matches!(ext(test), "swift" | "m" | "mm") {
            return None;
        }
        let bundle: PathBuf = scratch.join("run.xcresult");
        let extra = vec!["-enableCodeCoverage".to_string(), "YES".to_string(), "-resultBundlePath".to_string(), bundle.to_string_lossy().into_owned()];
        let steps: Vec<(Command, Vec<(String, String)>)> = self.commands(&[test.to_string()], false, &extra).into_iter().map(|c| (c, vec![])).collect();
        if steps.is_empty() {
            return None;
        }
        // A scheme that measures only some targets leaves the rest of what the test ran unrecorded.
        let restricted = self.targets_of(test).iter().filter(|t| Self::is_test_target(t)).filter_map(|t| self.scheme_for(&t.name)).any(|s| s.restricts_coverage);
        let (root, clean, parse_bundle) = (abs_root.to_path_buf(), bundle.clone(), bundle);
        Some(CoverageRun {
            // xcodebuild refuses to write over an existing result bundle.
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&clean);
            }),
            steps,
            parse: Box::new(move || {
                let b = parse_bundle.to_string_lossy().into_owned();
                let report: serde_json::Value = serde_json::from_slice(&xccov(&["view", "--report", "--json", &b])?)?;
                report_coverage(&report, &root, restricted, &|path| Ok(xccov_lines(&String::from_utf8_lossy(&xccov(&["view", "--archive", "--file", path, &b])?))))
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xcode(targets: Vec<Target>) -> Xcode {
        Xcode {
            root: String::new(),
            proj: "App.xcodeproj".into(),
            project: pbxproj::Project { targets, ..Default::default() },
            schemes: vec![],
            workspace: None,
            prefix: vec![],
            destination: None,
            abs: PathBuf::new(),
            diagnostics: vec![],
        }
    }

    fn target(name: &str, files: &[&str], deps: &[&str], test: bool) -> Target {
        Target {
            name: name.into(),
            module: name.into(),
            unit_test: test,
            deps: deps.iter().map(|s| s.to_string()).collect(),
            files: files.iter().map(|s| s.to_string()).collect(),
            sdk: "macosx".into(),
            ..Default::default()
        }
    }

    fn idx(files: &[&str]) -> Index {
        let mut i = Index::default();
        i.files.extend(files.iter().map(|s| s.to_string()));
        i
    }

    #[test]
    fn schemes_list_the_test_targets_they_run() {
        let xml = r#"<Scheme><TestAction><Testables>
          <TestableReference skipped = "NO"><BuildableReference BlueprintName = "AppTests"/></TestableReference>
          <TestableReference skipped = "YES"><BuildableReference BlueprintName = "Disabled"/></TestableReference>
          </Testables><TestPlans><TestPlanReference reference = "container:Plans/All.xctestplan" default = "YES"/></TestPlans></TestAction></Scheme>"#;
        let plan = |p: &str| if p == "Plans/All.xctestplan" { vec!["PlanTests".to_string()] } else { vec![] };
        assert_eq!(scheme_tests(xml, &plan), BTreeSet::from(["AppTests".to_string(), "PlanTests".to_string()]));
        let json = r#"{"testTargets":[{"target":{"name":"A"}},{"enabled":false,"target":{"name":"Off"}}]}"#;
        assert_eq!(plan_test_targets(json), vec!["A"]);
    }

    #[test]
    fn a_test_file_reaches_its_host_dependencies_and_resources() {
        let x = xcode(vec![
            target("App", &["App/A.swift", "App/Assets.xcassets"], &["Core"], false),
            target("Core", &["Core/C.swift"], &[], false),
            target("AppTests", &["Tests/ATests.swift"], &["App"], true),
            target("Other", &["O/O.swift"], &[], false),
        ]);
        let t = x.extract("Tests/ATests.swift", "import XCTest\n@testable import App\nfinal class ATests: XCTestCase {}\n");
        assert!(t.is_test);
        for want in ["tgt:AppTests", "tgt:App", "tgt:Core", "mod:App"] {
            assert!(t.imports.contains(&want.to_string()), "{want} in {:?}", t.imports);
        }
        assert!(!t.imports.contains(&"tgt:Other".to_string()), "an unrelated target is not reached");
        let files = ["App/A.swift", "App/Assets.xcassets/Contents.json", "Core/C.swift", "Tests/ATests.swift", "O/O.swift"];
        let i = idx(&files);
        assert_eq!(
            x.resolve("Tests/ATests.swift", "tgt:App", &i),
            vec!["App/Assets.xcassets/Contents.json", "App/A.swift"].into_iter().map(String::from).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>()
        );
        assert!(x.owns("App/Assets.xcassets/Contents.json"), "files inside a member directory belong to the target");
        assert!(!x.owns("Elsewhere/X.swift"), "a source no target builds cannot affect a test");
    }

    #[test]
    fn a_source_file_reaches_only_its_own_target_and_what_it_imports() {
        let x = xcode(vec![target("App", &["App/A.swift"], &["Core"], false), target("Core", &["Core/C.swift"], &[], false)]);
        let e = x.extract("App/A.swift", "import Core\nimport Foundation\n");
        assert!(e.imports.contains(&"tgt:App".to_string()) && e.imports.contains(&"mod:Core".to_string()));
        assert!(!e.imports.contains(&"tgt:Core".to_string()), "reached through the import, which names the module");
        assert!(!e.is_test);
        assert_eq!(x.resolve("App/A.swift", "mod:Core", &idx(&["Core/C.swift", "App/A.swift"])), vec!["Core/C.swift"]);
    }

    #[test]
    fn synchronized_folders_honour_membership_exceptions() {
        let mut t = target("App", &[], &[], false);
        t.folders = vec![("App".into(), BTreeSet::from(["App/Info.plist".to_string(), "App/Generated".to_string()]))];
        let x = xcode(vec![t]);
        assert!(x.owns("App/Sources/A.swift") && x.owns("App/Sub/B.m"));
        assert!(!x.owns("App/Info.plist"), "an excluded file is not compiled into the target");
        assert!(!x.owns("App/Generated/G.swift"), "nor is anything below an excluded folder");
        assert!(!x.owns("AppTwo/A.swift"), "a sibling directory with a shared prefix is not inside the folder");
    }

    #[test]
    fn objective_c_tests_and_headers_work_like_swiftpm() {
        let x = xcode(vec![target("App", &["App/A.m", "App/A.h"], &[], false), target("AppTests", &["Tests/ATests.m"], &["App"], true)]);
        assert!(x.extract("Tests/ATests.m", "#import \"A.h\"\n@implementation ATests\n- (void)testIt {}\n@end\n").is_test);
        assert!(!x.extract("App/A.m", "@implementation A\n- (void)testIt {}\n@end\n").is_test, "a source target holds no tests");
        assert!(x.extract("Tests/ATests.m", "#import \"A.h\"\n").imports.contains(&"hdr:A.h".to_string()));
        assert_eq!(x.resolve("Tests/ATests.m", "hdr:A.h", &idx(&["App/A.h", "Tests/ATests.m"])), vec!["App/A.h"]);
    }

    fn scheme(name: &str, tests: &[&str]) -> Scheme {
        Scheme { name: name.into(), container: Container::Project, tests: tests.iter().map(|s| s.to_string()).collect(), restricts_coverage: false }
    }

    #[test]
    fn runs_filter_by_class_per_scheme_and_report_tests_no_scheme_runs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Tests")).unwrap();
        std::fs::write(dir.path().join("Tests/ATests.swift"), "final class ATests: XCTestCase {}\nfinal class MoreTests: XCTestCase {}\n").unwrap();
        std::fs::write(dir.path().join("Tests/B.m"), "@implementation BTests\n@end\n").unwrap();
        let mut x = xcode(vec![target("AppTests", &["Tests/ATests.swift"], &[], true), target("KitTests", &["Tests/B.m"], &[], true), target("LostTests", &["Tests/L.swift"], &[], true)]);
        x.destination = Some("platform=macOS".into());
        x.abs = dir.path().to_path_buf();
        x.schemes = vec![scheme("App", &["AppTests"]), scheme("Kit", &["KitTests"])];
        let tests = ["Tests/ATests.swift".to_string(), "Tests/B.m".to_string(), "Tests/L.swift".to_string()];
        let cmds = x.commands(&tests, false, &[]);
        assert_eq!(cmds.len(), 2);
        assert_eq!(
            cmds[0].argv,
            ["xcodebuild", "test", "-project", "App.xcodeproj", "-scheme", "App", "-destination", "platform=macOS", "-only-testing:AppTests/ATests", "-only-testing:AppTests/MoreTests"]
        );
        assert!(cmds[1].argv.contains(&"-only-testing:KitTests/BTests".to_string()));
        assert_eq!(x.unrunnable(&tests), vec!["Tests/L.swift"], "a test no scheme runs is reported, not dropped");
        // A full run is one command per scheme, unfiltered.
        let all = x.commands(&[], true, &[]);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|c| !c.argv.iter().any(|a| a.starts_with("-only-testing"))));
    }

    #[test]
    fn failing_runs_do_not_wait_for_simulator_diagnostics() {
        let help = "  -collect-test-diagnostics on-failure|never|always";
        assert_eq!(diagnostics_args(None, help), ["-collect-test-diagnostics", "never"]);
        assert_eq!(diagnostics_args(Some("on-failure"), help), ["-collect-test-diagnostics", "on-failure"], "the override wins");
        assert!(diagnostics_args(Some(""), help).is_empty(), "an empty override passes nothing");
        assert!(diagnostics_args(None, "Usage: xcodebuild [-project name]").is_empty(), "an Xcode that lacks the flag would refuse the run");
        // The flag rides on every command, after the destination and filters.
        let mut x = xcode(vec![target("T", &["T/a.swift"], &[], true)]);
        x.schemes = vec![scheme("S", &["T"])];
        x.destination = Some("platform=macOS".into());
        x.diagnostics = diagnostics_args(None, help);
        let argv = &x.commands(&["T/a.swift".to_string()], false, &["-enableCodeCoverage".to_string(), "YES".to_string()])[0].argv;
        let at = |a: &str| argv.iter().position(|x| x == a).unwrap();
        assert!(at("-collect-test-diagnostics") > at("-only-testing:T") && at("-collect-test-diagnostics") < at("-enableCodeCoverage"), "{argv:?}");
    }

    #[test]
    fn xccov_line_output_lists_only_executed_lines() {
        assert_eq!(xccov_lines("1: *\n2: 1\n3: 4\n4: 0\n"), BTreeSet::from([2, 3]));
    }

    #[test]
    fn changes_outside_source_force_a_full_run() {
        let mut x = xcode(vec![]);
        x.project.local_packages = vec!["Packages/Kit".into()];
        let t = x.full_run_triggers();
        for want in ["App.xcodeproj/project.pbxproj", "*.xcconfig", "*.xctestplan", "Packages/Kit/**"] {
            assert!(t.iter().any(|g| g == want), "{want} in {t:?}");
        }
    }

    #[test]
    fn another_projects_targets_force_a_full_run_of_their_files() {
        let mut x = xcode(vec![]);
        x.project.external = vec!["Lib".into()];
        assert!(x.full_run_triggers().iter().any(|g| g == "Lib/**"));
        x.project.external = vec![String::new()];
        assert!(x.full_run_triggers().iter().any(|g| g == "**"), "an unknown location could be anywhere");
    }

    #[test]
    fn an_unreadable_project_runs_every_scheme_and_every_change_triggers_it() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("App.xcodeproj");
        std::fs::create_dir_all(proj.join("xcshareddata/xcschemes")).unwrap();
        std::fs::write(proj.join("project.pbxproj"), "{ objects = { broken").unwrap();
        std::fs::write(proj.join("xcshareddata/xcschemes/App.xcscheme"), r#"<TestableReference><BuildableReference BlueprintName = "AppTests"/></TestableReference>"#).unwrap();
        let markers = BTreeMap::from([("App.xcodeproj/xcshareddata/xcschemes".to_string(), vec!["App.xcscheme".to_string()])]);
        let mut x = Xcode::load(dir.path(), "App.xcodeproj", &markers, vec![], Some("platform=macOS".into())).expect("an unreadable project is kept, failing closed");
        x.diagnostics.clear();
        assert!(x.project.unreadable);
        assert!(x.full_run_triggers().iter().any(|g| g == "**"));
        let all = x.commands(&[], true, &[]);
        assert_eq!(all.len(), 1, "every scheme runs");
        assert!(all[0].argv.contains(&"App".to_string()) && !all[0].argv.iter().any(|a| a.starts_with("-only-testing")));
    }

    #[test]
    fn schemes_that_restrict_coverage_are_seen() {
        assert!(scheme_restricts_coverage(r#"<TestAction codeCoverageEnabled = "YES" onlyGenerateCoverageForSpecifiedTargets = "YES">"#));
        assert!(!scheme_restricts_coverage(r#"<TestAction codeCoverageEnabled = "YES">"#));
        assert!(plan_restricts_coverage(r#"{"defaultOptions":{"codeCoverage":{"targets":[{"name":"App"}]}},"testTargets":[]}"#));
        assert!(!plan_restricts_coverage(r#"{"defaultOptions":{"codeCoverage":true},"testTargets":[]}"#));
    }

    #[test]
    fn a_recording_that_ran_nothing_or_saw_too_little_is_unmapped() {
        let report = |files: &str| -> serde_json::Value { serde_json::from_str(&format!(r#"{{"targets":[{{"files":[{files}]}}]}}"#)).unwrap() };
        let root = Path::new("/r");
        let lines = |_: &str| -> anyhow::Result<BTreeSet<u32>> { Ok(BTreeSet::from([1])) };
        let hit = r#"{"path":"/r/App/A.swift","coveredLines":3,"executableLines":4}"#;
        let ok = report_coverage(&report(hit), root, false, &lines).unwrap();
        assert!(!ok.unmapped && ok.files.contains("App/A.swift"));
        let none = report_coverage(&report(r#"{"path":"/r/App/A.swift","coveredLines":0,"executableLines":4}"#), root, false, &lines).unwrap();
        assert!(none.unmapped, "no test ran: nothing was measured");
        assert!(report_coverage(&report(hit), root, true, &lines).unwrap().unmapped, "the scheme measures only some targets");
        assert!(report_coverage(&serde_json::json!({}), root, false, &lines).is_err());
    }
}
