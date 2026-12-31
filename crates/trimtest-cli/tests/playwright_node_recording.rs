//! Issue 133: `record --coverage` for Playwright specs that never open a page, and for suites whose specs all import
//! one package's index. The recordings are made with a real Playwright; without one those tests skip:
//!   TRIMTEST_PLAYWRIGHT_DIR=/path/with/node_modules (@playwright/test, browsers installed)
mod common;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn selected(d: &Path) -> Vec<String> {
    let o = tm(d, &["select", "--paths"]);
    let mut v: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim_start_matches("e2e/").trim_end_matches(".spec.ts").to_string()).collect();
    v.sort();
    v
}

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git").current_dir(d).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn spec(imports: &str, args: &str, body: &str) -> String {
    format!("import {{ test, expect }} from '@playwright/test';\n{imports}\ntest('t', async ({{ {args} }}) => {{\n{body}\n}});\n")
}

/// Every spec imports `shared`, whose index re-exports every file behind it.
fn repo(config: &str) -> Option<tempfile::TempDir> {
    let Some(tools) = std::env::var_os("TRIMTEST_PLAYWRIGHT_DIR").map(PathBuf::from).filter(|d| d.join("node_modules").exists()) else {
        common::skip_or_fail("playwright", "TRIMTEST_PLAYWRIGHT_DIR is not set or has no node_modules");
        return None;
    };
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, ".gitignore", "node_modules\ntest-results\n.trimtest\n");
    write(p, "package.json", r#"{"name":"p","private":true,"devDependencies":{"@playwright/test":"1"}}"#);
    write(p, "playwright.config.ts", "import { defineConfig } from '@playwright/test';\nexport default defineConfig({ testDir: './e2e', reporter: 'line' });\n");
    write(p, "trimtest.toml", config);
    write(p, "shared/index.ts", "export * from './currency';\nexport { slug } from './text';\nexport * from './page';\n");
    write(p, "shared/currency.ts", "export const RATE = 2;\nexport function minorUnits(x: number): number {\n  return x * 100;\n}\nexport const format = (x: number): string => '$' + x * RATE;\n");
    write(p, "shared/text.ts", "export const slug = (s: string) => s.toLowerCase();\n");
    // Runs in the page, where the worker's coverage does not see it.
    write(p, "shared/page.ts", "export function readTitle() {\n  return document.title;\n}\n");
    write(p, "shared/unloaded.ts", "export type Money = number;\n");
    write(p, "e2e/data.json", "{ \"n\": 1 }\n");
    write(p, "e2e/api.spec.ts", &spec("import { format } from '../shared';\nimport type { Money } from '../shared/unloaded';", "", "  const m: Money = 2;\n  expect(format(m)).toBe('$4');"));
    write(p, "e2e/minor.spec.ts", &spec("import { minorUnits } from '../shared';", "", "  expect(minorUnits(2)).toBe(200);"));
    write(
        p,
        "e2e/data.spec.ts",
        &spec("import { slug } from '../shared';\nimport { readFileSync } from 'node:fs';", "", "  expect(slug('A')).toBe('a');\n  expect(readFileSync('e2e/data.json', 'utf8')).toContain('n');"),
    );
    write(p, "e2e/evaluate.spec.ts", &spec("import { readTitle } from '../shared';", "page", "  await page.setContent('<title>x</title>');\n  expect(await page.evaluate(readTitle)).toBe('x');"));
    write(p, "public/app.js", "function shown() {\n  document.title = 'app';\n}\nfunction hidden() {\n  document.title = 'no';\n}\nshown();\nwindow.hidden = () => hidden();\n");
    write(p, "e2e/browser.spec.ts", &spec("import path from 'node:path';", "page", "  await page.goto('file://' + path.resolve('public/index.html'));\n  await expect(page).toHaveTitle(/./);"));
    write(p, "public/index.html", "<!doctype html><script src=\"app.js\"></script>\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(tools.join("node_modules"), p.join("node_modules")).unwrap();
    #[cfg(windows)]
    assert!(Command::new("cmd").args(["/C", "mklink", "/J"]).arg(p.join("node_modules")).arg(tools.join("node_modules")).output().unwrap().status.success());
    git(p, &["init", "-q"]);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "base"]);
    Some(d)
}

