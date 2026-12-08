//! Zig build-time reads: `@embedFile` and `@cInclude` name files that are not imported, so a change to
//! the embedded or included file must select the file that reads it. No zig toolchain is needed: selection is parse-only.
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

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

fn selected(d: &TempDir) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn embedfile_target_selects_the_file_that_embeds_it() {
    let d = repo(&[
        ("build.zig", "pub fn build(b: *std.Build) void { _ = b; }\n"),
        ("src/data.json", "{\"v\": 1}\n"),
        ("src/b.zig", "const d = @embedFile(\"data.json\");\npub fn b() usize { return d.len; }\ntest \"b\" { }\n"),
        ("src/c.zig", "pub fn c() i32 { return 3; }\ntest \"c\" { }\n"),
    ]);
    assert_eq!(selected(&d), set(&[]), "unchanged tree selects nothing");
    write(d.path(), "src/data.json", "{\"v\": 2}\n");
    assert_eq!(selected(&d), set(&["src/b.zig"]));
}

#[test]
fn embedfile_target_selects_importers_of_the_embedder() {
    let d = repo(&[
        ("build.zig", "pub fn build(b: *std.Build) void { _ = b; }\n"),
        ("src/data.json", "{\"v\": 1}\n"),
        ("src/b.zig", "const d = @embedFile(\"data.json\");\npub fn b() usize { return d.len; }\n"),
        ("src/d.zig", "const b = @import(\"b.zig\");\ntest \"d\" { _ = b.b(); }\n"),
        ("src/c.zig", "pub fn c() i32 { return 3; }\ntest \"c\" { }\n"),
    ]);
    write(d.path(), "src/data.json", "{\"v\": 2}\n");
    assert_eq!(selected(&d), set(&["src/d.zig"]));
}

#[test]
fn cinclude_header_selects_the_file_that_includes_it() {
    let d = repo(&[
        ("build.zig", "pub fn build(b: *std.Build) void { _ = b; }\n"),
        ("src/shim.h", "int f(void);\n"),
        ("src/s.zig", "const c = @cImport({ @cInclude(\"shim.h\"); });\npub fn s() i32 { return c.f(); }\n"),
        ("src/t.zig", "const s = @import(\"s.zig\");\ntest \"t\" { _ = s.s(); }\n"),
        ("src/c.zig", "pub fn c() i32 { return 3; }\ntest \"c\" { }\n"),
    ]);
    write(d.path(), "src/shim.h", "int f(void) { return 2; }\n");
    assert_eq!(selected(&d), set(&["src/t.zig"]));
}

#[test]
fn computed_embedfile_widens_to_any_changed_file() {
    let d = repo(&[
        ("build.zig", "pub fn build(b: *std.Build) void { _ = b; }\n"),
        ("assets/blob.bin", "x"),
        ("src/p.zig", "fn load(name: []const u8) void { _ = @embedFile(name); }\ntest \"p\" { }\n"),
        ("src/c.zig", "pub fn c() i32 { return 3; }\ntest \"c\" { }\n"),
    ]);
    write(d.path(), "assets/blob.bin", "y");
    assert_eq!(selected(&d), set(&["src/p.zig"]));
}

#[test]
fn concatenated_embedfile_path_widens_to_any_changed_file() {
    // The path is built by concatenation, so no literal names `data.json`: only the widened read can select `main.zig`.
    let d = repo(&[
        ("build.zig", "pub fn build(b: *std.Build) void { _ = b; }\n"),
        ("src/data.json", "{\"v\": 1}\n"),
        ("src/main.zig", "const d = @embedFile(\"data\" ++ \".json\");\ntest \"m\" { _ = d.len; }\n"),
        ("src/c.zig", "pub fn c() i32 { return 3; }\ntest \"c\" { }\n"),
    ]);
    write(d.path(), "src/data.json", "{\"v\": 2}\n");
    assert_eq!(selected(&d), set(&["src/main.zig"]));
}

#[test]
fn embedded_file_selects_the_test_that_imports_its_embedder() {
    // `lib.zig` embeds `assets/blob.bin` by path and is not itself a test. `main.zig` imports it and never names
    // `blob.bin`, so the mention rule cannot catch it: only the read edge (through the import) selects `main.zig`.
    let d = repo(&[
        ("build.zig", "pub fn build(b: *std.Build) void { _ = b; }\n"),
        ("assets/blob.bin", "x"),
        ("src/lib.zig", "const blob = @embedFile(\"../assets/blob.bin\");\npub fn len() usize { return blob.len; }\n"),
        ("src/main.zig", "const lib = @import(\"lib.zig\");\ntest \"main\" { _ = lib.len(); }\n"),
        ("src/c.zig", "pub fn c() i32 { return 3; }\ntest \"c\" { }\n"),
    ]);
    write(d.path(), "assets/blob.bin", "y");
    assert_eq!(selected(&d), set(&["src/main.zig"]));
}
