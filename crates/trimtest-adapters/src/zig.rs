use crate::pathdeps;
use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use trimtest_core::{Adapter, Command, Extracted, Index};

const ZIG_STYLE: Style = Style {
    line_comment: "//",
    block_comments: false,
    nested_blocks: false,
    backtick_strings: false,
    triple_quotes: false,
    rust_raw: false,
    zig_multiline: true,
    single_quote: SingleQuote::Char,
    keep_comment: keep_nothing,
};

pub struct Zig {
    pub root: String,
}

/// An `@import` argument that names a data file (`config.zon`, `table.txt`) rather than a Zig module. Module
/// names have no dot (`std`); a `.zig` path is a module.
fn is_data_file(spec: &str) -> bool {
    let last = spec.rsplit(['/', '\\']).next().unwrap_or(spec);
    last.contains('.') && !spec.ends_with(".zig")
}

/// The files a literal path names, tried against each base directory. An absolute path names a file outside
/// the tree, and joining it would re-root it, so it widens. A path that cannot be normalized (it climbs out of
/// the root) is not a name we can give, so it widens too.
fn literal_read(path: &str, bases: &[&str]) -> Vec<String> {
    if path.starts_with('/') || path.starts_with('\\') || path.as_bytes().get(1) == Some(&b':') {
        return vec!["**".into()];
    }
    let found: Vec<String> = bases.iter().filter_map(|base| normalize(&join(base, path))).collect();
    if found.is_empty() {
        vec!["**".into()]
    } else {
        found
    }
}

