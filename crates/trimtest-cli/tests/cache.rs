//! `trimtest cache save|restore|key`: a shared baseline map, directory and (fake-curl) HTTP backends.
mod common;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tm(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}
fn out(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}
fn git(d: &Path, args: &[&str]) -> String {
    let o = Command::new("git").arg("-C").arg(d).args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", out(&o));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
fn write(d: &Path, rel: &str, c: &str) {
    let p = d.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, c).unwrap();
}

/// A committed pytest project with a recorded map at HEAD.
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    write(d.path(), ".gitignore", ".trimtest/\n");
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "src/calc.py", "def add(a, b):\n    return a + b\n");
    write(d.path(), "tests/test_calc.py", "from src.calc import add\n\ndef test_add():\n    assert add(1, 2) == 3\n");
    write(d.path(), "tests/test_other.py", "def test_other():\n    assert True\n");
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-q", "-m", "one"]);
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "{}", out(&o));
    d
}

fn commit_change(d: &Path, rel: &str, c: &str) -> String {
    write(d, rel, c);
    git(d, &["add", "-A"]);
    git(d, &["commit", "-q", "-m", "change"]);
    git(d, &["rev-parse", "HEAD"])
}

fn clone_of(d: &Path) -> tempfile::TempDir {
    let c = tempfile::tempdir().unwrap();
    git(c.path(), &["clone", "-q", d.to_str().unwrap(), "."]);
    c
}

fn store() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}
fn s(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}
fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).map(|r| r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}
fn map_path(d: &Path) -> PathBuf {
    d.join(".trimtest/map.json")
}

#[test]
fn key_is_stable_and_names_version_tool_and_commit() {
    let d = repo();
    let head = git(d.path(), &["rev-parse", "HEAD"]);
    let a = tm(d.path(), &["cache", "key"]);
    let b = tm(d.path(), &["cache", "key"]);
    assert!(a.status.success(), "{}", out(&a));
    assert_eq!(a.stdout, b.stdout);
    let key = String::from_utf8_lossy(&a.stdout).trim().to_string();
    assert_eq!(key, format!("trimtest-map-v4-{}-{head}", env!("CARGO_PKG_VERSION")));
    let ns = tm(d.path(), &["cache", "key", "--namespace", "web.app-1"]);
    assert_eq!(String::from_utf8_lossy(&ns.stdout).trim(), format!("trimtest-map-web.app-1-v4-{}-{head}", env!("CARGO_PKG_VERSION")));
    let bad = tm(d.path(), &["cache", "key", "--namespace", "../x"]);
    assert_eq!(bad.status.code(), Some(2), "{}", out(&bad));
}

#[test]
fn directory_round_trip_into_a_fresh_clone_selects_correctly() {
    let d = repo();
    let st = store();
    let o = tm(d.path(), &["cache", "save", "--to", &s(st.path())]);
    assert!(o.status.success(), "{}", out(&o));
    let names = entries(st.path());
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].starts_with("trimtest-map-v4-") && names[0].ends_with(".json"), "{names:?}");

    let c = clone_of(d.path());
    assert!(!map_path(c.path()).exists());
    let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path())]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(map_path(c.path()).exists());
    // An edit to calc.py selects test_calc through the restored map, and not test_other.
    write(c.path(), "src/calc.py", "def add(a, b):\n    return b + a\n");
    let o = tm(c.path(), &["select", "--paths"]);
    let sel = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(sel.contains("tests/test_calc.py") && !sel.contains("test_other"), "{}", out(&o));
}

#[test]
fn only_the_map_is_uploaded() {
    let d = repo();
    write(d.path(), ".trimtest/lastfailed.json", "{}");
    write(d.path(), ".trimtest/last-selection.json", "{}");
    write(d.path(), ".trimtest/history.json", "{}");
    let st = store();
    assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.success());
    assert_eq!(entries(st.path()).len(), 1);
}

#[test]
fn restore_falls_back_to_the_most_recent_ancestor_with_a_key() {
    let d = repo();
    let st = store();
    let first = git(d.path(), &["rev-parse", "HEAD"]);
    assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.success());
    commit_change(d.path(), "src/calc.py", "def add(a, b):\n    return b + a\n");
    commit_change(d.path(), "tests/test_other.py", "def test_other():\n    assert 1\n");
    let c = clone_of(d.path());
    let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path())]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains(&first[..10]), "names the commit it used: {}", out(&o));
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(map_path(c.path())).unwrap()).unwrap();
    assert_eq!(m["commit"], first.as_str());
    // The older map is still sound: the two commits' changes are seen as changes.
    let o = tm(c.path(), &["select", "--paths"]);
    let sel = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(sel.contains("tests/test_calc.py") && sel.contains("tests/test_other.py"), "{}", out(&o));
}

