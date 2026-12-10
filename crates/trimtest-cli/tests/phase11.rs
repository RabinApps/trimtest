//! `trimtest schema`: the JSON Schema for trimtest.toml is generated from the real config types.
use std::process::Command;

fn schema() -> serde_json::Value {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("schema").output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).expect("schema output is JSON")
}

#[test]
fn schema_lists_every_config_key_and_rejects_unknown_ones() {
    let s = schema();
    assert_eq!(s["type"], "object");
    assert_eq!(s["additionalProperties"], false, "unknown keys are errors, as in trimtest.toml");
    let props = s["properties"].as_object().expect("properties");
    for key in ["full_run", "map", "ignore", "respect_gitignore", "tests", "runner", "import_roots", "on_unobserved", "unobserved_exclude", "timeout", "total_timeout", "max_depth", "project"] {
        assert!(props.contains_key(key), "schema is missing `{key}`: {:?}", props.keys().collect::<Vec<_>>());
    }
    assert!(props["total_timeout"]["description"].as_str().unwrap_or("").contains("whole"), "doc comments become descriptions");
}

#[test]
fn schema_works_outside_a_repository() {
    let d = tempfile::tempdir().unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("schema").output().unwrap();
    assert!(o.status.success());
}

/// Every key the config accepts is in the schema and vice versa, so a new key cannot be forgotten.
#[test]
fn schema_keys_match_the_keys_the_config_accepts() {
    let s = schema();
    let schema_keys: std::collections::BTreeSet<String> = s["properties"].as_object().unwrap().keys().cloned().collect();
    // Probe the real parser: a key is accepted iff `trimtest check` does not call it unknown.
    let d = tempfile::tempdir().unwrap();
    let mut accepted = std::collections::BTreeSet::new();
    for key in schema_keys.iter().chain(["definitely_not_a_key".to_string()].iter()) {
        let value = match key.as_str() {
            "full_run" | "map" | "runner" => "{}".to_string(),
            "ignore" | "tests" | "import_roots" | "project" | "unobserved_exclude" => "[]".to_string(),
            "respect_gitignore" => "true".to_string(),
            "on_unobserved" => "\"warn\"".to_string(),
            "timeout" | "total_timeout" | "max_depth" => "1".to_string(),
            _ => "1".to_string(),
        };
        std::fs::write(d.path().join("trimtest.toml"), format!("{key} = {value}\n")).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("check").output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout);
        if !err.contains("unknown field") {
            accepted.insert(key.clone());
        }
    }
    assert_eq!(accepted, schema_keys, "the schema and the config parser disagree");
}

/// `select --json` is documented at /reference/json-output/ and agents parse it; pin its keys.
#[test]
fn select_json_has_the_documented_shape() {
    let d = tempfile::tempdir().unwrap();
    let w = |rel: &str, c: &str| {
        let p = d.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    };
    let tm = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(args).output().unwrap();
    w("pyproject.toml", "[project]\nname='x'\n");
    w("util.py", "def helper(): return 1\n");
    w("tests/test_a.py", "import util\ndef test_a(): assert util.helper() == 1\n");
    assert!(tm(&["record"]).status.success());
    w("util.py", "def helper(): return 2\n");
    let o = tm(&["select", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("select --json prints JSON");
    for k in ["baseline", "changed", "unobserved", "adapters"] {
        assert!(v.get(k).is_some(), "missing top-level `{k}`: {v}");
    }
    assert!(v["changed"].as_array().unwrap().iter().any(|c| c == "util.py"));
    let a = &v["adapters"][0];
    for k in ["adapter", "full", "total_tests", "selected"] {
        assert!(a.get(k).is_some(), "missing adapter `{k}`: {a}");
    }
    let t = &a["selected"][0];
    for k in ["test", "reason", "reasons", "rank", "tier"] {
        assert!(t.get(k).is_some(), "missing selected-test `{k}`: {t}");
    }
    assert_eq!(t["test"], "tests/test_a.py");
    assert_eq!(t["tier"], "static");
    assert!(t["reasons"].as_array().unwrap().iter().any(|r| r.as_str().unwrap().contains("util.py")));
}

#[test]
fn init_points_editors_at_the_schema_on_the_current_docs_domain() {
    let d = tempfile::tempdir().unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("init").output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let toml = std::fs::read_to_string(d.path().join("trimtest.toml")).expect("init writes trimtest.toml");
    assert!(toml.starts_with("#:schema https://trimtest.dev/schema/trimtest.schema.json\n"), "{toml}");
}
