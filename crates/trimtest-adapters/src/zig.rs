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
        let mut imports: Vec<String> = imp.captures_iter(src).map(|c| c[1].to_string()).collect();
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
            let path = &l[1];
            // `@embedFile` paths are relative to the importer; `@cInclude` headers are also searched on the include
            // path (the project root). An absolute literal names a file outside the tree: joining it would re-root it.
            if path.starts_with('/') || path.starts_with('\\') || path.as_bytes().get(1) == Some(&b':') {
                reads.insert("**".into());
                continue;
            }
            let bases = if &c[1] == "embedFile" { vec![parent(rel)] } else { vec![parent(rel), self.root.as_str()] };
            let found: Vec<String> = bases.iter().filter_map(|base| normalize(&join(base, path))).collect();
            // A literal that cannot be normalized (it climbs out of the root) is not a path we can name: widen.
            if found.is_empty() {
                reads.insert("**".into());
            }
            reads.extend(found);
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
}
