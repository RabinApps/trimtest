//! What a JavaScript test uses beyond the imports inside its project: code of another project that it imports by
//! relative path, source files that it reads as text, and the Worker that `cloudflare:test` loads.
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "core.hooksPath="]).args(args).current_dir(d).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

const PACKAGE: &str = r#"{"devDependencies": {"vitest": "5.0.0"}}"#;

/// Three projects without a workspace. `ext` uses `web`, and nothing uses `api` but its own test.
fn repo(extra: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for project in ["ext", "web", "api"] {
        write(d.path(), &format!("apps/{project}/package.json"), PACKAGE);
    }
    write(d.path(), "apps/ext/src/popup.ts", "import { me } from '../../web/src/me';\nexport const popup = () => me();\n");
    write(d.path(), "apps/ext/test/popup.test.ts", "import { popup } from '../src/popup';\ntest('a', () => popup());\n");
    write(d.path(), "apps/ext/test/other.test.ts", "test('b', () => {});\n");
    write(d.path(), "apps/web/src/me.ts", "import { ask } from './ask';\nexport const me = () => ask();\n");
    write(d.path(), "apps/web/src/ask.ts", "export const ask = () => 1;\n");
    write(d.path(), "apps/web/src/page.ts", "export const page = () => 1;\n");
    write(d.path(), "apps/web/test/web.test.ts", "import '../src/me';\nimport '../src/page';\ntest('c', () => {});\n");
    write(d.path(), "apps/api/src/index.ts", "export const api = () => 1;\n");
    write(d.path(), "apps/api/test/api.test.ts", "import '../src/index';\ntest('d', () => {});\n");
    for (rel, content) in extra {
        write(d.path(), rel, content);
    }
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "base"]);
    d
}

fn selected(d: &Path) -> Vec<String> {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(["select", "--base", "HEAD", "--paths"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let mut out: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect();
    out.sort();
    out
}

#[test]
fn an_import_from_a_sibling_project_selects_the_importing_projects_test() {
    let d = repo(&[]);
    // Reached through another file of the sibling.
    write(d.path(), "apps/web/src/ask.ts", "export const ask = () => 2;\n");
    assert_eq!(selected(d.path()), ["apps/ext/test/popup.test.ts", "apps/web/test/web.test.ts"]);
}

#[test]
fn the_rest_of_the_sibling_project_does_not_select_it() {
    let d = repo(&[("trimtest.toml", "on_unobserved = \"full\"\n")]);
    write(d.path(), "apps/web/src/page.ts", "export const page = () => 2;\n");
    assert_eq!(selected(d.path()), ["apps/web/test/web.test.ts"]);
}

#[test]
fn deleting_an_imported_file_of_a_sibling_project_selects_the_test() {
    let d = repo(&[]);
    std::fs::remove_file(d.path().join("apps/web/src/me.ts")).unwrap();
    let got = selected(d.path());
    assert!(got.contains(&"apps/ext/test/popup.test.ts".to_string()), "{got:?}");
}

#[test]
fn a_test_that_reads_source_files_runs_when_they_change() {
    let texts = "import { globSync, readFileSync } from 'node:fs';\nexport const textsIn = (p) => globSync(p).map((f) => readFileSync(f));\n";
    let d = repo(&[
        ("apps/ext/test/texts.ts", texts),
        ("apps/ext/test/words.test.ts", "import { textsIn } from './texts';\ntest('e', () => textsIn('../api/src/{index,b}.ts'));\n"),
        ("apps/ext/test/copy.test.ts", "import { readFileSync } from 'node:fs';\ntest('f', () => readFileSync(join(import.meta.dirname, '../../api/src/index.ts')));\n"),
    ]);
    write(d.path(), "apps/api/src/index.ts", "export const api = () => 2;\n");
    assert_eq!(selected(d.path()), ["apps/api/test/api.test.ts", "apps/ext/test/copy.test.ts", "apps/ext/test/words.test.ts"]);
}

#[test]
fn a_test_that_imports_cloudflare_test_depends_on_the_worker() {
    let d = repo(&[
        ("apps/api/wrangler.jsonc", "{\n  // The Worker.\n  \"main\": \"src/index.ts\",\n}\n"),
        ("apps/api/test/pool.test.ts", "import { reset } from 'cloudflare:test';\ntest('g', () => reset());\n"),
    ]);
    write(d.path(), "apps/api/src/index.ts", "export const api = () => 2;\n");
    assert_eq!(selected(d.path()), ["apps/api/test/api.test.ts", "apps/api/test/pool.test.ts"]);
}

#[test]
fn a_file_that_is_not_test_input_does_not_select_the_tests_around_it() {
    let files =
        [("apps/README.md", "a\n"), ("apps/ext/test/data.md", "a\n"), ("apps/ext/test/reads.test.ts", "import { readFileSync } from 'node:fs';\ntest('h', () => readFileSync('test/data.md'));\n")];
    let d = repo(&[&files[..], &[("trimtest.toml", "unobserved_exclude = [\"**/*.md\"]\n")]].concat());
    write(d.path(), "apps/README.md", "b\n");
    assert_eq!(selected(d.path()), Vec::<String>::new());
    // A test that names the file still runs.
    write(d.path(), "apps/ext/test/data.md", "b\n");
    assert_eq!(selected(d.path()), ["apps/ext/test/reads.test.ts"]);
}

#[test]
fn a_lockfile_of_a_project_that_was_not_selected_does_not_make_a_narrowed_run_uncertain() {
    let d = repo(&[("apps/web/package-lock.json", "{}\n")]);
    write(d.path(), "apps/web/package-lock.json", "{\"a\": 1}\n");
    let select = |project: &str| {
        let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["select", "--base", "HEAD", "--exit-code", "--project", project]).output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string())
    };
    assert_eq!(select("apps/ext").0, Some(0), "{}", select("apps/ext").1);
    assert_eq!(select("apps/web").0, Some(1), "its own tests still run");
}