fn record(d: &Path) -> (serde_json::Value, String) {
    let o = tm(d, &["record", "--coverage"]);
    let log = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{log}");
    (serde_json::from_str(&std::fs::read_to_string(d.join(".trimtest/map.json")).unwrap()).unwrap(), log)
}

/// The specs selected for one edit, which is undone again.
fn after_edit(d: &Path, rel: &str, from: &str, to: &str) -> Vec<String> {
    let old = std::fs::read_to_string(d.join(rel)).unwrap();
    assert!(old.contains(from));
    write(d, rel, &old.replacen(from, to, 1));
    let got = selected(d);
    write(d, rel, &old);
    got
}

const ALL: &[&str] = &["api", "data", "evaluate", "minor"];

#[test]
fn a_spec_that_opens_no_page_is_recorded_and_still_depends_on_what_it_imports() {
    let Some(d) = repo("") else { return };
    let p = d.path();
    let (map, log) = record(p);
    let rec = map["rec"]["playwright"].as_object().unwrap();
    assert_eq!(rec.keys().collect::<Vec<_>>(), ["e2e/api.spec.ts", "e2e/browser.spec.ts", "e2e/data.spec.ts", "e2e/evaluate.spec.ts", "e2e/minor.spec.ts"], "{log}");
    assert!(!log.contains("no executed files recorded"), "{log}");
    assert_eq!(selected(p), Vec::<String>::new());
    // Nobody said that no server runs `shared`: a change there selects whatever loads it, as the static graph does.
    assert_eq!(after_edit(p, "shared/currency.ts", "x * 100", "x * 10"), ALL);
    assert_eq!(after_edit(p, "shared/unloaded.ts", "number", "bigint"), ["api"]);
    assert_eq!(after_edit(p, "e2e/data.json", "1", "2"), ["data"]);
    // A second recording has nothing left to measure, which is not a lack of support.
    let (_, again) = record(p);
    assert!(again.contains("recording still valid") && !again.contains("no coverage support"), "{again}");
}

#[test]
fn by_function_selects_the_specs_that_ran_the_changed_function() {
    let Some(d) = repo("[playwright]\nby_function = [\"shared/**\", \"public/app.js\"]\n") else { return };
    let p = d.path();
    record(p);
    assert_eq!(after_edit(p, "shared/currency.ts", "x * 100", "x * 10"), ["minor"]);
    assert_eq!(after_edit(p, "shared/currency.ts", "'$' + x", "'€' + x"), ["api"]);
    assert_eq!(after_edit(p, "shared/text.ts", "toLowerCase", "toUpperCase"), ["data"]);
    // Only the browser runs it, from its text: the spec that hands it over is selected.
    assert_eq!(after_edit(p, "shared/page.ts", "document.title", "document.URL"), ["evaluate"]);
    // Code outside functions runs whenever the file is loaded.
    assert_eq!(after_edit(p, "shared/text.ts", "export", "console.log(1);\nexport"), ALL);
    // What the browser ran.
    assert_eq!(after_edit(p, "public/app.js", "'app'", "'App'"), ["browser"]);
    assert_eq!(after_edit(p, "public/app.js", "'no'", "'No'"), Vec::<String>::new());
    // Files outside `by_function`, and ones no process loaded, count whole.
    assert_eq!(after_edit(p, "public/index.html", "app.js", "app.js?v=2"), ["browser"]);
    assert_eq!(after_edit(p, "shared/unloaded.ts", "number", "bigint"), ["api"]);
    assert_eq!(after_edit(p, "e2e/data.json", "1", "2"), ["data"]);
    // Without the setting the recordings no longer say enough: back to the static graph.
    write(p, "trimtest.toml", "");
    assert!(ALL.iter().all(|t| after_edit(p, "shared/currency.ts", "x * 100", "x * 10").contains(&t.to_string())));
}

