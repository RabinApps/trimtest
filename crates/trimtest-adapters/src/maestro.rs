//! Maestro: YAML flows under `.maestro/` driven against an app on a device or emulator. Static graph only
//! (no recording): `runFlow`/`runScript` edges link flows to the flows and scripts they use, a changed workspace
//! config runs everything, and app code that no flow names is reported as unobserved (use `[map]` to link it).
use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use trimtest_core::{hash_str, Adapter, Command, Extracted, Index};

pub struct Maestro {
    /// Directory holding the `.maestro/` folder (its flows run with this as the working directory).
    pub root: String,
}

impl Maestro {
    fn flow_dir(&self) -> String {
        join(&self.root, ".maestro")
    }
}

/// The directory an interpolated path certainly sits in: its text before the first `$`, cut at any glob metacharacter,
/// then up to the last `/` (`flows/${LANG}.yaml` gives `flows`). Empty when no directory is literal.
fn literal_dir(path: &str) -> &str {
    let before = path.split('$').next().unwrap_or("");
    let literal = before.split(['*', '?', '[', ']', '{', '}']).next().unwrap_or("");
    literal.rfind('/').map_or("", |i| &literal[..i])
}

/// Import spec for every file under a literal directory, relative to the importing flow. A computed `runFlow` may load
/// any of them, and each may load more (a subflow's scripts), so the parent imports the whole directory and the
/// import walk reaches its dependencies. This needs no app header on the subflow.
const DIR_SPEC: &str = "dir:";

/// A command that takes a path: its line starts with one of the path keys, or is a bare list item.
fn path_command_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^\s*(?:-\s*)?(?:runFlow|runScript|file|path|file_path|addMedia)\s*:|^\s*-\s*['"]?\$"#).unwrap())
}

fn is_config(rel: &str) -> bool {
    matches!(file_name(rel), "config.yaml" | "config.yml")
}

/// A flow starts with `appId:` (optionally `url:` for web flows) before the `---` separator.
fn has_header(src: &str) -> bool {
    let head = src.split("\n---").next().unwrap_or(src);
    head.lines().any(|l| l.starts_with("appId:") || l.starts_with("url:"))
}

/// A web flow starts with `url:` and has no `appId:`: Maestro runs it in a browser.
fn is_web_flow(src: &str) -> bool {
    let head = src.split("\n---").next().unwrap_or(src);
    head.lines().any(|l| l.starts_with("url:")) && !head.lines().any(|l| l.starts_with("appId:"))
}

