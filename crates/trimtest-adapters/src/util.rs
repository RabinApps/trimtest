use regex::Regex;
use std::sync::OnceLock;
use trimtest_core::{hash_str, Unit, UnitKind};
use trimtest_graph::{RawKind, RawUnit};

/// Compile `pat` once into `cell` and return it. Patterns are literals: a bad one is a bug.
pub fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// A tree-sitter unit as the core's `Unit` (fingerprint = hash of the token stream).
pub fn raw_unit(u: RawUnit) -> Unit {
    Unit {
        key: u.key,
        kind: match u.kind {
            RawKind::Func => UnitKind::Func,
            RawKind::Class => UnitKind::Class,
            RawKind::Stmt => UnitKind::Stmt,
        },
        hash: hash_str(&u.tokens),
        names: u.names,
        refs: u.refs,
        lines: u.body,
    }
}

/// How a C-like language writes comments, strings and character literals.
pub struct Style {
    pub line_comment: &'static str,
    pub block_comments: bool,
    pub nested_blocks: bool,
    /// Go raw strings.
    pub backtick_strings: bool,
    /// Java/Kotlin/Swift text blocks.
    pub triple_quotes: bool,
    /// Rust raw strings `r"..."`, `r#"..."#`.
    pub rust_raw: bool,
    /// Zig multi-line string lines (`\\text` to the end of the line).
    pub zig_multiline: bool,
    pub single_quote: SingleQuote,
    /// Comments whose text must stay part of the fingerprint (directives, doc comments).
    pub keep_comment: fn(&str) -> bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SingleQuote {
    /// `'x'` is a character literal (Go, Java, Kotlin, Swift).
    Char,
    /// `'...'` is a string (Dart).
    Str,
    /// `'a'` is a character but `'a` is a lifetime (Rust).
    RustChar,
    /// C#: `'x'` is a character, and `@"..."`, `$"..."`, `$@"..."`, `@$"..."` are verbatim / interpolated strings
    /// (a backslash does not escape in a verbatim string, `""` does; `{...}` holds code in an interpolated one).
    CSharp,
}

/// End (exclusive) of a C# string literal whose prefix (`@`, `$`, `$@`, `@$`) starts at `i`, or `None` when `i` does
/// not start one. An interpolation hole `{...}` may hold strings of its own; `{{` and `}}` are literal braces.
fn csharp_string_end(b: &[u8], i: usize) -> Option<usize> {
    let n = b.len();
    let (mut verbatim, mut interp, mut j) = (false, false, i);
    while j < n && j < i + 2 && (b[j] == b'@' || b[j] == b'$') {
        if b[j] == b'@' {
            verbatim = true;
        } else {
            interp = true;
        }
        j += 1;
    }
    if j == i || j >= n || b[j] != b'"' || (j - i == 2 && !(verbatim && interp)) || (!interp && !verbatim) {
        return None;
    }
    // `$"""` raw strings are handled by the triple-quote rule.
    if interp && !verbatim && b[j..].starts_with(b"\"\"\"") {
        return None;
    }
    j += 1;
    while j < n {
        match b[j] {
            b'\\' if !verbatim => j += 2,
            b'"' if verbatim && j + 1 < n && b[j + 1] == b'"' => j += 2,
            b'"' => return Some(j + 1),
            b'{' if interp && j + 1 < n && b[j + 1] == b'{' => j += 2,
            b'{' if interp => {
                // A hole: skip to its matching `}`, stepping over nested string and char literals.
                let mut depth = 1;
                j += 1;
                while j < n && depth > 0 {
                    match b[j] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        b'"' => {
                            j += 1;
                            while j < n && b[j] != b'"' {
                                j += if b[j] == b'\\' { 2 } else { 1 };
                            }
                        }
                        b'\'' if j + 2 < n && (b[j + 2] == b'\'' || b[j + 1] == b'\\') => {
                            j += if b[j + 1] == b'\\' { 3 } else { 2 };
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
            _ => j += 1,
        }
    }
    Some(n)
}

/// Fingerprint of C-like source that ignores comments and whitespace but never looks inside a
/// string: a `//` or an indentation change inside a raw string or text block changes behaviour
/// and therefore changes the fingerprint. Plain per-line stripping gets those wrong.
pub fn fp_clike(src: &str, st: &Style) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let n = b.len();
    // Positions of the separator spaces we emitted (never inside a string), so spaces next to
    // brackets and separators can be dropped afterwards: `( x )` and `(x)` are the same program.
    let mut sp: Vec<usize> = Vec::new();
    let push_space = |out: &mut String, sp: &mut Vec<usize>| {
        if !out.ends_with(' ') && !out.is_empty() {
            sp.push(out.len());
            out.push(' ');
        }
    };
    // Copy bytes [from, to) verbatim (always on char boundaries: delimiters are ASCII).
    let copy = |out: &mut String, from: usize, to: usize| out.push_str(&src[from..to]);
    while i < n {
        let c = b[i];
        // whitespace
        if c.is_ascii_whitespace() {
            push_space(&mut out, &mut sp);
            i += 1;
            continue;
        }
        // line comment
        if src[i..].starts_with(st.line_comment) {
            let end = src[i..].find('\n').map(|e| i + e).unwrap_or(n);
            if (st.keep_comment)(&src[i..end]) {
                push_space(&mut out, &mut sp);
                copy(&mut out, i, end);
                out.push('\n');
            } else {
                push_space(&mut out, &mut sp);
            }
            i = end;
            continue;
        }
        // block comment
        if st.block_comments && src[i..].starts_with("/*") {
            let mut depth = 1;
            let mut j = i + 2;
            while j < n && depth > 0 {
                // Bytes, not `src[j..]`: `j` advances one byte at a time and may sit inside a multibyte char.
                if b[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                } else if st.nested_blocks && b[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            if (st.keep_comment)(&src[i..j.min(n)]) {
                push_space(&mut out, &mut sp);
                copy(&mut out, i, j.min(n));
                out.push(' ');
            } else {
                push_space(&mut out, &mut sp);
            }
            i = j.min(n);
            continue;
        }
        // Zig multi-line string: `\\...` to end of line
        if st.zig_multiline && src[i..].starts_with("\\\\") {
            let end = src[i..].find('\n').map(|e| i + e + 1).unwrap_or(n);
            copy(&mut out, i, end);
            i = end;
            continue;
        }
        // Rust raw string
        if st.rust_raw && c == b'r' && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) {
            let mut j = i + 1;
            let mut hashes = 0;
            while j < n && b[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < n && b[j] == b'"' {
                let close = format!("\"{}", "#".repeat(hashes));
                let end = src[j + 1..].find(&close).map(|e| j + 1 + e + close.len()).unwrap_or(n);
                copy(&mut out, i, end);
                i = end;
                continue;
            }
        }
        // triple-quoted text block
        if st.triple_quotes && src[i..].starts_with("\"\"\"") {
            let end = src[i + 3..].find("\"\"\"").map(|e| i + 3 + e + 3).unwrap_or(n);
            copy(&mut out, i, end);
            i = end;
            continue;
        }
        // backtick string
        if st.backtick_strings && c == b'`' {
            let end = src[i + 1..].find('`').map(|e| i + 1 + e + 1).unwrap_or(n);
            copy(&mut out, i, end);
            i = end;
            continue;
        }
        // C# verbatim / interpolated string
        if st.single_quote == SingleQuote::CSharp && (c == b'@' || c == b'$') {
            if let Some(end) = csharp_string_end(b, i) {
                copy(&mut out, i, end);
                i = end;
                continue;
            }
        }
        // ordinary string / char literal
        let is_dq = c == b'"';
        let is_sq = c == b'\''
            && match st.single_quote {
                SingleQuote::Char | SingleQuote::Str | SingleQuote::CSharp => true,
                // `'a'` / `'\n'` are characters; `'a` is a lifetime and stays plain text.
                SingleQuote::RustChar => (i + 2 < n && b[i + 1] != b'\\' && b[i + 2] == b'\'') || (i + 1 < n && b[i + 1] == b'\\'),
            };
        if is_dq || is_sq {
            let quote = c;
            let mut j = i + 1;
            while j < n {
                if b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == quote {
                    j += 1;
                    break;
                }
                j += 1;
            }
            let end = j.min(n);
            copy(&mut out, i, end);
            i = end;
            continue;
        }
        // any other character: copy the whole UTF-8 sequence
        let len = src[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
        copy(&mut out, i, i + len);
        i += len;
    }
    // Drop separator spaces that touch a bracket or separator (right to left keeps indices valid).
    let mut bytes = out.into_bytes();
    // (Zig multi-line strings end at a newline, so their last character can be a bracket: leave those alone.)
    for &pos in sp.iter().rev().filter(|_| !st.zig_multiline) {
        let before = pos.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(pos + 1).copied();
        let drop = before.map(|c| b"([{,;".contains(&c)).unwrap_or(false) || after.map(|c| b")]},;".contains(&c)).unwrap_or(false);
        if drop && bytes[pos] == b' ' {
            bytes.remove(pos);
        }
    }
    let out = String::from_utf8(bytes).unwrap_or_default();
    hash_str(out.trim())
}

pub fn keep_nothing(_: &str) -> bool {
    false
}

pub fn ext(rel: &str) -> &str {
    match rel.rsplit_once('.') {
        Some((_, e)) if !e.contains('/') => e,
        _ => "",
    }
}

pub fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

pub fn stem(rel: &str) -> &str {
    let n = file_name(rel);
    n.rsplit_once('.').map(|(s, _)| s).unwrap_or(n)
}

/// `relative_to_root` for command args.
pub fn rel_args(root: &str, tests: &[String]) -> Vec<String> {
    tests.iter().map(|t| trimtest_core::adapter::strip_root(root, t).to_string()).collect()
}

/// A path as a command-line argument that can never be read as an option: `./-x.test.js`, not `-x.test.js`.
pub fn safe_arg(p: &str) -> String {
    if p.starts_with('-') {
        format!("./{p}")
    } else {
        p.to_string()
    }
}

/// A regular expression (Jest, Playwright, Detox positionals) that cannot be read as an option: a leading `-` is
/// escaped, which every regex dialect reads as a literal dash.
pub fn safe_regex_arg(re: String) -> String {
    if re.starts_with('-') {
        format!("\\{re}")
    } else {
        re
    }
}

/// A glob or fnmatch pattern that cannot be read as an option: a leading `-` becomes the class `[-]`.
pub fn safe_glob_arg(g: String) -> String {
    match g.strip_prefix('-') {
        Some(rest) => format!("[-]{rest}"),
        None => g,
    }
}

/// First line of a tool's `--version`-style output (empty when it cannot run).
pub fn tool_output(argv: &[&str], cwd: &std::path::Path) -> String {
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    // A probe such as `--version` must never hang a run.
    trimtest_core::proc::output_with_timeout(&mut trimtest_core::proc::command(&argv, cwd), std::time::Duration::from_secs(30))
        .ok()
        .map(|o| {
            let t = String::from_utf8_lossy(if o.stdout.is_empty() { &o.stderr } else { &o.stdout }).to_string();
            t.lines().next().unwrap_or("").trim().to_string()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUST: Style = Style {
        line_comment: "//",
        block_comments: true,
        nested_blocks: true,
        backtick_strings: false,
        triple_quotes: false,
        rust_raw: true,
        zig_multiline: false,
        single_quote: SingleQuote::RustChar,
        keep_comment: |c| c.starts_with("///") || c.starts_with("//!"),
    };
    const GO: Style = Style {
        line_comment: "//",
        block_comments: true,
        nested_blocks: false,
        backtick_strings: true,
        triple_quotes: false,
        rust_raw: false,
        zig_multiline: false,
        single_quote: SingleQuote::Char,
        keep_comment: |c| c.starts_with("//go:") || c.starts_with("//export") || c.starts_with("// +build") || c.starts_with("// #cgo"),
    };
    const KT: Style = Style {
        line_comment: "//",
        block_comments: true,
        nested_blocks: true,
        backtick_strings: false,
        triple_quotes: true,
        rust_raw: false,
        zig_multiline: false,
        single_quote: SingleQuote::Char,
        keep_comment: |_| false,
    };

    #[test]
    fn multibyte_text_inside_a_block_comment_does_not_panic() {
        let a = fp_clike("/* maps a → b */ fn f() {}\n", &RUST);
        let b = fp_clike("/* é */ fn f() {}\n/* 日本語 /* → */ ✓ */\n", &RUST);
        assert_eq!(a, fp_clike("fn f() {}", &RUST));
        assert_eq!(b, fp_clike("fn f() {}", &RUST));
        // An unterminated comment ending in a multibyte character is still fine.
        let _ = fp_clike("fn f() {} /* →", &RUST);
    }

    #[test]
    fn comments_and_whitespace_do_not_matter() {
        let a = fp_clike("fn f() -> i32 { 1 } // note\n/* block /* nested */ */\nfn g() {}\n", &RUST);
        let b = fp_clike("fn f()  ->  i32 {\n    1\n}\n\n\nfn g() {}\n", &RUST);
        assert_eq!(a, b);
        assert_ne!(a, fp_clike("fn f() -> i32 { 2 }\nfn g() {}\n", &RUST));
    }

    #[test]
    fn strings_are_opaque() {
        // `//` inside a raw string is data, and so is its indentation.
        let a = fp_clike("let s = r#\"a // b\n  c\"#;", &RUST);
        let b = fp_clike("let s = r#\"a // b\n    c\"#;", &RUST);
        assert_ne!(a, b, "indentation inside a raw string is content");
        assert_ne!(fp_clike("let s = \"x // y\";", &RUST), fp_clike("let s = \"x\";", &RUST));
        let g1 = fp_clike("s := `line // one\n  two`\n", &GO);
        let g2 = fp_clike("s := `line // one\n two`\n", &GO);
        assert_ne!(g1, g2);
        let k1 = fp_clike("val t = \"\"\"\n * item\n\"\"\"\n", &KT);
        let k2 = fp_clike("val t = \"\"\"\n item\n\"\"\"\n", &KT);
        assert_ne!(k1, k2, "a line starting with * inside a text block is content");
    }

    #[test]
    fn directives_and_lifetimes() {
        assert_ne!(fp_clike("//go:build linux\npackage a\n", &GO), fp_clike("//go:build darwin\npackage a\n", &GO));
        assert_ne!(fp_clike("// +build linux\npackage a\n", &GO), fp_clike("// +build darwin\npackage a\n", &GO));
        assert_eq!(fp_clike("// just a note\npackage a\n", &GO), fp_clike("package a\n", &GO));
        // a lifetime is not an unterminated char literal that swallows the rest of the file
        assert_ne!(fp_clike("fn f<'a>(x: &'a str) -> &'a str { x } // c\nfn g() { 1 }", &RUST), fp_clike("fn f<'a>(x: &'a str) -> &'a str { x } // c\nfn g() { 2 }", &RUST));
        assert_eq!(fp_clike("/** doc */ class A { /* x */ }", &KT), fp_clike("class A { }", &KT));
    }
}
