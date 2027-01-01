//! Detox: Jest-driven end-to-end tests for React Native apps (`detox test`). Static graph only: relative
//! imports link tests to their helpers, while the Detox config, the Jest config under the e2e directory, the app's
//! native projects and package manifests run everything. App code is not imported by the tests, so changes to it are
//! reported as unobserved unless the user links them with `[map]`.
use crate::mobile::regex_escape;
use crate::util::*;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use trimtest_core::{hash_str, Adapter, Command, Extracted, Index};
use trimtest_graph::{js_imports, token_stream, Lang};

pub struct Detox {
    pub root: String,
    /// Directories (repo-relative) holding the e2e tests: `e2e/` plus whatever the Detox config names.
    pub e2e_dirs: Vec<String>,
    /// Launcher prefix (`pnpm exec`, `yarn`); empty = `npx`.
    pub prefix: Vec<String>,
    /// tsconfig `paths` / Jest `moduleNameMapper` aliases (prefix without the trailing `*`, replacement directories).
    pub aliases: Vec<(String, Vec<String>)>,
    /// Jest `testMatch` globs of the e2e config, which name tests beyond `*.test.*` / `*.spec.*` / `*.e2e.*`.
    pub test_globs: Vec<String>,
}

const EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"];

/// Test directories named by a Detox config (`.detoxrc.json`, `.detoxrc.js`, or the `detox` key of package.json):
/// `testRunner.args._` entries and the directory of `testRunner.args.config`. `e2e` is always included.
pub fn e2e_dirs(root: &str, config_text: &str) -> Vec<String> {
    let mut dirs: Vec<String> = vec!["e2e".to_string()];
    let re = regex::Regex::new(r#"(?:\b_|["']_["'])\s*:\s*\[\s*['"]([^'"]+)['"]|\bconfig["']?\s*:\s*['"]([^'"]+)['"]"#).unwrap();
    for c in re.captures_iter(config_text) {
        if let Some(m) = c.get(1) {
            dirs.push(m.as_str().to_string());
        }
        if let Some(m) = c.get(2) {
            let p = m.as_str();
            // A config file lives in the test directory.
            dirs.push(if ext(p).is_empty() { p.to_string() } else { parent(p).to_string() });
        }
    }
    let mut out: Vec<String> = dirs.iter().filter_map(|d| normalize(&join(root, d))).filter(|d| !d.is_empty()).collect();
    out.sort();
    out.dedup();
    out
}

impl Detox {
    fn is_test_name(rel: &str) -> bool {
        let n = file_name(rel);
        n.contains(".test.") || n.contains(".spec.") || n.contains(".e2e.")
    }
    fn named_by_config(&self, rel: &str) -> bool {
        use crate::jsconfig::{RE_PREFIX, UNREADABLE_TESTS};
        // A `testMatch` this reader cannot read could name any file of the e2e directory: treat them all as tests.
        self.test_globs.iter().any(|g| g == UNREADABLE_TESTS || (!g.starts_with(RE_PREFIX) && trimtest_core::glob::matches(g, rel)))
    }
    fn in_e2e(&self, rel: &str) -> bool {
        self.e2e_dirs.iter().any(|d| under_root(d, rel))
    }
    fn try_path(p: &str, idx: &Index, out: &mut Vec<String>) {
        let Some(p) = normalize(p) else { return };
        if idx.has(&p) {
            out.push(p.clone());
        }
        for e in EXTS {
            for c in [format!("{p}.{e}"), format!("{p}/index.{e}")] {
                if idx.has(&c) {
                    out.push(c);
                }
            }
        }
    }
}

impl Adapter for Detox {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "detox".into()
        } else {
            format!("detox@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        EXTS.contains(&ext(rel)) && under_root(&self.root, rel)
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        match Lang::from_path(rel).and_then(|l| token_stream(l, src)) {
            Some(t) => hash_str(&t),
            None => hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let imports = Lang::from_path(rel).map(|l| js_imports(l, src)).unwrap_or_default();
        Extracted { imports, provides: vec![], is_test: self.in_e2e(rel) && (Self::is_test_name(rel) || self.named_by_config(rel)), reads: vec![] }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        if spec.starts_with('.') {
            Self::try_path(&join(parent(from), spec.split('?').next().unwrap_or(spec)), idx, &mut out);
        } else {
            for (prefix, dirs) in &self.aliases {
                if prefix.starts_with(crate::jsconfig::RE_PREFIX) {
                    continue;
                }
                if let Some(rest) = spec.strip_prefix(prefix.as_str()) {
                    for d in dirs.iter().filter(|d| *d != crate::jsconfig::UNREADABLE) {
                        Self::try_path(&join(d, rest.trim_start_matches('/')), idx, &mut out);
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }
    fn path_dependencies(&self, repo: &std::path::Path) -> Vec<String> {
        crate::pathdeps::closure([self.root.clone()], |d| crate::pathdeps::npm(repo, d))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let r = |p: &str| join(&self.root, p);
        let mut t: Vec<String> = [
            ".detoxrc*",
            "detox.config.*",
            "package.json",
            "package-lock.json",
            "yarn.lock",
            "pnpm-lock.yaml",
            "bun.lock",
            "bun.lockb",
            "tsconfig*.json",
            "babel.config.*",
            ".babelrc",
            "metro.config.*",
            "app.json",
            "app.config.*",
            "eas.json",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // The app under test is built from the native projects.
        t.extend(["android/**", "ios/**"].iter().map(|d| r(d)));
        // Setup, global hooks and shared environments of the e2e suite apply to every test.
        for d in &self.e2e_dirs {
            t.extend(["jest.config.*", "init.*", "setup.*", "environment.*", "globalSetup.*", "global-setup.*", "globalTeardown.*"].iter().map(|f| join(d, f)));
        }
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = if self.prefix.is_empty() { vec!["npx".into()] } else { self.prefix.clone() };
        argv.extend(["detox".into(), "test".into()]);
        if !all {
            // Positional arguments reach Jest, which treats them as regular expressions. The configuration comes from
            // `DETOX_CONFIGURATION` or the config's only entry.
            argv.extend(rel_args(&self.root, tests).iter().map(|t| safe_regex_arg(regex_escape(t))));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(root: &str) -> Detox {
        Detox { root: root.into(), e2e_dirs: vec![join(root, "e2e")], prefix: vec![], aliases: vec![], test_globs: vec![] }
    }

    #[test]
    fn e2e_dirs_default_and_from_config() {
        assert_eq!(e2e_dirs("", ""), ["e2e"]);
        let json = r#"{"testRunner":{"args":{"$0":"jest","config":"tests/e2e/jest.config.js","_":["tests/e2e"]}}}"#;
        assert_eq!(e2e_dirs("", json), ["e2e", "tests/e2e"]);
        assert_eq!(e2e_dirs("app", "module.exports = { testRunner: { args: { config: 'e2e/jest.config.js' } } }"), ["app/e2e"]);
        assert_eq!(e2e_dirs("app", r#"{"testRunner":{"args":{"_":["detox/specs"]}}}"#), ["app/detox/specs", "app/e2e"]);
    }

    #[test]
    fn only_named_tests_in_e2e_dirs_are_tests() {
        let a = d("app");
        assert!(a.extract("app/e2e/login.test.js", "").is_test);
        assert!(a.extract("app/e2e/flows/a.e2e.ts", "").is_test);
        assert!(!a.extract("app/e2e/helpers.js", "").is_test);
        assert!(!a.extract("app/src/a.test.js", "").is_test, "unit tests stay with jest");
    }

    #[test]
    fn aliased_helpers_and_custom_test_match_are_followed() {
        let mut a = d("");
        a.aliases = vec![("@e2e/".into(), vec!["e2e/support".into()]), ("~".into(), vec!["src".into()])];
        a.test_globs = vec!["e2e/**/*.flow.ts".into()];
        let mut idx = Index::default();
        for f in ["e2e/support/login.ts", "src/screens/index.ts"] {
            idx.files.insert(f.to_string());
        }
        assert_eq!(a.resolve("e2e/a.test.js", "@e2e/login", &idx), ["e2e/support/login.ts"]);
        assert_eq!(a.resolve("e2e/a.test.js", "~/screens", &idx), ["src/screens/index.ts"]);
        assert!(a.extract("e2e/checkout.flow.ts", "").is_test, "a testMatch file is a test");
        assert!(!a.extract("e2e/support/login.ts", "").is_test);
        a.test_globs = vec![crate::jsconfig::UNREADABLE_TESTS.into()];
        assert!(a.extract("e2e/anything.ts", "").is_test, "an unreadable testMatch widens to every e2e file");
    }

    #[test]
    fn relative_imports_resolve_and_packages_do_not() {
        let a = d("");
        let ex = a.extract("e2e/a.test.js", "const h = require('./helpers');\nimport x from 'detox';\nimport s from '../src/screens';\n");
        let mut idx = Index::default();
        for f in ["e2e/helpers.js", "src/screens/index.ts", "e2e/a.test.js"] {
            idx.files.insert(f.to_string());
        }
        let mut got: Vec<String> = ex.imports.iter().flat_map(|s| a.resolve("e2e/a.test.js", s, &idx)).collect();
        got.sort();
        assert_eq!(got, ["e2e/helpers.js", "src/screens/index.ts"]);
    }

    #[test]
    fn config_native_and_manifest_files_are_full_run_triggers() {
        let t = d("app").full_run_triggers();
        for f in [".detoxrc.json", ".detoxrc.js", "package.json", "app/android/app/build.gradle", "app/ios/Podfile", "app/e2e/jest.config.js", "app/e2e/init.js"] {
            assert!(t.iter().any(|g| trimtest_core::glob::matches(g, f)), "{f} is not a trigger: {t:?}");
        }
        assert!(!t.iter().any(|g| trimtest_core::glob::matches(g, "app/e2e/login.test.js")));
    }

    #[test]
    fn run_commands_escape_paths_for_jest() {
        let a = Detox { root: "app".into(), e2e_dirs: vec!["app/e2e".into()], prefix: vec!["pnpm".into(), "exec".into()], aliases: vec![], test_globs: vec![] };
        assert_eq!(a.run_commands(&["app/e2e/a(1).test.js".into()], false)[0].argv, ["pnpm", "exec", "detox", "test", "e2e/a\\(1\\)\\.test\\.js"]);
        assert_eq!(d("").run_commands(&[], true)[0].argv, ["npx", "detox", "test"]);
    }
}
