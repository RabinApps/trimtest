//! Cross-cutting config files (CI, Docker, env, Makefile, ...) force a full run for every project by default,
//! so a change that no test imports can never silently select nothing. `[full_run] defaults = false` and
//! `exclude` opt out.
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

/// Record, apply `edits`, return the `select --json` value.
fn select(files: &[(&str, &str)], edits: &[(&str, &str)]) -> serde_json::Value {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "record: {}", String::from_utf8_lossy(&o.stderr));
    for (p, c) in edits {
        write(d.path(), p, c);
    }
    let o = tm(d.path(), &["select", "--json"]);
    assert!(o.status.success(), "select: {}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

fn py(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut v = vec![
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("util.py", "def helper(): return 1\n"),
        ("tests/test_a.py", "import util\ndef test_a(): assert util.helper() == 1\n"),
        ("tests/test_b.py", "def test_b(): assert True\n"),
    ];
    v.extend_from_slice(extra);
    v
}

fn adapter_full<'a>(v: &'a serde_json::Value, name: &str) -> (&'a serde_json::Value, usize) {
    let a = v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"].as_str().is_some_and(|n| n.split('@').next() == Some(name))).unwrap_or_else(|| panic!("no {name}: {v}"));
    (&a["full"], a["selected"].as_array().unwrap().len())
}

#[test]
fn ci_docker_env_and_build_files_force_a_full_run() {
    for f in [".github/workflows/ci.yml", ".gitlab-ci.yml", "Dockerfile", "Dockerfile.dev", "docker-compose.yml", ".env", ".env.test", "Makefile", "tox.ini", "go.mod", "Gemfile.lock"] {
        let v = select(&py(&[]), &[(f, "x: 1\n")]);
        let (full, n) = adapter_full(&v, "pytest");
        assert!(full.as_str().is_some_and(|r| r.contains(f)), "{f} must force a full run: {v}");
        assert_eq!(n, 2, "{f}: every test runs");
    }
}

#[test]
fn ordinary_unowned_files_do_not_force_a_full_run() {
    let v = select(&py(&[]), &[("notes.txt", "hello\n")]);
    let (full, n) = adapter_full(&v, "pytest");
    assert!(full.is_null(), "{v}");
    assert_eq!(n, 0);
    assert_eq!(v["unobserved"], serde_json::json!(["notes.txt"]));
}

#[test]
fn defaults_can_be_turned_off() {
    let v = select(&py(&[("trimtest.toml", "[full_run]\ndefaults = false\n")]), &[("Dockerfile", "FROM x\n")]);
    let (full, n) = adapter_full(&v, "pytest");
    assert!(full.is_null(), "{v}");
    assert_eq!(n, 0);
    assert_eq!(v["unobserved"], serde_json::json!(["Dockerfile"]), "still reported");
}

#[test]
fn defaults_can_be_excluded_one_by_one() {
    let files = py(&[("trimtest.toml", "[full_run]\nexclude = [\"Dockerfile*\"]\n")]);
    let v = select(&files, &[("Dockerfile", "FROM x\n")]);
    assert!(adapter_full(&v, "pytest").0.is_null(), "{v}");
    let v = select(&files, &[("Makefile", "all:\n")]);
    assert!(adapter_full(&v, "pytest").0.is_string(), "other defaults stay on: {v}");
}

#[test]
fn extra_still_works_when_defaults_are_off() {
    let v = select(&py(&[("trimtest.toml", "[full_run]\ndefaults = false\nextra = [\"Makefile\"]\n")]), &[("Makefile", "all:\n")]);
    assert!(adapter_full(&v, "pytest").0.is_string(), "{v}");
}

#[test]
fn root_ci_config_reaches_every_project_in_a_monorepo() {
    let files = [
        ("api/pyproject.toml", "[project]\nname='x'\n"),
        ("api/util.py", "def helper(): return 1\n"),
        ("api/tests/test_a.py", "import util\ndef test_a(): assert util.helper() == 1\n"),
        ("web/package.json", "{\"devDependencies\":{\"jest\":\"^29\"}}\n"),
        ("web/a.js", "exports.a = 1;\n"),
        ("web/a.test.js", "const { a } = require('./a');\ntest('a', () => { expect(a).toBe(1); });\n"),
    ];
    let v = select(&files, &[(".github/workflows/ci.yml", "on: push\n")]);
    for a in v["adapters"].as_array().unwrap() {
        assert!(a["full"].is_string(), "{} must run everything: {v}", a["adapter"]);
    }
}

#[test]
fn a_subproject_dockerfile_only_affects_that_project() {
    let files = [
        ("api/pyproject.toml", "[project]\nname='x'\n"),
        ("api/tests/test_a.py", "def test_a(): assert True\n"),
        ("web/package.json", "{\"devDependencies\":{\"jest\":\"^29\"}}\n"),
        ("web/a.test.js", "test('a', () => {});\n"),
    ];
    let v = select(&files, &[("web/Dockerfile", "FROM node\n")]);
    assert!(adapter_full(&v, "pytest").0.is_null(), "{v}");
    assert!(adapter_full(&v, "jest").0.is_string(), "{v}");
}

#[test]
fn schema_documents_the_new_keys() {
    let o = tm(Path::new("."), &["schema"]);
    let s = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(s.contains("\"defaults\"") && s.contains("\"exclude\""), "{s}");
}