#[test]
fn restore_with_nothing_cached_fails_and_leaves_no_map() {
    let d = repo();
    let st = store();
    let c = clone_of(d.path());
    let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path())]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(!map_path(c.path()).exists());
}

fn tamper(st: &Path, f: impl Fn(&mut serde_json::Value)) {
    for n in entries(st) {
        let p = st.join(&n);
        let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        f(&mut v);
        std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
    }
}

#[test]
fn a_wrong_tool_version_or_map_version_or_corrupt_or_empty_entry_is_refused_and_local_map_untouched() {
    let d = repo();
    let c = clone_of(d.path());
    // A local map that must survive (--force so restore would otherwise try to replace it).
    write(c.path(), ".trimtest/map.json", "{ local sentinel");
    type Edit = Box<dyn Fn(&mut serde_json::Value)>;
    let cases: Vec<(&str, Edit)> = vec![
        ("tool", Box::new(|v| v["tool"] = "0.0.0-other".into())),
        ("version", Box::new(|v| v["version"] = 1.into())),
        ("empty snap", Box::new(|v| v["snap"] = serde_json::json!({}))),
        ("foreign commit", Box::new(|v| v["commit"] = "0123456789012345678901234567890123456789".into())),
        (
            "absolute path",
            Box::new(|v| {
                v["snap"]["/etc/passwd"] = "x".into();
            }),
        ),
    ];
    for (name, f) in cases {
        let st = store();
        assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.success());
        tamper(st.path(), &f);
        let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path()), "--force"]);
        assert_eq!(o.status.code(), Some(2), "{name}: {}", out(&o));
        assert_eq!(std::fs::read_to_string(map_path(c.path())).unwrap(), "{ local sentinel", "{name}");
    }
    // Not JSON at all.
    let st = store();
    assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.success());
    for n in entries(st.path()) {
        std::fs::write(st.path().join(n), "garbage").unwrap();
    }
    let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path()), "--force"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert_eq!(std::fs::read_to_string(map_path(c.path())).unwrap(), "{ local sentinel");
}

#[test]
fn a_corrupt_newest_entry_is_skipped_for_an_older_valid_one() {
    let d = repo();
    let st = store();
    assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.success());
    commit_change(d.path(), "src/calc.py", "def add(a, b):\n    return b + a\n");
    let key = String::from_utf8_lossy(&tm(d.path(), &["cache", "key"]).stdout).trim().to_string();
    std::fs::write(st.path().join(format!("{key}.json")), "garbage").unwrap();
    let c = clone_of(d.path());
    let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path())]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("skipping"), "{}", out(&o));
}