impl Adapter for Zig {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "zig".into()
        } else {
            format!("zig@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "zig" && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_clike(src, &ZIG_STYLE)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static IMP: OnceLock<Regex> = OnceLock::new();
        static TEST: OnceLock<Regex> = OnceLock::new();
        let imp = IMP.get_or_init(|| Regex::new(r#"@import\("([^"]+)"\)"#).unwrap());
        let test = TEST.get_or_init(|| Regex::new(r#"(?m)^\s*test\b\s*(?:"|\{|[A-Za-z_@])"#).unwrap());
        // `@import("config.zon")` loads a data file, not a module: it is read the way `@embedFile` reads.
        // Module imports are `.zig` paths and bare names (`std`, build.zig module names).
        let mut imports: Vec<String> = Vec::new();
        let mut data_imports: Vec<String> = Vec::new();
        for c in imp.captures_iter(src) {
            let spec = c[1].to_string();
            if is_data_file(&spec) {
                data_imports.push(spec);
            } else {
                imports.push(spec);
            }
        }
        // Bare names other than the compiler's own (`std`, `builtin`, `root`) are modules `build.zig` maps to files.
        if imports.iter().any(|i| !i.ends_with(".zig") && !matches!(i.as_str(), "std" | "builtin" | "root" | "c")) {
            imports.push(trimtest_core::adapter::ANY_SPEC.to_string());
        }
        // A computed `@import(x)` argument names no file at all.
        static ANY_IMP: OnceLock<Regex> = OnceLock::new();
        if re(&ANY_IMP, r"@import\s*\(").find_iter(src).count() != imp.find_iter(src).count() {
            imports.push(trimtest_core::adapter::ANY_SPEC.to_string());
        }
        imports.sort();
        imports.dedup();
        // Files read at build time without being imported. `@embedFile` paths are relative to the importing
        // file; `@cInclude` headers are searched beside it and on the include path (the project root, in practice).
        static CALL: OnceLock<Regex> = OnceLock::new();
        static LIT: OnceLock<Regex> = OnceLock::new();
        let call = re(&CALL, r#"@(embedFile|cInclude)\s*\("#);
        // The whole argument must be one plain string literal followed by `)`. Anything else (`name`,
        // `"a" ++ b`, an escaped quote, an empty string) is a computed path.
        let lit = re(&LIT, r#"\A\s*"([^"\\]+)"\s*\)"#);
        let mut reads: BTreeSet<String> = BTreeSet::new();
        for c in call.captures_iter(src) {
            let whole = c.get(0).unwrap();
            let arg = &src[whole.end()..];
            let Some(l) = lit.captures(arg) else {
                reads.insert("**".into());
                continue;
            };
            // `@embedFile` paths are relative to the importer; `@cInclude` headers are also searched on the include
            // path (the project root).
            // A bare name with no separator or extension is an anonymous import `build.zig` maps to a file.
            if &c[1] == "embedFile" && !l[1].contains(['/', '\\', '.']) {
                reads.insert("**".into());
            }
            let bases = if &c[1] == "embedFile" { vec![parent(rel)] } else { vec![parent(rel), self.root.as_str()] };
            reads.extend(literal_read(&l[1], &bases));
        }
        // Data files named by `@import` are relative to the importer, like `@embedFile`.
        for spec in &data_imports {
            reads.extend(literal_read(spec, &[parent(rel)]));
        }
        // C sources and headers reached through `@cImport` or `build.zig`'s C source lists are not named by any import.
        static CIMP: OnceLock<Regex> = OnceLock::new();
        let is_build = file_name(rel) == "build.zig";
        if re(&CIMP, r"@cImport\b|@cInclude\b|\baddCSourceFiles?\b|\baddIncludePath\b|\bc_source_files\b").is_match(src) {
            for x in ["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "m", "mm", "s", "S"] {
                reads.insert(format!("**/*.{x}"));
            }
        }
        if is_build {
            // `b.path("src/x.zig")` and friends: files build.zig wires in without importing.
            static PATH: OnceLock<Regex> = OnceLock::new();
            static PLIT: OnceLock<Regex> = OnceLock::new();
            let calls = re(&PATH, r"\b(?:path|lazyPath|cwd_relative|root_source_file|addAnonymousImport|addAnonymousImport)\s*[(=]");
            let plit = re(&PLIT, r#"\A\s*"([^"\\]+)"\s*[,)]"#);
            for m in calls.find_iter(src) {
                let tail = &src[m.end()..];
                let arg = tail.trim_start().strip_prefix("b.path(").map(|t| t.to_string()).unwrap_or_else(|| tail.to_string());
                match plit.captures(&arg) {
                    Some(l) => reads.extend(literal_read(&l[1], &[parent(rel)])),
                    None => {
                        reads.insert("**".into());
                    }
                }
            }
        }
        Extracted { imports, provides: vec![], is_test: is_build || test.is_match(src), reads: reads.into_iter().collect() }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        // The compiler's own repository builds and tests the standard library it holds, not an installed one.
        if spec == "std" {
            return Some(join(&self.root, "lib/std/std.zig")).filter(|p| idx.has(p)).into_iter().collect();
        }
        // Other named modules (those of build.zig) are not files; build.zig changes force a full run.
        if !spec.ends_with(".zig") {
            return vec![];
        }
        match normalize(&join(parent(from), spec)) {
            Some(p) if idx.has(&p) => vec![p],
            _ => vec![],
        }
    }
    fn path_dependencies(&self, repo: &Path) -> Vec<String> {
        pathdeps::closure([self.root.clone()], |d| pathdeps::zig(repo, d))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["build.zig", "build.zig.zon"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
        // `zig build test` is the only reliable entry point (named modules live in build.zig).
        vec![Command { cwd: self.root.clone(), argv: vec!["zig".into(), "build".into(), "test".into(), "--summary".into(), "all".into()] }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trimtest_core::glob;

    fn zig() -> Zig {
        Zig { root: String::new() }
    }

    #[test]
    fn import_of_a_project_file_is_an_import_not_a_read() {
        let e = zig().extract("src/b.zig", "const a = @import(\"a.zig\");\n");
        assert_eq!(e.imports, vec!["a.zig".to_string()]);
        assert!(e.reads.is_empty());
    }

    #[test]
    fn zon_import_is_a_read_of_the_data_file_not_a_module() {
        // `@import("config.zon")` loads a ZON data file: changing it must select the importer.
        let e = zig().extract("src/b.zig", "const cfg = @import(\"config.zon\");\n");
        assert_eq!(e.reads, vec!["src/config.zon".to_string()]);
        assert!(e.imports.is_empty(), "{:?}", e.imports);
    }

    #[test]
    fn zon_import_resolves_parent_directories() {
        let e = zig().extract("src/nested/b.zig", "const cfg = @import(\"../config.zon\");\n");
        assert_eq!(e.reads, vec!["src/config.zon".to_string()]);
    }

    #[test]
    fn non_zig_extension_import_is_a_read_and_named_modules_stay_imports() {
        let e = zig().extract("src/b.zig", "const t = @import(\"table.txt\");\nconst s = @import(\"std\");\n");
        assert_eq!(e.reads, vec!["src/table.txt".to_string()]);
        assert_eq!(e.imports, vec!["std".to_string()]);
    }

    #[test]
    fn absolute_zon_import_widens_instead_of_being_rerooted() {
        let e = zig().extract("src/b.zig", "const cfg = @import(\"/etc/config.zon\");\n");
        assert!(e.reads.iter().any(|g| glob::matches(g, "top.txt")), "an absolute data import must widen: {:?}", e.reads);
    }

    #[test]
    fn embedfile_literal_reads_the_file_beside_the_importer() {
        let e = zig().extract("src/b.zig", "const d = @embedFile(\"data.json\");\n");
        assert_eq!(e.reads, vec!["src/data.json".to_string()]);
        assert!(e.imports.is_empty());
    }

    #[test]
    fn embedfile_literal_resolves_parent_directories() {
        let e = zig().extract("src/nested/b.zig", "const d = @embedFile(\"../data.json\");\n");
        assert_eq!(e.reads, vec!["src/data.json".to_string()]);
    }

    #[test]
    fn cinclude_literal_reads_the_header() {
        let e = zig().extract("src/b.zig", "const c = @cImport({\n    @cInclude(\"header.h\");\n});\n");
        assert!(e.reads.contains(&"src/header.h".to_string()), "{:?}", e.reads);
    }

    #[test]
    fn computed_embedfile_widens_to_every_file() {
        let e = zig().extract("src/b.zig", "const d = @embedFile(name);\n");
        assert!(!e.reads.is_empty(), "a computed path must not be read as nothing");
        for changed in ["src/data.json", "assets/deep/x.bin", "top.txt"] {
            assert!(e.reads.iter().any(|g| glob::matches(g, changed)), "{changed} not covered by {:?}", e.reads);
        }
    }

    #[test]
    fn computed_cinclude_widens_to_every_file() {
        let e = zig().extract("src/b.zig", "const c = @cImport({ @cInclude(hdr); });\n");
        assert!(e.reads.iter().any(|g| glob::matches(g, "include/x.h")), "{:?}", e.reads);
    }

    #[test]
    fn concatenated_embedfile_widens_to_every_file() {
        let e = zig().extract("src/b.zig", "const d = @embedFile(\"data\" ++ \".json\");\n");
        assert!(e.reads.iter().any(|g| glob::matches(g, "top.txt")), "a concatenated path must widen: {:?}", e.reads);
    }

    #[test]
    fn concatenated_cinclude_widens_to_every_file() {
        let e = zig().extract("src/b.zig", "const c = @cImport({ @cInclude(\"h\" ++ x); });\n");
        assert!(e.reads.iter().any(|g| glob::matches(g, "top.txt")), "a concatenated header must widen: {:?}", e.reads);
    }

    #[test]
    fn absolute_embedfile_literal_widens_instead_of_being_rerooted() {
        // `src/b.zig` + `/etc/x` must not become `src/etc/x`: the literal names a file outside the project tree.
        let e = zig().extract("src/b.zig", "const d = @embedFile(\"/etc/x\");\n");
        assert!(e.reads.iter().any(|g| glob::matches(g, "top.txt")), "an absolute path must widen: {:?}", e.reads);
    }

    use trimtest_core::adapter::ANY_SPEC;

    #[test]
    fn named_module_import_widens_but_builtin_names_do_not() {
        let named = zig().extract("src/b.zig", "const m = @import(\"mylib\");\n");
        assert!(named.imports.contains(&ANY_SPEC.to_string()), "a build.zig module name can be any file: {:?}", named.imports);
        let std = zig().extract("src/b.zig", "const std = @import(\"std\");\nconst b = @import(\"builtin\");\nconst r = @import(\"root\");\n");
        assert!(!std.imports.contains(&ANY_SPEC.to_string()), "{:?}", std.imports);
    }

    #[test]
    fn bare_name_embedfile_is_an_anonymous_import_and_widens() {
        let e = zig().extract("src/b.zig", "const d = @embedFile(\"payload\");\n");
        assert!(e.reads.iter().any(|g| glob::matches(g, "assets/x.bin")), "{:?}", e.reads);
    }

    #[test]
    fn cimport_reads_c_sources_and_headers() {
        let e = zig().extract("src/b.zig", "const c = @cImport(@cInclude(\"stdio.h\"));\n");
        for changed in ["vendor/lib.c", "include/lib.h", "src/x.cpp"] {
            assert!(e.reads.iter().any(|g| glob::matches(g, changed)), "{changed}: {:?}", e.reads);
        }
        assert!(!zig().extract("src/b.zig", "const x = 1;\n").reads.iter().any(|g| glob::matches(g, "a.c")));
    }

    #[test]
    fn computed_import_widens() {
        for src in ["const m = @import(name);\n", "const m = @import(\"a\" ++ \".zig\");\n"] {
            assert!(zig().extract("src/b.zig", src).imports.contains(&ANY_SPEC.to_string()), "{src}");
        }
    }

    #[test]
    fn files_build_zig_names_make_it_selected() {
        // `zig build test` runs the whole suite, so the only question is whether anything runs: build.zig is a test
        // that reads every file it names.
        let e = zig().extract(
            "build.zig",
            "pub fn build(b: *std.Build) void {\n    const m = b.createModule(.{ .root_source_file = b.path(\"src/lib.zig\") });\n    exe.addCSourceFile(.{ .file = b.path(\"c/a.c\") });\n}\n",
        );
        assert!(e.is_test);
        assert!(e.reads.contains(&"src/lib.zig".to_string()) && e.reads.contains(&"c/a.c".to_string()), "{:?}", e.reads);
        let d = zig().extract("build.zig", "const p = b.path(dir);\n");
        assert!(d.reads.iter().any(|g| glob::matches(g, "anything/x.zig")), "{:?}", d.reads);
    }
}