impl Adapter for Maestro {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "maestro".into()
        } else {
            format!("maestro@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        matches!(ext(rel), "yaml" | "yml" | "js") && under_root(&self.flow_dir(), rel) && rel.len() > self.flow_dir().len() + 1
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        // YAML comments and blank lines carry no meaning; everything else (indentation included) does. A `#` line in
        // a `.js` script can be a private field or a shebang-like line of code, so scripts only drop blank lines.
        let yaml = ext(rel) != "js";
        let body: Vec<&str> = src.lines().map(str::trim_end).filter(|l| !l.trim_start().is_empty() && !(yaml && l.trim_start().starts_with('#'))).collect();
        hash_str(&body.join("\n"))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static FILE: OnceLock<Regex> = OnceLock::new();
        // `runFlow: a.yaml`, `file: a.yaml`, `runScript: s.js`, `addMedia:` list items, `path:`, quoted or not.
        let file = FILE.get_or_init(|| {
            Regex::new(r#"(?m)^\s*(?:-\s*)?(?:runFlow|runScript|file|path|file_path|addMedia)\s*:\s*['"]?([^'"\s#]+)['"]?\s*(?:#.*)?$|^\s*-\s*['"]?([^'"\s#:]+\.[A-Za-z0-9]{2,5})['"]?\s*$"#).unwrap()
        });
        let mut imports: BTreeSet<String> = BTreeSet::new();
        let mut reads: BTreeSet<String> = BTreeSet::new();
        for c in file.captures_iter(src) {
            let p = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or("");
            if p.is_empty() || p.contains("://") {
                continue;
            }
            if p.contains('$') {
                // An expression in the path (`flows/${LANG}.yaml`, `${SCRIPT}`): the flow's files under the literal
                // directory could be it. With no literal directory, any file could be it.
                let dir = literal_dir(p);
                match normalize(&join(parent(rel), dir)).filter(|d| !dir.is_empty() && !d.is_empty()) {
                    Some(d) => {
                        reads.insert(format!("{d}/**"));
                        imports.insert(format!("{DIR_SPEC}{dir}"));
                    }
                    None => {
                        reads.insert("**".to_string());
                    }
                }
                continue;
            }
            match ext(p) {
                "yaml" | "yml" | "js" => {
                    imports.insert(p.to_string());
                }
                "" => {}
                _ => {
                    // Media and data files: flows resolve them against the flow's own directory.
                    if let Some(r) = normalize(&join(parent(rel), p)) {
                        reads.insert(r);
                    }
                }
            }
        }
        // A command whose path has an expression the FILE regex cannot capture (`runFlow: ${'flows/' + LANG + '.yaml'}`
        // has quotes and spaces). Nothing links it, so any file could be the path it loads.
        if src.lines().any(|l| path_command_line().is_match(l) && l.contains('$') && file.captures(l).is_none()) {
            reads.insert("**".to_string());
        }
        let is_test = ext(rel) != "js" && !is_config(rel) && has_header(src);
        Extracted { imports: imports.into_iter().collect(), provides: vec![], is_test, reads: reads.into_iter().collect() }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if let Some(dir) = spec.strip_prefix(DIR_SPEC) {
            return normalize(&join(parent(from), dir)).map(|d| idx.under(&d)).unwrap_or_default();
        }
        match normalize(&join(parent(from), spec)) {
            Some(p) if idx.has(&p) => vec![p],
            _ => vec![],
        }
    }
    fn full_run_triggers(&self) -> Vec<String> {
        // The workspace config picks flows, tags and run order; it applies to every flow.
        let mut t: Vec<String> = ["config.yaml", "config.yml"].iter().map(|f| join(&self.flow_dir(), f)).collect();
        // The app under test is built from the native projects and its manifest.
        t.extend(["android/**", "ios/**", "app.json", "app.config.*", "eas.json"].iter().map(|f| join(&self.root, f)));
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec!["maestro".into(), "test".into()];
        if all {
            argv.push(".maestro".into());
        } else {
            argv.extend(rel_args(&self.root, tests).iter().map(|t| safe_arg(t)));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        if tests.is_empty() || crate::mobile::device_available() {
            return Vec::new();
        }
        // Web flows (`url:` header, no `appId:`) drive a browser and need no device.
        tests.iter().filter(|t| !std::fs::read_to_string(t).is_ok_and(|s| is_web_flow(&s))).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(root: &str) -> Maestro {
        Maestro { root: root.into() }
    }

    #[test]
    fn flows_need_an_app_header_and_config_is_not_a_test() {
        let a = m("");
        assert!(a.extract(".maestro/a.yaml", "appId: com.x\n---\n- launchApp\n").is_test);
        assert!(!a.extract(".maestro/sub.yaml", "- tapOn: x\n").is_test, "a subflow without a header is not run on its own");
        assert!(!a.extract(".maestro/config.yaml", "appId: com.x\nflows: ['*']\n").is_test);
        assert!(!a.extract(".maestro/s.js", "output.x = 1\n").is_test);
        assert!(a.owns(".maestro/s.js") && !a.owns("src/a.yaml") && !a.owns(".maestro"));
    }

    #[test]
    fn runflow_forms_scripts_and_media_become_edges_or_reads() {
        let src = "appId: x\n---\n- runFlow: login.yaml\n- runFlow:\n    file: ../shared/seed.yml\n    when:\n      visible: A\n- runScript: \"scripts/s.js\"\n- addMedia:\n    - img/cat.png\n- openLink: https://example.com/a.yaml\n";
        let ex = m("").extract(".maestro/main.yaml", src);
        assert_eq!(ex.imports, ["../shared/seed.yml", "login.yaml", "scripts/s.js"]);
        assert!(ex.reads.contains(&".maestro/img/cat.png".to_string()), "{:?}", ex.reads);
    }

    #[test]
    fn dynamic_runflow_without_literal_prefix_widens_to_every_file() {
        let ex = m("app").extract("app/.maestro/main.yaml", "appId: x\n---\n- runFlow: ${FLOW}\n");
        assert_eq!(ex.reads, ["**"]);
    }

    #[test]
    fn interpolated_path_reads_its_literal_directory_beside_the_flow() {
        let src = "appId: x\n---\n- runFlow: flows/${LANG}.yaml\n- runScript: \"${S}\"\n";
        let ex = m("app").extract("app/.maestro/main.yaml", src);
        assert!(ex.reads.contains(&"app/.maestro/flows/**".to_string()), "{:?}", ex.reads);
        assert!(ex.reads.contains(&"**".to_string()), "{:?}", ex.reads);
        // The literal directory is imported whole, so a subflow's own dependencies are reached through it.
        assert_eq!(ex.imports, ["dir:flows"], "{:?}", ex.imports);
    }

    /// Every file that reaches `changed` through import edges, as core's reverse walk computes them.
    fn reverse_reach(files: &[(&str, &str)], changed: &str) -> BTreeSet<String> {
        let a = m("");
        let mut idx = Index::default();
        let mut exs: Vec<(String, Extracted)> = Vec::new();
        for (p, s) in files {
            idx.files.insert(p.to_string());
            exs.push((p.to_string(), a.extract(p, s)));
        }
        let mut seen: BTreeSet<String> = BTreeSet::from([changed.to_string()]);
        let mut queue = vec![changed.to_string()];
        while let Some(n) = queue.pop() {
            for (from, ex) in &exs {
                if ex.imports.iter().any(|spec| a.resolve(from, spec, &idx).contains(&n)) && seen.insert(from.clone()) {
                    queue.push(from.clone());
                }
            }
        }
        seen
    }

    #[test]
    fn subflow_script_change_reaches_the_parent_through_an_interpolated_runflow() {
        // The subflow has no app header, so it is not a test of its own; the parent must still hear about its script.
        let files = [
            (".maestro/main.yaml", "appId: x\n---\n- runFlow: flows/${LANG}.yaml\n"),
            (".maestro/flows/en.yaml", "- runScript: ../scripts/helper.js\n"),
            (".maestro/scripts/helper.js", "output.x = 1\n"),
        ];
        assert!(reverse_reach(&files, ".maestro/scripts/helper.js").contains(".maestro/main.yaml"));
    }

    #[test]
    fn expression_commands_the_regex_cannot_parse_widen_to_every_file() {
        let src = "appId: x\n---\n- runFlow: ${'flows/' + LANG + '.yaml'}\n";
        let ex = m("").extract(".maestro/main.yaml", src);
        assert!(ex.reads.contains(&"**".to_string()), "{:?}", ex.reads);
        let list = "appId: x\n---\n- runScript:\n    file: ${'s/' + NAME + '.js'}\n";
        assert!(m("").extract(".maestro/main.yaml", list).reads.contains(&"**".to_string()));
        // Plain commands with an expression are not paths and must not widen anything.
        let plain = "appId: x\n---\n- inputText: ${USER}\n";
        assert!(m("").extract(".maestro/main.yaml", plain).reads.is_empty());
    }

    #[test]
    fn resolve_is_relative_to_the_flow() {
        let mut idx = Index::default();
        idx.files.insert(".maestro/sub/login.yaml".into());
        assert_eq!(m("").resolve(".maestro/main.yaml", "sub/login.yaml", &idx), [".maestro/sub/login.yaml"]);
        assert!(m("").resolve(".maestro/other/x.yaml", "login.yaml", &idx).is_empty());
    }

    #[test]
    fn comments_do_not_change_the_fingerprint_but_commands_do() {
        let a = m("");
        assert_eq!(a.fingerprint("f.yaml", "appId: x\n# note\n---\n- launchApp\n"), a.fingerprint("f.yaml", "appId: x\n---\n\n- launchApp   \n"));
        assert_ne!(a.fingerprint("f.yaml", "appId: x\n---\n- launchApp\n"), a.fingerprint("f.yaml", "appId: x\n---\n- tapOn: a\n"));
    }

    #[test]
    fn hash_lines_in_scripts_are_code_but_in_yaml_are_comments() {
        let a = m("");
        assert_ne!(a.fingerprint(".maestro/s.js", "class A { #x = 1 }\n#x\n"), a.fingerprint(".maestro/s.js", "class A { #x = 1 }\n"));
        assert_eq!(a.fingerprint(".maestro/f.yaml", "a: 1\n# c\n"), a.fingerprint(".maestro/f.yaml", "a: 1\n"));
    }

    #[test]
    fn web_flows_need_no_device() {
        assert!(is_web_flow("url: https://x.com\n---\n- launchApp\n"));
        assert!(!is_web_flow("appId: com.x\n---\n- launchApp\n"));
        let dir = std::env::temp_dir().join(format!("tt-maestro-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("w.yaml");
        std::fs::write(&f, "url: https://x.com\n---\n- launchApp\n").unwrap();
        let path = f.to_string_lossy().to_string();
        // With no device attached the web flow stays runnable (when a device exists nothing is unrunnable anyway).
        assert!(!m("").unrunnable(std::slice::from_ref(&path)).contains(&path));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn native_projects_and_manifest_are_full_run_triggers() {
        let t = m("app").full_run_triggers();
        for f in ["app/android/app/build.gradle", "app/ios/Podfile", "app/app.json"] {
            assert!(t.iter().any(|g| trimtest_core::glob::matches(g, f)), "{f}: {t:?}");
        }
    }

    #[test]
    fn run_commands_and_triggers() {
        let a = m("app");
        assert_eq!(a.run_commands(&["app/.maestro/a.yaml".into(), "app/.maestro/b.yaml".into()], false)[0].argv, ["maestro", "test", ".maestro/a.yaml", ".maestro/b.yaml"]);
        assert_eq!(a.run_commands(&[], true)[0].argv, ["maestro", "test", ".maestro"]);
        assert_eq!(a.run_commands(&[], true)[0].cwd, "app");
        assert_eq!(a.full_run_triggers()[..2], ["app/.maestro/config.yaml", "app/.maestro/config.yml"]);
    }
}
