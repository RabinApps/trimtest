//! Fingerprint properties: `token_stream` is the semantic fingerprint input.
//! Stable under whitespace / comment / line-ending edits, and it must CHANGE when an identifier,
//! literal or operator changes (the unsound direction is a code change with an unchanged stream).
use proptest::prelude::*;
use trimtest_graph::{token_stream, Lang};

#[derive(Debug, Clone)]
enum Operand {
    Id(String),
    Int(u32),
    Str(String),
}

#[derive(Debug, Clone)]
struct Stmt {
    target: String,
    lhs: Operand,
    op: &'static str,
    rhs: Operand,
}

const IDS: &[&str] = &["alpha", "beta", "gamma", "delta", "total", "count"];

fn operand() -> impl Strategy<Value = Operand> {
    prop_oneof![
        proptest::sample::select(IDS).prop_map(|s| Operand::Id(s.to_string())),
        (0u32..1000).prop_map(Operand::Int),
        "[a-z]{1,5}".prop_map(Operand::Str),
    ]
}

fn stmts(ops: &'static [&'static str]) -> impl Strategy<Value = Vec<Stmt>> {
    proptest::collection::vec((proptest::sample::select(IDS), operand(), proptest::sample::select(ops), operand()).prop_map(|(t, lhs, op, rhs)| Stmt { target: t.to_string(), lhs, op, rhs }), 1..5)
}

fn operand_src(o: &Operand) -> String {
    match o {
        Operand::Id(s) => s.clone(),
        Operand::Int(n) => n.to_string(),
        Operand::Str(s) => format!("\"{s}\""),
    }
}

/// `pad` = whitespace between tokens; `noise` = comments and blank lines when true.
fn render(lang: Lang, body: &[Stmt], pad: &str, noise: bool, eol: &str) -> String {
    let py = lang == Lang::Python;
    let mut out = String::new();
    if noise {
        out.push_str(&format!("{}plain words{eol}", if py { "# " } else { "// " }));
        out.push_str(eol);
    }
    out.push_str(if py { "def f(x):" } else { "function f(x) {" });
    out.push_str(eol);
    for s in body {
        let ind = if py { "    " } else { "  " };
        if noise {
            out.push_str(&format!("{ind}{}another comment{eol}", if py { "# " } else { "// " }));
            out.push_str(eol);
        }
        let kw = if py { "" } else { "let " };
        let semi = if py { "" } else { ";" };
        // Keyword operators (`and`, `or`) need real spaces to stay separate tokens.
        let opad = if s.op.chars().all(|c| c.is_alphabetic()) { " " } else { pad };
        out.push_str(&format!("{ind}{kw}{}{pad}={pad}{}{opad}{}{opad}{}{semi}", s.target, operand_src(&s.lhs), s.op, operand_src(&s.rhs)));
        if noise {
            out.push_str(&format!("  {}trailing", if py { "# " } else { "/* b */ // " }));
        }
        out.push_str(eol);
    }
    out.push_str(&format!("{}return x{}{eol}", if py { "    " } else { "  " }, if py { "" } else { ";" }));
    if !py {
        out.push_str(&format!("}}{eol}"));
    }
    out
}

const PY_OPS: &[&str] = &["+", "-", "*", "//", "%", "==", "<", "and", "or", "|"];
const JS_OPS: &[&str] = &["+", "-", "*", "/", "%", "===", "<", "&&", "||", "|"];

fn ops_for(lang: Lang) -> &'static [&'static str] {
    if lang == Lang::Python {
        PY_OPS
    } else {
        JS_OPS
    }
}

