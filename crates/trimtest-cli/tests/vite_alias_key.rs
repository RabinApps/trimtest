//! The word `alias` in a Vite/Vitest config only counts where it is the `alias` key (#123): a comment
//! or a string that mentions it must not make every bare import depend on every file. The same holds
//! for a delegation (`mergeConfig(`, `...base`, a relative import) named only in a comment or a string.
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn commit(d: &Path) {
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        let o = Command::new("git").current_dir(d).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

/// The tests `select --base HEAD` picks after `src/a.ts` changes, in a project with this vitest config.
fn selected_after_a_change(config: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{ "name": "repro", "private": true, "devDependencies": { "vitest": "^3.0.0" } }"#);
    write(p, "vitest.config.ts", config);
    write(p, "src/a.ts", "export const a = () => 1;\n");
    write(p, "src/b.ts", "export const b = () => 2;\n");
    write(p, "tests/a.test.ts", "import { expect, it } from \"vitest\";\nimport { a } from \"../src/a\";\nit(\"a\", () => expect(a()).toBe(1));\n");
    write(p, "tests/b.test.ts", "import { expect, it } from \"vitest\";\nimport { b } from \"../src/b\";\nit(\"b\", () => expect(b()).toBe(2));\n");
    write(p, ".gitignore", ".trimtest/\n");
    commit(p);
    write(p, "src/a.ts", "export const a = () => 3;\n");
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(p).args(["select", "--base", "HEAD", "--json"]).env_remove("GITHUB_OUTPUT").output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)));
    let a = v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == "vitest").unwrap_or_else(|| panic!("no vitest: {v}"));
    let mut t: Vec<String> = a["selected"].as_array().unwrap().iter().map(|s| s["test"].as_str().unwrap().to_string()).collect();
    t.sort();
    t
}

#[test]
fn the_word_alias_outside_the_alias_key_does_not_widen_bare_imports() {
    for config in [
        // the issue's repro
        "import { defineConfig } from \"vitest/config\";\n\n// No alias is configured here.\nexport default defineConfig({\n  test: { include: [\"tests/**/*.test.ts\"] },\n});\n",
        "/* resolve.alias is not\n   needed: there is no alias */\nexport default { test: { include: ['tests/**/*.test.ts'] } };\n",
        "export default { test: { name: 'no alias here', include: ['tests/**/*.test.ts'] } };\n",
        "export default { test: { include: ['tests/**/*.test.ts'], env: { DOCS: 'https://example.com/alias' } } }; // alias docs\n",
    ] {
        assert_eq!(selected_after_a_change(config), ["tests/a.test.ts"], "{config}");
    }
}

#[test]
fn an_alias_key_that_cannot_be_read_still_widens() {
    for config in [
        "import { aliases } from 'shared';\n// the alias map\nexport default { resolve: { alias: aliases }, test: { include: ['tests/**/*.test.ts'] } };\n",
        "import alias from 'shared';\nexport default { resolve: { alias }, test: { include: ['tests/**/*.test.ts'] } };\n",
        "import { aliases } from 'shared';\nexport default { resolve: { \"alias\": aliases }, test: { include: ['tests/**/*.test.ts'] } };\n",
    ] {
        assert_eq!(selected_after_a_change(config), ["tests/a.test.ts", "tests/b.test.ts"], "{config}");
    }
}

#[test]
fn a_delegation_named_only_in_a_comment_or_a_string_does_not_widen() {
    for config in [
        "import { defineConfig } from \"vitest/config\";\n// We used to mergeConfig(base, ...) with ...shared from './vite.base'.\nexport default defineConfig({ test: { include: ['tests/**/*.test.ts'] } });\n",
        "export default { test: { name: 'from ./src ...all', include: ['tests/**/*.test.ts'] } };\n",
    ] {
        assert_eq!(selected_after_a_change(config), ["tests/a.test.ts"], "{config}");
    }
}

#[test]
fn a_delegation_in_code_still_widens() {
    for config in [
        "import { mergeConfig } from 'vitest/config';\nimport base from './vite.base';\n// the base config\nexport default mergeConfig(base, { test: { include: ['tests/**/*.test.ts'] } });\n",
        "import base from 'shared-config';\nexport default { ...base, test: { include: ['tests/**/*.test.ts'] } };\n",
    ] {
        assert_eq!(selected_after_a_change(config), ["tests/a.test.ts", "tests/b.test.ts"], "{config}");
    }
}
