use crate::util::*;
use regex::Regex;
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
    fn extract(&self, _rel: &str, src: &str) -> Extracted {
        static IMP: OnceLock<Regex> = OnceLock::new();
        static TEST: OnceLock<Regex> = OnceLock::new();
        let imp = IMP.get_or_init(|| Regex::new(r#"@import\("([^"]+)"\)"#).unwrap());
        let test = TEST.get_or_init(|| Regex::new(r#"(?m)^\s*test\b\s*(?:"|\{|[A-Za-z_@])"#).unwrap());
        let mut imports: Vec<String> = imp.captures_iter(src).map(|c| c[1].to_string()).collect();
        imports.sort();
        imports.dedup();
        Extracted { imports, provides: vec![], is_test: test.is_match(src), reads: vec![] }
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