#[test]
fn dirty_tree_and_missing_map_refuse_to_save() {
    let d = repo();
    let st = store();
    write(d.path(), "src/calc.py", "def add(a, b):\n    return a - b\n");
    let o = tm(d.path(), &["cache", "save", "--to", &s(st.path())]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(out(&o).contains("--allow-dirty"), "{}", out(&o));
    assert!(entries(st.path()).is_empty());
    // An untracked file is dirty too.
    git(d.path(), &["checkout", "--", "."]);
    write(d.path(), "tests/test_new.py", "def test_n():\n    pass\n");
    assert_eq!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.code(), Some(2));
    assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path()), "--allow-dirty"]).status.success());
    assert_eq!(entries(st.path()).len(), 1);
    // No map at all.
    let st2 = store();
    std::fs::remove_file(map_path(d.path())).unwrap();
    let o = tm(d.path(), &["cache", "save", "--to", &s(st2.path()), "--allow-dirty"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(entries(st2.path()).is_empty());
}

#[test]
fn a_map_recorded_at_another_commit_than_head_is_refused_without_allow_dirty() {
    let d = repo();
    let st = store();
    commit_change(d.path(), "src/calc.py", "def add(a, b):\n    return b + a\n");
    let o = tm(d.path(), &["cache", "save", "--to", &s(st.path())]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(entries(st.path()).is_empty());
}

#[test]
fn an_absolute_local_path_in_the_map_refuses_to_save() {
    let d = repo();
    let p = map_path(d.path());
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    m["ignored"]["/Users/someone/secret.txt"] = "x".into();
    std::fs::write(&p, serde_json::to_string(&m).unwrap()).unwrap();
    let st = store();
    let o = tm(d.path(), &["cache", "save", "--to", &s(st.path())]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(out(&o).contains("absolute"), "{}", out(&o));
    assert!(entries(st.path()).is_empty());
}

#[test]
fn a_freshly_recorded_map_has_only_repo_relative_paths() {
    let d = repo();
    let text = std::fs::read_to_string(map_path(d.path())).unwrap();
    assert!(!text.contains(d.path().to_str().unwrap()), "no absolute repo path in map.json");
    let m: serde_json::Value = serde_json::from_str(&text).unwrap();
    for k in m["snap"].as_object().unwrap().keys() {
        assert!(!k.starts_with('/') && !k.contains(":\\"), "{k}");
    }
}

#[test]
fn an_existing_local_map_is_kept_unless_forced() {
    let d = repo();
    let st = store();
    assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.success());
    let before = std::fs::read(map_path(d.path())).unwrap();
    // Local map at the same commit: kept, said so, exit 0.
    let o = tm(d.path(), &["cache", "restore", "--from", &s(st.path())]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("kept"), "{}", out(&o));
    assert_eq!(std::fs::read(map_path(d.path())).unwrap(), before);
    // A valid local map is replaced only with --force, atomically (no temp file left behind).
    let mut m: serde_json::Value = serde_json::from_slice(&before).unwrap();
    m["created"] = 1.into();
    std::fs::write(map_path(d.path()), serde_json::to_string(&m).unwrap()).unwrap();
    let o = tm(d.path(), &["cache", "restore", "--from", &s(st.path())]);
    assert!(o.status.success(), "{}", out(&o));
    assert_ne!(std::fs::read(map_path(d.path())).unwrap(), before, "not replaced without --force");
    let o = tm(d.path(), &["cache", "restore", "--from", &s(st.path()), "--force"]);
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(std::fs::read(map_path(d.path())).unwrap(), std::fs::read(st.path().join(&entries(st.path())[0])).unwrap());
    assert!(!entries(&d.path().join(".trimtest")).iter().any(|n| n.ends_with(".tmp")));
    // A local map that is itself corrupt counts as no map, so restore installs without --force.
    write(d.path(), ".trimtest/map.json", "{ local sentinel");
    assert!(tm(d.path(), &["cache", "restore", "--from", &s(st.path())]).status.success());
    assert_ne!(std::fs::read_to_string(map_path(d.path())).unwrap(), "{ local sentinel");
}

#[test]
fn restore_base_and_commit_pick_the_start_of_the_ancestor_walk() {
    let d = repo();
    let st = store();
    let first = git(d.path(), &["rev-parse", "HEAD"]);
    assert!(tm(d.path(), &["cache", "save", "--to", &s(st.path())]).status.success());
    commit_change(d.path(), "src/calc.py", "def add(a, b):\n    return b + a\n");
    let c = clone_of(d.path());
    let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path()), "--commit", &first]);
    assert!(o.status.success(), "{}", out(&o));
    std::fs::remove_file(map_path(c.path())).unwrap();
    let o = tm(c.path(), &["cache", "restore", "--from", &s(st.path()), "--base", "origin/main"]);
    assert!(o.status.success(), "{}", out(&o));
    let bad = tm(c.path(), &["cache", "restore", "--from", &s(st.path()), "--commit", "nonexistent", "--force"]);
    assert_eq!(bad.status.code(), Some(2), "{}", out(&bad));
}

#[test]
fn cache_env_var_is_the_default_location() {
    let d = repo();
    let st = store();
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["cache", "save"]).env("TRIMTEST_CACHE", st.path()).output().unwrap();
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(entries(st.path()).len(), 1);
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["cache", "save"]).env_remove("TRIMTEST_CACHE").output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}

// ---- HTTP backend through a fake `curl` ------------------------------------------------------------------

#[cfg(unix)]
mod http {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A `curl` on PATH that records its argv (one per line) and stdin, then behaves like a tiny object store
    /// rooted at $FAKE_STORE: PUT -T file stores it, GET -o file fetches it, printing the HTTP status for -w.
    fn fake_curl() -> tempfile::TempDir {
        let b = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
printf '%s\n' "$@" >> "$FAKE_LOG/args"
cat > "$FAKE_LOG/stdin.$$"
out=""; up=""; url=""; method=GET
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift ;;
    -T) up="$2"; shift ;;
    -X) method="$2"; shift ;;
    http://*|https://*) url="$1" ;;
  esac
  shift
done
key="${url##*/}"
if [ "$method" = PUT ]; then
  cp "$up" "$FAKE_STORE/$key" && printf 201
else
  if [ -f "$FAKE_STORE/$key" ]; then cp "$FAKE_STORE/$key" "$out"; printf 200; else : > "$out"; printf 404; fi