/// Replace exactly one token with a different one.
fn mutate(lang: Lang, body: &[Stmt], which: usize, field: usize, seed: u32) -> Vec<Stmt> {
    let mut v = body.to_vec();
    let i = which % v.len();
    let s = &mut v[i];
    let ops = ops_for(lang);
    let flip = |o: &Operand| match o {
        Operand::Id(x) => Operand::Id(format!("{x}z")),
        Operand::Int(n) => Operand::Int(n + 1 + seed % 7),
        Operand::Str(x) => Operand::Str(format!("{x}q")),
    };
    match field % 4 {
        0 => s.target.push('z'),
        1 => s.lhs = flip(&s.lhs),
        2 => {
            let cur = ops.iter().position(|o| *o == s.op).unwrap();
            s.op = ops[(cur + 1 + seed as usize % (ops.len() - 1)) % ops.len()];
        }
        _ => s.rhs = flip(&s.rhs),
    }
    v
}

fn lang() -> impl Strategy<Value = Lang> {
    prop_oneof![Just(Lang::Python), Just(Lang::JavaScript), Just(Lang::TypeScript)]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    /// Whitespace, comments, blank lines and CRLF never change the stream.
    #[test]
    fn formatting_edits_keep_the_stream(l in lang(), body in stmts(PY_OPS), pad in "[ ]{0,3}", noise in any::<bool>()) {
        let body: Vec<Stmt> = if l == Lang::Python { body } else { body.into_iter().map(|mut s| { s.op = JS_OPS[PY_OPS.iter().position(|o| *o == s.op).unwrap()]; s }).collect() };
        let base = token_stream(l, &render(l, &body, " ", false, "\n"));
        prop_assert!(base.is_some(), "generated source must parse");
        for (p, n, e) in [(pad.as_str(), noise, "\n"), (" ", false, "\r\n"), (pad.as_str(), true, "\r\n")] {
            let src = render(l, &body, p, n, e);
            prop_assert_eq!(token_stream(l, &src), base.clone(), "{:?}", src);
        }
    }

    /// Changing one identifier, literal or operator changes the stream.
    #[test]
    fn code_edits_change_the_stream(l in lang(), body in stmts(PY_OPS), which in any::<usize>(), field in any::<usize>(), seed in any::<u32>(), noise in any::<bool>()) {
        let body: Vec<Stmt> = if l == Lang::Python { body } else { body.into_iter().map(|mut s| { s.op = JS_OPS[PY_OPS.iter().position(|o| *o == s.op).unwrap()]; s }).collect() };
        let edited = mutate(l, &body, which, field, seed);
        let a = token_stream(l, &render(l, &body, " ", false, "\n"));
        let b = token_stream(l, &render(l, &edited, " ", noise, "\n"));
        prop_assert!(a.is_some() && b.is_some());
        prop_assert!(a != b, "unchanged stream for a real edit:\n{}\n---\n{}", render(l, &body, " ", false, "\n"), render(l, &edited, " ", false, "\n"));
    }

    /// Whitespace inside a string literal is content: it must change the stream.
    #[test]
    fn string_content_whitespace_counts(l in lang(), a in "[a-z]{1,3}", b in "[a-z]{1,3}", gap in 1usize..4) {
        let one = format!("x = \"{a} {b}\"\n");
        let two = format!("x = \"{a}{}{b}\"\n", " ".repeat(gap + 1));
        prop_assert_ne!(token_stream(l, &one), token_stream(l, &two));
    }

    /// Arbitrary text never panics; `Some` means the file parsed cleanly.
    #[test]
    fn garbage_never_panics(l in lang(), src in any::<String>()) {
        let _ = token_stream(l, &src);
    }
}

/// Python semantic comments (coding cookie) and JS pragmas are part of the stream.
#[test]
fn semantic_comments_are_kept() {
    let a = token_stream(Lang::Python, "# coding: latin-1\nx = 1\n");
    let b = token_stream(Lang::Python, "# nothing\nx = 1\n");
    assert_ne!(a, b);
    let a = token_stream(Lang::JavaScript, "/** @jest-environment node */\nx = 1;\n");
    let b = token_stream(Lang::JavaScript, "/** hi */\nx = 1;\n");
    assert_ne!(a, b);
}