/// A computed import makes a spec depend on every file, configs whose globs list the sources among them. Only what ran
/// can have read those.
#[test]
fn globs_in_files_that_never_ran_do_not_undo_by_function() {
    let Some(d) = repo("[playwright]\nby_function = [\"shared/**\"]\n") else { return };
    let p = d.path();
    write(p, "tsconfig.json", "{ \"compilerOptions\": {}, \"include\": [\"shared/**/*.ts\"] }\n");
    write(p, "lint.config.ts", "export default { include: ['shared/**/*.ts'] };\n");
    write(p, "e2e/sources.ts", "import { readFileSync } from 'node:fs';\nexport const sources = () => ['currency', 'text'].map((f) => readFileSync(`shared/${f}.ts`, 'utf8'));\n");
    write(p, "e2e/reader.spec.ts", &spec("import '../shared';\nimport { sources } from './sources';", "", "  expect(sources().length).toBeGreaterThan(1);"));
    let computed = "  const name = 'text';\n  const m = await import(`../shared/${name}.ts`);\n  expect(m.slug('A')).toBe('a');\n  const other = process.env.OTHER;\n  if (other) await import(other);";
    write(p, "e2e/computed.spec.ts", &spec("import '../shared';", "", computed));
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "computed"]);
    record(p);
    assert_eq!(after_edit(p, "shared/currency.ts", "x * 100", "x * 10"), ["minor", "reader"]);
    assert_eq!(after_edit(p, "shared/text.ts", "toLowerCase", "toUpperCase"), ["computed", "data", "reader"]);
}

#[test]
fn by_function_brings_back_what_stop_at_cuts_off() {
    let Some(d) = repo("[playwright]\nstop_at = [\"shared/**\"]\nby_function = [\"shared/**\"]\n") else { return };
    let p = d.path();
    record(p);
    assert_eq!(after_edit(p, "shared/currency.ts", "x * 100", "x * 10"), ["minor"]);
    assert_eq!(after_edit(p, "shared/page.ts", "document.title", "document.URL"), ["evaluate"]);
}

/// A suite that rewrites tracked files (screenshots) while it is recorded: the baseline is the tree the author had, so
/// putting the files back leaves nothing changed, and neither does leaving them as the run made them.
#[test]
fn a_tracked_file_the_recorded_run_rewrites_keeps_its_old_fingerprint() {
    let Some(d) = repo("") else { return };
    let p = d.path();
    write(p, "e2e/shots/home.txt", "old\n");
    write(p, "e2e/shot.spec.ts", &spec("import { writeFileSync } from 'node:fs';", "", "  writeFileSync('e2e/shots/home.txt', 'new\\n');\n  writeFileSync('e2e/shots/created.txt', 'x');"));
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "shots"]);
    let (_, log) = record(p);
    assert!(log.contains("e2e/shots/home.txt"), "the author should hear about it: {log}");
    assert_eq!(selected(p), Vec::<String>::new(), "as the run left it");
    write(p, "e2e/shots/home.txt", "edited\n");
    assert_eq!(selected(p), ["shot"], "a real edit still counts");
    git(p, &["checkout", "--", "e2e/shots/home.txt"]);
    let o = tm(p, &["select", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["changed"].as_array().map(|c| c.len()), Some(0), "{v}");
    assert_eq!(selected(p), Vec::<String>::new());
}

