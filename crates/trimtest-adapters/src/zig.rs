use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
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
        found.iter().map(|p| escape_glob(p)).collect()
    }
}

/// `reads` entries are globs: a path must match itself, brackets and all.
fn escape_glob(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '{' | '}') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A header named by `@cInclude`. The include directories come from build.zig, which is not read, so any file
/// ending in the included path may be the one.
fn include_read(path: &str) -> String {
    if path.starts_with('/') || path.starts_with('\\') || path.as_bytes().get(1) == Some(&b':') {
        return "**".into();
    }
    // Leading `./` and `../` are relative to a directory that is not known.
    let mut tail = path;
    while let Some(rest) = tail.strip_prefix("./").or_else(|| tail.strip_prefix("../")) {
        tail = rest;
    }
    match normalize(tail) {
        Some(p) if !p.is_empty() => format!("**/{}", escape_glob(&p)),
        _ => "**".into(),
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
        imports.sort();
        imports.dedup();
        // Files read at build time without being imported. `@embedFile` paths are relative to the importing
        // file; `@cInclude` headers are searched beside it and on the include path.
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
            if &c[1] == "embedFile" {
                reads.extend(literal_read(&l[1], &[parent(rel)]));
            } else {
                reads.insert(include_read(&l[1]));
            }
        }
        // Data files named by `@import` are relative to the importer, like `@embedFile`.
        for spec in &data_imports {
            reads.extend(literal_read(spec, &[parent(rel)]));
        }
        Extracted { imports, provides: vec![], is_test: test.is_match(src), reads: reads.into_iter().collect() }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        // Named modules ("std", build.zig modules) are not files; build.zig changes force a full run.
        if !spec.ends_with(".zig") {
            return vec![];
        }
        match normalize(&join(parent(from), spec)) {
            Some(p) if idx.has(&p) => vec![p],
            _ => vec![],
        }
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
        assert!(e.reads.iter().any(|g| glob::matches(g, "src/header.h")), "{:?}", e.reads);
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

    #[test]
    fn literal_paths_with_glob_characters_read_themselves() {
        let e = zig().extract("src/b.zig", "const d = @embedFile(\"data[1].json\");\nconst e = @embedFile(\"{x}.txt\");\n");
        for changed in ["src/data[1].json", "src/{x}.txt"] {
            assert!(e.reads.iter().any(|g| glob::matches(g, changed)), "{changed} not covered by {:?}", e.reads);
        }
        assert!(!e.reads.iter().any(|g| glob::matches(g, "src/data1.json")), "{:?}", e.reads);
    }

    #[test]
    fn cinclude_header_may_sit_in_any_include_directory() {
        // build.zig's `addIncludePath` is not read, so any file ending in the included path may be the header.
        let e = zig().extract("src/b.zig", "const c = @cImport({ @cInclude(\"shim.h\"); @cInclude(\"../ffi/api.h\"); });\n");
        for changed in ["src/shim.h", "shim.h", "include/shim.h", "deps/x/include/shim.h", "vendor/ffi/api.h"] {
            assert!(e.reads.iter().any(|g| glob::matches(g, changed)), "{changed} not covered by {:?}", e.reads);
        }
        assert!(!e.reads.iter().any(|g| glob::matches(g, "include/myshim.h")), "{:?}", e.reads);
    }
}
