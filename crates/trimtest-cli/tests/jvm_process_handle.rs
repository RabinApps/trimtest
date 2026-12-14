//! `ProcessHandle` only looks at processes (`current().pid()`); it cannot start one, so a test that reaches it keeps
//! its precise dependencies. `ProcessBuilder` starts a program, so it still depends on every file (#85). Static.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn trimtest(root: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(root).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// `HelperTest` calls `statement`; `MathTest` only uses `Math`. Returns what an edit to `Math` selects.
fn selected_after_math_edit(statement: &str) -> BTreeSet<String> {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "build.gradle", "plugins { id 'java' }\n");
    write(r, "src/main/java/com/acme/Math.java", "package com.acme;\n\npublic class Math {\n    public static int add(int a, int b) {\n        return a + b;\n    }\n}\n");
    write(r, "src/test/java/com/acme/MathTest.java", "package com.acme;\n\nimport org.junit.jupiter.api.Test;\n\nclass MathTest {\n    @Test\n    void adds() {\n        Math.add(1, 2);\n    }\n}\n");
    let helper = format!("package com.acme;\n\nimport org.junit.jupiter.api.Test;\n\nclass HelperTest {{\n    @Test\n    void runs() throws Exception {{\n        {statement}\n    }}\n}}\n");
    write(r, "src/test/java/com/acme/HelperTest.java", &helper);
    trimtest(r, &["record"]);
    write(r, "src/main/java/com/acme/Math.java", "package com.acme;\n\npublic class Math {\n    public static int add(int a, int b) {\n        return b + a;\n    }\n}\n");
    trimtest(r, &["select", "--paths"]).lines().map(String::from).collect()
}

const MATH: &str = "src/test/java/com/acme/MathTest.java";
const HELPER: &str = "src/test/java/com/acme/HelperTest.java";

#[test]
fn process_handle_alone_is_not_a_spawn() {
    let got = selected_after_math_edit("long pid = ProcessHandle.current().pid();");
    assert_eq!(got, [MATH.to_string()].into(), "{got:?}");
}

#[test]
fn process_builder_still_depends_on_every_file() {
    let got = selected_after_math_edit("new ProcessBuilder(\"true\").start();");
    assert_eq!(got, [MATH.to_string(), HELPER.to_string()].into(), "{got:?}");
}
