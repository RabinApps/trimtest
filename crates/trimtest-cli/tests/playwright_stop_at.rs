//! Issue 116: a Playwright suite whose specs reach app code that starts processes runs in full for any app change.
//! `explain` has to name that cause, and `[playwright] stop_at` has to narrow the suite to what `[map]` says.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

const COPY: &str = "content/practice.ts";
const PACKAGE: &str = r#"{"name":"app","devDependencies":{"@playwright/test":"1","vitest":"3"}}"#;
const PW_CONFIG: &str = "export default { testDir: 'e2e' };\n";
const MAP: &str = "[map]\n\"content/**\" = [\"e2e/smoke.spec.ts\"]\n";
const STOP: &str = "[playwright]\nstop_at = [\"lib/**\", \"content/**\"]\n";

fn spec(import: &str) -> String {
    format!("import {{ test }} from '@playwright/test';\n{import}test('x', async () => {{}});\n")
}

/// Specs import an e2e helper, the helper imports app code, and that app code imports `node:child_process`.
/// `content/practice.ts` is a copy file no spec has any import path to.
fn app(config: &str, extra: &[(&str, String)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let helper = "import { guard } from '../lib/guard';\nexport const open = () => guard();\n";
    let files: Vec<(&str, String)> = vec![
        ("package.json", PACKAGE.into()),
        ("playwright.config.ts", PW_CONFIG.into()),
        ("trimtest.toml", config.into()),
        (COPY, "export const title = 'practice';\n".into()),
        ("lib/guard.ts", "import { run } from './jobs';\nexport const guard = () => run();\n".into()),
        ("lib/jobs.ts", "// background jobs\nimport { execSync } from 'node:child_process';\nexport const run = () => execSync('true');\n".into()),
        ("e2e/helpers.ts", helper.into()),
        ("e2e/plain.ts", "export const wait = 1;\n".into()),
        ("e2e/smoke.spec.ts", spec("import { open } from './helpers';\n")),
        ("e2e/billing.spec.ts", spec("import { open } from './helpers';\n")),
        ("e2e/quiet.spec.ts", spec("import { wait } from './plain';\n")),
        ("test/practice.test.ts", "import { test } from 'vitest';\nimport { title } from '../content/practice';\ntest('t', () => title);\n".into()),
    ];
    for (rel, c) in files.iter().map(|(r, c)| (*r, c)).chain(extra.iter().map(|(r, c)| (*r, c))) {
        write(p, rel, c);
    }
    let out = bin().arg("--root").arg(p).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

fn select(d: &TempDir, args: &[&str]) -> serde_json::Value {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).args(args).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn adapter<'a>(v: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == name).unwrap_or_else(|| panic!("no {name} in {v}"))
}

fn tests_of(v: &serde_json::Value, name: &str) -> BTreeSet<String> {
    adapter(v, name)["selected"].as_array().unwrap().iter().map(|t| t["test"].as_str().unwrap().to_string()).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn touch_copy(d: &TempDir) {
    write(d.path(), COPY, "export const title = 'practice, again';\n");
}

fn explain(d: &TempDir, args: &[&str]) -> String {
    let out = bin().arg("--root").arg(d.path()).arg("explain").args(args).output().unwrap();
    assert!(out.status.success(), "explain failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The diagnosis: no import leads from the specs to the copy file. They are picked because of `lib/jobs.ts`.
#[test]
fn a_spawner_behind_a_helper_selects_the_specs_for_an_unrelated_file() {
    let d = app(MAP, &[]);
    touch_copy(&d);
    let v = select(&d, &[]);
    assert_eq!(tests_of(&v, "playwright"), set(&["e2e/billing.spec.ts", "e2e/smoke.spec.ts"]));
    let billing = adapter(&v, "playwright")["selected"].as_array().unwrap().iter().find(|t| t["test"] == "e2e/billing.spec.ts").unwrap();
    assert_eq!(billing["reason"], format!("{COPY} -> e2e/billing.spec.ts"));
}

#[test]
fn explain_names_the_chain_to_the_file_that_starts_processes() {
    let d = app(MAP, &[]);
    touch_copy(&d);
    select(&d, &[]);
    let t = explain(&d, &["e2e/billing.spec.ts"]);
    assert!(t.contains("[depends on every file]"), "{t}");
    assert!(!t.contains("[static import chain]"), "{t}");
    assert!(t.contains("e2e/billing.spec.ts -> e2e/helpers.ts -> lib/guard.ts -> lib/jobs.ts, which starts processes (line 2: child_process)"), "{t}");
    let v: serde_json::Value = serde_json::from_str(&explain(&d, &["e2e/billing.spec.ts", "--json"])).unwrap();
    assert_eq!(v["edges"][0]["kind"], "depends_on_all", "{v}");
    assert!(v["depends_on_all"][0].as_str().unwrap().contains("lib/jobs.ts"), "{v}");
}

#[test]
fn explain_names_a_computed_import() {
    let d = app(MAP, &[("e2e/dyn.spec.ts", spec("const name = 'x';\nawait import(`./pages/${name}`);\n"))]);
    touch_copy(&d);
    select(&d, &[]);
    let t = explain(&d, &["e2e/dyn.spec.ts"]);
    assert!(t.contains("e2e/dyn.spec.ts, which loads code through a computed path (line 3:"), "{t}");
}

#[test]
fn explain_names_a_file_that_does_not_parse() {
    let d = app(MAP, &[("e2e/broken.ts", "export const = = ;;; (\n".into()), ("e2e/uses-broken.spec.ts", spec("import './broken';\n"))]);
    touch_copy(&d);
    select(&d, &[]);
    let t = explain(&d, &["e2e/uses-broken.spec.ts"]);
    assert!(t.contains("e2e/uses-broken.spec.ts -> e2e/broken.ts, which does not parse"), "{t}");
}

#[test]
fn explain_leaves_a_real_import_chain_alone() {
    let d = app(MAP, &[]);
    write(d.path(), "e2e/plain.ts", "export const wait = 2;\n");
    select(&d, &[]);
    let t = explain(&d, &["e2e/quiet.spec.ts"]);
    assert!(t.contains("e2e/plain.ts -> e2e/quiet.spec.ts  [static import chain]"), "{t}");
    assert!(!t.contains("depends on every file"), "{t}");
}

#[test]
fn stop_at_leaves_the_map_as_the_only_link() {
    let d = app(&format!("{STOP}{MAP}"), &[]);
    touch_copy(&d);
    let v = select(&d, &[]);
    assert_eq!(tests_of(&v, "playwright"), set(&["e2e/smoke.spec.ts"]));
    // Vitest keeps the full graph.
    assert_eq!(tests_of(&v, "vitest"), set(&["test/practice.test.ts"]));
}

#[test]
fn stop_at_cuts_a_direct_import_chain() {
    let d = app(&format!("{STOP}{MAP}"), &[]);
    write(d.path(), "lib/guard.ts", "import { run } from './jobs';\nexport const guard = () => [run()];\n");
    let v = select(&d, &[]);
    assert_eq!(tests_of(&v, "playwright"), set(&[]));
}

#[test]
fn stop_at_reports_an_unmapped_file_as_unobserved() {
    let d = app(STOP, &[]);
    touch_copy(&d);
    let v = select(&d, &[]);
    assert_eq!(tests_of(&v, "playwright"), set(&[]));
    assert_eq!(v["unobserved"], serde_json::json!([COPY]));
    let strict = select(&d, &["--strict"]);
    assert!(adapter(&strict, "playwright")["full"].is_string(), "{strict}");
}

#[test]
fn stop_at_keeps_edited_specs_and_unstopped_helpers() {
    let d = app(STOP, &[]);
    write(d.path(), "e2e/plain.ts", "export const wait = 2;\n");
    write(d.path(), "e2e/billing.spec.ts", &spec("import { open } from './helpers';\nopen();\n"));
    let v = select(&d, &[]);
    let got = tests_of(&v, "playwright");
    assert!(got.is_superset(&set(&["e2e/billing.spec.ts", "e2e/quiet.spec.ts"])), "{v}");
}

#[test]
fn stop_at_does_not_hide_a_spawner_outside_it() {
    let spawner = "import { execSync } from 'node:child_process';\nexport const boot = () => execSync('true');\n";
    let d = app(STOP, &[("e2e/boot.ts", spawner.into()), ("e2e/boot.spec.ts", spec("import { boot } from './boot';\n")), ("other/x.ts", "export const x = 1;\n".into())]);
    write(d.path(), "other/x.ts", "export const x = 2;\n");
    let v = select(&d, &[]);
    assert_eq!(tests_of(&v, "playwright"), set(&["e2e/boot.spec.ts"]));
}

#[test]
fn a_spawner_reached_only_through_a_stopped_file_does_not_make_a_spec_depend_on_everything() {
    let d = app(STOP, &[("other/x.ts", "export const x = 1;\n".into())]);
    write(d.path(), "other/x.ts", "export const x = 2;\n");
    let v = select(&d, &[]);
    assert_eq!(tests_of(&v, "playwright"), set(&[]));
}

#[test]
fn explain_mentions_stop_at_for_a_spec_it_left_out() {
    let d = app(&format!("{STOP}{MAP}"), &[]);
    touch_copy(&d);
    select(&d, &[]);
    let t = explain(&d, &["e2e/billing.spec.ts"]);
    assert!(t.contains("NOT selected"), "{t}");
    assert!(t.contains("stop_at"), "{t}");
}

const GUARD: &str = "lib/guard.ts";

fn touch_guard(d: &TempDir) {
    write(d.path(), GUARD, "import { run } from './jobs';\nexport const guard = () => [run()];\n");
}

#[test]
fn stop_at_keeps_a_spec_that_starts_processes_itself() {
    let seed = spec("import { execSync } from 'node:child_process';\nexecSync('node lib/guard.ts');\n");
    let d = app(STOP, &[("e2e/seed.spec.ts", seed)]);
    touch_guard(&d);
    assert_eq!(tests_of(&select(&d, &[]), "playwright"), set(&["e2e/seed.spec.ts"]));
}

#[test]
fn stop_at_keeps_a_spec_with_a_computed_import() {
    let d = app(STOP, &[("e2e/dyn.spec.ts", spec("const name = 'guard';\nawait import(`../lib/${name}`);\n"))]);
    touch_guard(&d);
    assert_eq!(tests_of(&select(&d, &[]), "playwright"), set(&["e2e/dyn.spec.ts"]));
}

#[test]
fn stop_at_keeps_a_spec_whose_unstopped_helper_starts_processes() {
    let spawner = "import { execSync } from 'node:child_process';\nexport const boot = () => execSync('node lib/guard.ts');\n";
    let d = app(STOP, &[("e2e/boot.ts", spawner.into()), ("e2e/boot.spec.ts", spec("import { boot } from './boot';\n"))]);
    touch_guard(&d);
    assert_eq!(tests_of(&select(&d, &[]), "playwright"), set(&["e2e/boot.spec.ts"]));
}

#[test]
fn stop_at_does_not_make_deleting_a_mapped_file_a_full_run() {
    let d = app(&format!("{STOP}[map]\n\"lib/**\" = [\"e2e/smoke.spec.ts\"]\n"), &[]);
    std::fs::remove_file(d.path().join(GUARD)).unwrap();
    let v = select(&d, &[]);
    assert!(adapter(&v, "playwright")["full"].is_null(), "{v}");
    assert_eq!(tests_of(&v, "playwright"), set(&["e2e/smoke.spec.ts"]));
}

#[test]
fn stop_at_reports_deleting_an_unmapped_file_as_unobserved() {
    let d = app(STOP, &[]);
    std::fs::remove_file(d.path().join(GUARD)).unwrap();
    let v = select(&d, &[]);
    assert!(adapter(&v, "playwright")["full"].is_null(), "{v}");
    assert!(v["unobserved"].as_array().unwrap().contains(&GUARD.into()), "{v}");
}

#[test]
fn stop_at_still_runs_everything_for_a_deleted_file_nothing_imported() {
    let d = app(STOP, &[("lib/orphan.ts", "export const o = 1;\n".into())]);
    std::fs::remove_file(d.path().join("lib/orphan.ts")).unwrap();
    let v = select(&d, &[]);
    assert!(adapter(&v, "playwright")["full"].is_string(), "{v}");
}

#[test]
fn explain_keeps_a_real_import_of_a_deleted_file() {
    let d = app(MAP, &[("e2e/old.ts", "export const old = 1;\n".into()), ("e2e/both.spec.ts", spec("import { old } from './old';\nimport { open } from './helpers';\n"))]);
    std::fs::remove_file(d.path().join("e2e/old.ts")).unwrap();
    select(&d, &[]);
    let t = explain(&d, &["e2e/both.spec.ts"]);
    assert!(t.contains("e2e/old.ts -> e2e/both.spec.ts  [static import chain]"), "{t}");
    assert!(!t.contains("depends on every file"), "{t}");
}

#[test]
fn explain_names_every_cause() {
    let helper = "import { guard } from '../lib/guard';\nimport { pdf } from '../lib/pdf';\nexport const open = () => [guard(), pdf()];\n";
    let d = app(MAP, &[("e2e/helpers.ts", helper.into()), ("lib/pdf.ts", "export const pdf = () => new Worker('x');\n".into())]);
    touch_copy(&d);
    select(&d, &[]);
    let t = explain(&d, &["e2e/billing.spec.ts"]);
    assert!(t.contains("e2e/helpers.ts -> lib/pdf.ts, which starts processes (line 1: new Worker()"), "{t}");
    assert!(t.contains("e2e/helpers.ts -> lib/guard.ts -> lib/jobs.ts, which starts processes"), "{t}");
}

#[test]
fn explain_graph_labels_an_every_file_hop() {
    let d = app(MAP, &[]);
    touch_copy(&d);
    select(&d, &[]);
    let g = explain(&d, &["e2e/billing.spec.ts", "--graph", "dot"]);
    assert!(g.contains(&format!("\"{COPY}\" -> \"e2e/billing.spec.ts\" [label=\"depends on every file\"];")), "{g}");
}

#[test]
fn explain_graph_leaves_a_real_import_alone() {
    let d = app(MAP, &[]);
    write(d.path(), "e2e/plain.ts", "export const wait = 2;\n");
    select(&d, &[]);
    let g = explain(&d, &["e2e/quiet.spec.ts", "--graph", "dot"]);
    assert!(g.contains("\"e2e/plain.ts\" -> \"e2e/quiet.spec.ts\" [label=\"static import chain\"];"), "{g}");
}

/// A stand-in for `playwright test` under `record --coverage`: it reports one page that ran no traceable script, so
/// the recording is the spec plus what the static graph says.
#[cfg(unix)]
fn measured(extra: &[(&str, String)]) -> TempDir {
    let fake = "mkdir -p \"$TRIMTEST_PW_COV_DIR\"\necho '{\"pageUrls\":[\"about:blank\"],\"scripts\":[]}' > \"$TRIMTEST_PW_COV_DIR/page-1-0.json\"\n";
    let config = format!("{STOP}[runner]\nplaywright = \"sh fake-playwright.sh\"\n");
    let mut files = vec![("package.json", r#"{"name":"app","devDependencies":{"@playwright/test":"1"}}"#.to_string()), ("fake-playwright.sh", fake.to_string())];
    files.extend(extra.iter().cloned());
    let d = app(&config, &files);
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "record --coverage failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    assert!(map["rec"]["playwright"]["e2e/billing.spec.ts"].is_object(), "nothing was measured: {}", map["rec"]);
    d
}

#[cfg(unix)]
#[test]
fn a_recording_does_not_undo_stop_at() {
    let d = measured(&[]);
    touch_guard(&d);
    assert_eq!(tests_of(&select(&d, &[]), "playwright"), set(&[]));
}

#[cfg(unix)]
#[test]
fn a_recording_keeps_stopped_files_for_a_spec_with_a_computed_import() {
    let d = measured(&[("e2e/dyn.spec.ts", spec("const name = 'guard';\nawait import(`../lib/${name}`);\n"))]);
    touch_guard(&d);
    assert_eq!(tests_of(&select(&d, &[]), "playwright"), set(&["e2e/dyn.spec.ts"]));
}

#[cfg(unix)]
#[test]
fn a_recording_keeps_stopped_files_for_a_spec_that_starts_processes() {
    let seed = spec("import { execSync } from 'node:child_process';\nexecSync('node lib/guard.ts');\n");
    let d = measured(&[("e2e/seed.spec.ts", seed)]);
    touch_guard(&d);
    assert_eq!(tests_of(&select(&d, &[]), "playwright"), set(&["e2e/seed.spec.ts"]));
}

#[cfg(unix)]
#[test]
fn a_recording_made_under_stop_at_is_measured_again_once_it_is_removed() {
    let d = measured(&[]);
    write(d.path(), "trimtest.toml", "[runner]\nplaywright = \"sh fake-playwright.sh\"\n");
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "record --coverage failed: {}", String::from_utf8_lossy(&out.stderr));
    touch_guard(&d);
    assert_eq!(tests_of(&select(&d, &[]), "playwright"), set(&["e2e/billing.spec.ts", "e2e/smoke.spec.ts"]));
}