fi
"#;
        let p = b.path().join("curl");
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        b
    }

    fn tm_http(d: &Path, bin: &Path, log: &Path, store: &Path, args: &[&str], token: Option<&str>) -> Output {
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimtest"));
        c.arg("--root").arg(d).args(args).env("PATH", path).env("FAKE_LOG", log).env("FAKE_STORE", store);
        if let Some(t) = token {
            c.env("CI_CACHE_TOKEN", t);
        }
        c.output().unwrap()
    }

    #[test]
    fn put_then_get_round_trip_without_a_shell_and_without_the_token_in_args() {
        let d = repo();
        let bin = fake_curl();
        let log = store();
        let objs = store();
        let url = "https://cache.example.test/team/maps";
        let token = "s3cr3t-token-value";
        let o = tm_http(d.path(), bin.path(), log.path(), objs.path(), &["cache", "save", "--to", url, "--token-env", "CI_CACHE_TOKEN"], Some(token));
        assert!(o.status.success(), "{}", out(&o));
        assert_eq!(entries(objs.path()).len(), 1);
        let args = std::fs::read_to_string(log.path().join("args")).unwrap();
        let lines: Vec<&str> = args.lines().collect();
        assert!(lines.contains(&"PUT") && lines.contains(&"-T"), "{args}");
        assert!(lines.iter().any(|l| l.starts_with("https://cache.example.test/team/maps/trimtest-map-v4-") && l.ends_with(".json")), "{args}");
        assert!(!args.contains(token) && !args.contains("Bearer"), "token must not be in argv: {args}");
        // It travels on stdin, in curl's config syntax.
        let stdin: String = std::fs::read_dir(log.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("stdin."))
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        assert!(stdin.contains(&format!("Authorization: Bearer {token}")), "{stdin}");

        // Restore into a clone through GET.
        std::fs::remove_file(log.path().join("args")).unwrap();
        let c = clone_of(d.path());
        let o = tm_http(c.path(), bin.path(), log.path(), objs.path(), &["cache", "restore", "--from", url, "--token-env", "CI_CACHE_TOKEN"], Some(token));
        assert!(o.status.success(), "{}", out(&o));
        assert!(map_path(c.path()).exists());
        let args = std::fs::read_to_string(log.path().join("args")).unwrap();
        assert!(!args.contains(token), "{args}");
        assert!(!args.lines().any(|l| l == "PUT"), "{args}");
    }

    #[test]
    fn shell_metacharacters_in_the_url_are_one_argument_and_never_executed() {
        let d = repo();
        let bin = fake_curl();
        let log = store();
        let objs = store();
        let marker = log.path().join("pwned");
        let url = format!("https://h.test/a;touch${{IFS}}{}", marker.display());
        let _ = tm_http(d.path(), bin.path(), log.path(), objs.path(), &["cache", "save", "--to", &url], None);
        assert!(!marker.exists());
    }

    #[test]
    fn a_missing_object_is_a_miss_and_leaves_the_map_alone() {
        let d = repo();
        let bin = fake_curl();
        let log = store();
        let objs = store();
        let c = clone_of(d.path());
        let o = tm_http(c.path(), bin.path(), log.path(), objs.path(), &["cache", "restore", "--from", "https://h.test/m"], None);
        assert_eq!(o.status.code(), Some(2), "{}", out(&o));
        assert!(!map_path(c.path()).exists());
    }

    #[test]
    fn credentials_in_the_url_and_a_token_over_plain_http_are_refused() {
        let d = repo();
        let bin = fake_curl();
        let log = store();
        let objs = store();
        let o = tm_http(d.path(), bin.path(), log.path(), objs.path(), &["cache", "save", "--to", "https://user:pw@h.test/m"], None);
        assert_eq!(o.status.code(), Some(2), "{}", out(&o));
        let o = tm_http(d.path(), bin.path(), log.path(), objs.path(), &["cache", "save", "--to", "http://h.test/m", "--token-env", "CI_CACHE_TOKEN"], Some("t"));
        assert_eq!(o.status.code(), Some(2), "{}", out(&o));
        // The named variable must exist.
        let o = tm_http(d.path(), bin.path(), log.path(), objs.path(), &["cache", "save", "--to", "https://h.test/m", "--token-env", "NO_SUCH_VAR_X"], None);
        assert_eq!(o.status.code(), Some(2), "{}", out(&o));
        assert!(!log.path().join("args").exists(), "curl was never run");
    }

    #[test]
    fn without_curl_on_path_http_fails_clearly() {
        let d = repo();
        let empty = store();
        let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["cache", "save", "--to", "https://h.test/m"]).env("PATH", empty.path()).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{}", out(&o));
        assert!(out(&o).contains("curl"), "{}", out(&o));
    }
}