/// What a page ran is out of reach once it reloads or goes elsewhere, a frame of it included, so the files it had loaded
/// count as run in full. The page left for good is not forgotten either.
#[test]
fn what_ran_before_a_page_navigates_is_not_lost() {
    let Some(d) = repo("[playwright]\nby_function = [\"public/**\"]\n") else { return };
    let p = d.path();
    let script = |name: &str| {
        format!("function {name}Once() {{\n  return 1;\n}}\nfunction {name}Never() {{\n  return 2;\n}}\nif (!sessionStorage.{name}) {{\n  sessionStorage.{name} = 1;\n  {name}Once();\n}}\n")
    };
    for name in ["first", "second", "framed", "stays"] {
        write(p, &format!("public/{name}.js"), &script(name));
        write(p, &format!("public/{name}.html"), &format!("<!doctype html><title>{name}</title><script src=\"{name}.js\"></script><a href=\"second.html\">next</a>\n"));
    }
    write(p, "public/outer.html", "<!doctype html><title>outer</title><iframe src=\"framed.html\"></iframe>\n");
    let import = "import path from 'node:path';\nconst at = (f: string) => 'file://' + path.resolve('public', f);";
    write(p, "e2e/reload.spec.ts", &spec(import, "page", "  await page.goto(at('first.html'));\n  await page.reload();\n  await expect(page).toHaveTitle('first');"));
    write(p, "e2e/link.spec.ts", &spec(import, "page", "  await page.goto(at('first.html'));\n  await page.click('a');\n  await expect(page).toHaveTitle('second');"));
    let frame =
        "  await page.goto(at('outer.html'));\n  await expect(page.frameLocator('iframe').locator('a')).toBeVisible();\n  await page.evaluate(() => document.querySelector('iframe')!.remove());";
    write(p, "e2e/frame.spec.ts", &spec(import, "page", frame));
    write(p, "e2e/stay.spec.ts", &spec(import, "page", "  await page.goto(at('stays.html'));\n  await expect(page).toHaveTitle('stays');"));
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "pages"]);
    record(p);
    assert_eq!(after_edit(p, "public/first.js", "return 1", "return 3"), ["link", "reload"]);
    assert_eq!(after_edit(p, "public/framed.js", "return 1", "return 3"), ["frame"]);
    // A page that is never left is still told apart by function.
    assert_eq!(after_edit(p, "public/second.js", "return 1", "return 3"), ["link"]);
    assert_eq!(after_edit(p, "public/second.js", "return 2", "return 3"), Vec::<String>::new());
    assert_eq!(after_edit(p, "public/stays.js", "return 1", "return 3"), ["stay"]);
    assert_eq!(after_edit(p, "public/stays.js", "return 2", "return 3"), Vec::<String>::new());
}

/// Playwright does not route the requests of nested workers, so the specs serve the files themselves.
fn write_server(p: &Path) {
    write(
        p,
        "e2e/serve.ts",
        "import http from 'node:http';\nimport { readFile } from 'node:fs/promises';\nexport const serve = () => new Promise<{ url: string; stop: () => void }>((ready) => {\n  const s = http.createServer(async (q, r) => {\n    try {\n      const b = await readFile('public' + q.url);\n      r.writeHead(200, { 'content-type': q.url!.endsWith('html') ? 'text/html' : 'text/javascript' }).end(b);\n    } catch { r.writeHead(404).end(); }\n  }).listen(0, () => ready({ url: `http://localhost:${(s.address() as any).port}`, stop: () => s.close() }));\n});\n",
    );
}

