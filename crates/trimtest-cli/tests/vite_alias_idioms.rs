//! Vite/Vitest `resolve.alias` written with the ESM dirname idiom or an anchored-literal regex `find` (#124):
//! the importers of the aliased name must depend on its target only, not on every file.
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).env_remove("GITHUB_OUTPUT").output().unwrap()
}

fn commit(d: &Path) {
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        let o = Command::new("git").current_dir(d).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

/// Tests vitest selects for a change to `changed`, against the committed project.
fn selected(alias: &str, prelude: &str, changed: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{ "name": "repro", "private": true, "type": "module", "devDependencies": { "vitest": "^3.0.0" } }"#);
    let config = format!(
        "import {{ fileURLToPath }} from \"node:url\";\nimport path from \"node:path\";\nimport {{ defineConfig }} from \"vitest/config\";\n\n{prelude}\n\nexport default defineConfig({{\n  resolve: {{\n    alias: [{alias}],\n  }},\n  test: {{ include: [\"tests/**/*.test.ts\"] }},\n}});\n"
    );
    write(p, "vitest.config.ts", &config);
    write(p, "shared/index.ts", "export const s = 1;\n");
    write(p, "src/a.ts", "export const a = () => 1;\n");
    write(p, "src/b.ts", "import { s } from \"@shared\";\nexport const b = () => s;\n");
    write(p, "tests/a.test.ts", "import { expect, it } from \"vitest\";\nimport { a } from \"../src/a\";\nit(\"a\", () => expect(a()).toBe(1));\n");
    write(p, "tests/b.test.ts", "import { expect, it } from \"vitest\";\nimport { b } from \"../src/b\";\nit(\"b\", () => expect(b()).toBe(1));\n");
    write(p, ".gitignore", ".trimtest/\n");
    commit(p);
    let old = std::fs::read_to_string(p.join(changed)).unwrap();
    write(p, changed, &old.replace('1', "2"));
    let o = tm(p, &["select", "--base", "HEAD", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)));
    let a = v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == "vitest").unwrap_or_else(|| panic!("no vitest: {v}"));
    let mut t: Vec<String> = a["selected"].as_array().unwrap().iter().map(|s| s["test"].as_str().unwrap().to_string()).collect();
    t.sort();
    t
}

const HERE: &str = "const here = path.dirname(fileURLToPath(import.meta.url));";

#[test]
fn esm_dirname_constant_alias_is_read() {
    let alias = r#"{ find: "@shared", replacement: path.resolve(here, "shared/index.ts") }"#;
    assert_eq!(selected(alias, HERE, "src/a.ts"), ["tests/a.test.ts"]);
    // soundness: the aliased file still reaches its importer's test
    assert_eq!(selected(alias, HERE, "shared/index.ts"), ["tests/b.test.ts"]);
}

#[test]
fn import_meta_dirname_alias_is_read() {
    let alias = r#"{ find: "@shared", replacement: path.join(import.meta.dirname, "shared/index.ts") }"#;
    assert_eq!(selected(alias, "", "src/a.ts"), ["tests/a.test.ts"]);
    assert_eq!(selected(alias, "", "shared/index.ts"), ["tests/b.test.ts"]);
}

#[test]
fn anchored_literal_regex_alias_is_read() {
    let alias = r#"{ find: /^@shared$/, replacement: path.resolve(__dirname, "shared/index.ts") }"#;
    assert_eq!(selected(alias, "", "src/a.ts"), ["tests/a.test.ts"]);
    assert_eq!(selected(alias, "", "shared/index.ts"), ["tests/b.test.ts"]);
}

#[test]
fn a_dirname_constant_that_is_not_trusted_still_widens() {
    // `let` may be reassigned; a shadowing parameter names something else.
    for prelude in ["let here = path.dirname(fileURLToPath(import.meta.url));", "const here = path.dirname(fileURLToPath(import.meta.url));\nconst f = (here) => here;"] {
        let alias = r#"{ find: "@shared", replacement: path.resolve(here, "shared/index.ts") }"#;
        assert_eq!(selected(alias, prelude, "src/a.ts"), ["tests/a.test.ts", "tests/b.test.ts"], "{prelude}");
    }
    // a capture-group regex with `$1` stays unreadable
    let alias = r#"{ find: /^@(shared)$/, replacement: path.resolve(__dirname, "$1/index.ts") }"#;
    assert_eq!(selected(alias, "", "src/a.ts"), ["tests/a.test.ts", "tests/b.test.ts"]);
}
