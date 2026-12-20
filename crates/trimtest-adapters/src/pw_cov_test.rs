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
        if let Some(m) = v["mark"].as_str() {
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