/// Issue 192: the scripts of web workers are measured, so a page with one does not depend on every file. Shared workers
/// and workers made from a blob are not traceable: those specs still do.
#[test]
fn a_page_with_web_workers_depends_on_the_scripts_they_load() {
    let Some(d) = repo("") else { return };
    let p = d.path();
    for spec in ["api", "browser", "data", "evaluate", "minor"] {
        std::fs::remove_file(p.join(format!("e2e/{spec}.spec.ts"))).unwrap();
    }
    write_server(p);
    let page = |start: &str| format!("<!doctype html><title>x</title><script>\nconst got = (e) => {{ document.title = e.data; }};\n{start}\n</script>\n");
    let pages = [
        ("module", "new Worker('/mod.js', { type: 'module' }).onmessage = got;", "'mod'"),
        ("classic", "new Worker('/classic.js').onmessage = got;", "'lib'"),
        ("nested", "new Worker('/outer.js').onmessage = got;", "'inner'"),
        ("blob", "new Worker(URL.createObjectURL(new Blob(['postMessage(\"blob\")']))).onmessage = got;", "'blob'"),
        ("shared", "new SharedWorker('/shared.js').port.onmessage = got;", "'shared'"),
    ];
    for (name, start, title) in pages {
        write(p, &format!("public/{name}.html"), &page(start));
        let body = format!("  const app = await serve();\n  await page.goto(app.url + '/{name}.html');\n  await expect(page).toHaveTitle({title});\n  await page.goto('about:blank');\n  app.stop();");
        write(p, &format!("e2e/{name}.spec.ts"), &spec("import { serve } from './serve';", "page", &body));
    }
    write(p, "public/mod.js", "import { x } from './dep.js';\npostMessage(x);\n");
    write(p, "public/dep.js", "export const x = 'mod';\n");
    write(p, "public/classic.js", "importScripts('/lib.js');\npostMessage(lib);\n");
    write(p, "public/lib.js", "var lib = 'lib';\n");
    write(p, "public/outer.js", "new Worker('/inner.js').onmessage = (e) => postMessage(e.data);\n");
    write(p, "public/inner.js", "postMessage('inner');\n");
    write(p, "public/shared.js", "onconnect = (e) => e.ports[0].postMessage('shared');\n");
    write(p, "public/unused.js", "export const y = 1;\n");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "workers"]);
    let (_, log) = record(p);
    // `blob` and `shared` run code that cannot be traced: they depend on everything.
    let wide = |narrow: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = narrow.iter().chain(&["blob", "shared"]).map(|s| s.to_string()).collect();
        v.sort();
        v
    };
    assert_eq!(after_edit(p, "public/unused.js", "1", "2"), wide(&[]), "{log}");
    assert_eq!(after_edit(p, "public/mod.js", "(x)", "(x + 1)"), wide(&["module"]));
    assert_eq!(after_edit(p, "public/dep.js", "'mod'", "'m'"), wide(&["module"]));
    assert_eq!(after_edit(p, "public/lib.js", "'lib'", "'l'"), wide(&["classic"]));
    assert_eq!(after_edit(p, "public/outer.js", "e.data", "e"), wide(&["nested"]));
    assert_eq!(after_edit(p, "public/inner.js", "'inner'", "'i'"), wide(&["nested"]));
}

/// A worker can end before what it reports arrives. The spec then depends on every file: a script is never left out.
#[test]
fn a_web_worker_that_ends_at_once_hides_no_script() {
    const WORKERS: usize = 60;
    let Some(d) = repo("") else { return };
    let p = d.path();
    write_server(p);
    for i in 0..WORKERS {
        write(p, &format!("public/w{i}.js"), &format!("import {{ x }} from './dep{i}.js';\npostMessage(x);\nclose();\n"));
        write(p, &format!("public/dep{i}.js"), "export const x = 1;\n");
    }
    let start = format!("let n = 0;\nfor (let i = 0; i < {WORKERS}; i++) new Worker(`/w${{i}}.js`, {{ type: 'module' }}).onmessage = () => {{ if (++n === {WORKERS}) document.title = 'all'; }};");
    write(p, "public/brief.html", &format!("<!doctype html><title>x</title><script>\n{start}\n</script>\n"));
    let body = "  const app = await serve();\n  await page.goto(app.url + '/brief.html');\n  await expect(page).toHaveTitle('all');\n  await page.goto('about:blank');\n  app.stop();";
    write(p, "e2e/brief.spec.ts", &spec("import { serve } from './serve';", "page", body));
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "brief workers"]);
    let (_, log) = record(p);
    let missed: Vec<usize> = (0..WORKERS).filter(|i| !after_edit(p, &format!("public/dep{i}.js"), "1", "2").contains(&"brief".to_string())).collect();
    assert_eq!(missed, Vec::<usize>::new(), "{log}");
}
