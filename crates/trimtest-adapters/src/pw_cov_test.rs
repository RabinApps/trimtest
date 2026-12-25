//! Runs the Playwright recording hook against a fake `playwright-core` to check which pages it marks `incomplete`.
use std::path::Path;
use std::process::Command;

const FAKE: &str = r#"
function page(url, opener) {
  return { on() {}, url: () => url, mainFrame: () => ({}), opener: async () => opener || null,
    coverage: { startJSCoverage: async () => {}, stopJSCoverage: async () => [] }, close: async () => {} };
}
function context(pages) {
  const h = {};
  return { on(ev, f) { h[ev] = f; }, pages: () => pages, newPage: async () => { const p = page('about:blank'); pages.push(p); return p; }, close: async () => {}, h };
}
class Browser { contexts() { return this._ctx; } async close() {} async _innerNewContext() { return this._c; } }
class BT { async launch() { const b = new Browser(); b._c = context(globalThis.PRE || []); b._ctx = [b._c]; globalThis.B = b; return b; }
  async launchPersistentContext() { return context([]); } }
module.exports = { chromium: new (class extends BT {})() };
"#;

fn run(dir: &Path, driver: &str) -> Vec<String> {
    let nm = dir.join("node_modules");
    std::fs::create_dir_all(nm.join("playwright")).unwrap();
    std::fs::create_dir_all(nm.join("playwright-core")).unwrap();
    std::fs::write(nm.join("playwright/package.json"), "{}").unwrap();
    std::fs::write(nm.join("playwright-core/index.js"), FAKE).unwrap();
    std::fs::write(dir.join("pw_cov.cjs"), include_str!("pw_cov.cjs")).unwrap();
    std::fs::write(dir.join("workerProcessEntry.js"), format!("require('./pw_cov.cjs');\n(async () => {{ {driver} }})();\n")).unwrap();
    let cov = dir.join("cov");
    let out = Command::new("node").arg(dir.join("workerProcessEntry.js")).current_dir(dir).env("TRIMTEST_PW_COV_DIR", &cov).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut marks = Vec::new();
    for e in std::fs::read_dir(&cov).into_iter().flatten().flatten() {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap();
        // Every worker says that it measures itself.
        if let Some(m) = v["mark"].as_str().filter(|m| *m != "node") {
            marks.push(m.to_string());
        }
    }
    marks
}

fn have_node() -> bool {
    Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success())
}

#[test]
fn popups_and_pre_existing_pages_are_marked_incomplete() {
    if !have_node() {
        return;
    }
    let pw = "const pw = require(require.resolve('playwright-core', {paths:[require('path').dirname(require.resolve('playwright/package.json',{paths:[process.cwd()]}))]}));";
    let d = tempfile::tempdir().unwrap();
    // Control: a fresh blank page is measured completely.
    let ok = format!("{pw} const b = await pw.chromium.launch(); const c = b._c; const p = await c.newPage(); await p.close(); await b.close();");
    assert!(run(d.path(), &ok).is_empty());
    // A popup (a page with an opener).
    let d = tempfile::tempdir().unwrap();
    let popup = format!("{pw} const b = await pw.chromium.launch(); const c = b._c; const m = await c.newPage(); const po = {{ ...m, opener: async () => m, url: () => 'http://x/' }}; c.pages().push(po); c.h.page(po); await new Promise(r => setTimeout(r, 50)); await b.close();");
    assert!(run(d.path(), &popup).contains(&"incomplete".to_string()));
    // A page open before the hook saw the context, already on a URL.
    let d = tempfile::tempdir().unwrap();
    let pre = format!("globalThis.PRE = [{{ on() {{}}, url: () => 'http://x/', mainFrame: () => ({{}}), opener: async () => null, coverage: {{ startJSCoverage: async () => {{}}, stopJSCoverage: async () => [] }}, close: async () => {{}} }}]; {pw} await pw.chromium.launch();");
    assert!(run(d.path(), &pre).contains(&"incomplete".to_string()));
}

const NO_BROWSER: &str = "require('./helper.js').used();";

fn worker(driver: &str, env: Option<(&str, &str)>) -> (tempfile::TempDir, crate::cov::PwOutput) {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("helper.js"), "exports.used = function used() {};\nfunction unused() {}\n").unwrap();
    std::fs::write(d.path().join("pw_cov.cjs"), include_str!("pw_cov.cjs")).unwrap();
    std::fs::write(d.path().join("workerProcessEntry.js"), format!("require('./pw_cov.cjs');\n{driver}\n")).unwrap();
    let cov = d.path().join("cov");
    let mut c = Command::new("node");
    c.arg(d.path().join("workerProcessEntry.js")).current_dir(d.path()).env("TRIMTEST_PW_COV_DIR", &cov).env_remove("NODE_V8_COVERAGE");
    if let Some((k, v)) = env {
        c.env(k, d.path().join(v));
    }
    c.output().unwrap();
    let out = crate::cov::playwright_output(&cov).unwrap();
    (d, out)
}

/// #133: what the worker itself ran is recorded by function, and only when every worker could be read.
#[test]
fn the_worker_reports_its_own_functions_or_nothing() {
    if !have_node() {
        return;
    }
    let (_d, out) = worker(NO_BROWSER, None);
    let node = out.node.expect("measured");
    let (_, f) = node.iter().find(|(url, _)| url.ends_with("helper.js")).expect("helper.js ran");
    assert!(f.ran.contains("used") && !f.ran.contains("unused") && f.all.contains("unused"), "{f:?}");
    // Killed before it could report: the reader must not take the other workers for the whole run.
    let (d, out) = worker(&format!("{NO_BROWSER} process.kill(process.pid, 'SIGKILL');"), None);
    assert!(out.node.is_none());
    std::fs::write(d.path().join("cov/node-1-1.json"), r#"{"scripts":[]}"#).unwrap();
    std::fs::write(d.path().join("cov/mark-1-0.json"), r#"{"mark":"node"}"#).unwrap();
    assert!(crate::cov::playwright_output(&d.path().join("cov")).unwrap().node.is_none(), "one of two workers is missing");
    // Coverage that the user collects is left alone.
    let (d, out) = worker(NO_BROWSER, Some(("NODE_V8_COVERAGE", "theirs")));
    assert!(out.node.is_none());
    assert!(std::fs::read_dir(d.path().join("theirs")).unwrap().next().is_some());
}

/// A bundler's short names are not the source's: such a script says which files it is made of, not which functions ran.
#[test]
fn a_minified_script_reports_no_function_names() {
    if !have_node() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = include_str!("pw_cov.cjs");
    let body = format!("{src}\nconst f = (source) => functionsOf({{ source, functions: [{{ functionName: 'a', ranges: [{{ count: 0 }}] }}] }});\nconsole.log(JSON.stringify([f('function a() {{}}\\n//# sourceMappingURL=data:' + 'x'.repeat(9999)), f('function a(){{}};'.repeat(99)) ?? null, f(undefined) ?? null]));");
    std::fs::write(d.path().join("t.cjs"), body).unwrap();
    let o = Command::new("node").arg(d.path().join("t.cjs")).env_remove("TRIMTEST_PW_COV_DIR").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), r#"[[["a",false]],null,null]"#, "{}", String::from_utf8_lossy(&o.stderr));
}
