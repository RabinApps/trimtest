//! A Spring name reference widens to every file, but that guess is not proof that a test covers a change: `--strict`
//! must still run everything for a file no test names (CodeRabbit 4876019330).
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn bin(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

const LITERAL: &str = "src/test/java/p/LiteralTest.java";
const CONSTANT: &str = "src/test/java/p/ConstantTest.java";

fn strict_selection(annotation: &str) -> BTreeSet<String> {
    let d = tempfile::tempdir().unwrap();
    let literal = format!("package p;\nclass LiteralTest {{\n    {annotation} Object a;\n    @Test void t() {{}}\n}}\n");
    write(d.path(), "build.gradle.kts", "plugins { java }\n");
    write(d.path(), "src/main/java/p/XmlSender.java", "package p;\npublic class XmlSender { int v() { return 1; } }\n");
    write(d.path(), "src/main/java/p/Names.java", "package p;\npublic class Names { public static final String FAST = \"fast\"; }\n");
    write(d.path(), LITERAL, &literal);
    write(d.path(), CONSTANT, "package p;\nclass ConstantTest {\n    @Qualifier(Names.FAST) Object a;\n    @Test void t() {}\n}\n");
    bin(d.path(), &["record"]);
    write(d.path(), "src/main/java/p/XmlSender.java", "package p;\npublic class XmlSender { int v() { return 2; } }\n");
    assert!(bin(d.path(), &["select", "--paths"]).contains(LITERAL), "the guess still selects the test");
    bin(d.path(), &["select", "--strict", "--paths"]).lines().map(String::from).collect()
}

#[test]
fn a_guessed_spring_link_does_not_satisfy_strict() {
    for annotation in ["@Qualifier(\"other\")", "@Resource(name = \"other\")"] {
        let selected = strict_selection(annotation);
        assert!(selected.contains(CONSTANT) && selected.contains(LITERAL), "{annotation}: {selected:?}");
    }
}

/// A test that does name the changed file still observes it, so strict does not widen.
#[test]
fn a_named_link_still_satisfies_strict() {
    let selected = strict_selection("@Qualifier(\"other\") XmlSender s;");
    assert!(selected.contains(LITERAL) && !selected.contains(CONSTANT), "{selected:?}");
}
