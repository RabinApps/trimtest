//! C-family source files (C, C++, Objective-C, assembler): what a file includes, which files that names, and a
//! fingerprint that ignores comments and spacing. Shared by the adapters of the build systems that compile them.
//!
//! An adapter puts [`includes`] and [`provides`] into its `Extracted` (with [`data_reads`] as `reads`) and answers
//! `resolve` with [`resolve_include`]. Nothing here runs a preprocessor: an `#include` in a branch that is not
//! compiled still counts, and an include that no known directory explains matches every file whose path ends in it.
use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, ANY_SPEC};
use trimtest_core::{hash_str, Index};

/// Extensions of files a C or C++ compiler reads as program text, lower case.
const EXTENSIONS: &[&str] = &["c", "h", "cc", "cpp", "cxx", "c++", "cp", "hpp", "hh", "hxx", "h++", "inc", "inl", "ipp", "ixx", "cppm", "tpp", "tcc", "txx", "def", "cu", "cuh", "m", "mm", "s", "asm"];

/// Is this a C-family source, header or included fragment?
pub fn owns_ext(rel: &str) -> bool {
    let e = ext(rel).to_ascii_lowercase();
    EXTENSIONS.contains(&e.as_str())
}

/// The program text of a file: comments become one space, a backslash at a line end joins the lines. String and
/// character literals are kept as written unless `blank_strings`, which empties them, so that a search for code
/// does not find text.
fn program_text(src: &str, blank_strings: bool) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    // What the current line is: only blanks so far, or a `#` directive (`include` ones hold unquoted paths).
    let mut line_start = 0usize;
    // Length of a line continuation at `i`: a backslash, blanks (GCC allows them), a newline.
    let splice = |i: usize| -> Option<usize> {
        if b.get(i) != Some(&b'\\') {
            return None;
        }
        let mut j = i + 1;
        while j < n && matches!(b[j], b' ' | b'\t' | b'\r') {
            j += 1;
        }
        (b.get(j) == Some(&b'\n')).then_some(j + 1 - i)
    };
    while i < n {
        if let Some(len) = splice(i) {
            i += len;
            continue;
        }
        let c = b[i];
        if c == b'\n' {
            out.push('\n');
            line_start = out.len();
            i += 1;
            continue;
        }
        // A `/` whose partner follows a line continuation still opens a comment.
        let mut next = i + 1;
        while let Some(len) = splice(next) {
            next += len;
        }
        if c == b'/' && b.get(next) == Some(&b'/') {
            i = next + 1;
            while i < n && b[i] != b'\n' {
                i += splice(i).unwrap_or(1);
            }
            out.push(' ');
            continue;
        }
        if c == b'/' && b.get(next) == Some(&b'*') {
            i = next + 1;
            while i < n && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                i += 1;
            }
            i = (i + 2).min(n);
            out.push(' ');
            continue;
        }
        // `#include <a//b.h>`: a header name is not a comment.
        if c == b'<' && is_header_directive(&out[line_start..]) {
            let end = src[i..].find(['>', '\n']).map_or(n, |e| i + e);
            out.push_str(&src[i..end]);
            i = end;
            continue;
        }
        if c == b'"' {
            let prefix = out[line_start..].rsplit(|x: char| !(x.is_alphanumeric() || x == '_')).next().unwrap_or("");
            let raw = matches!(prefix, "R" | "LR" | "uR" | "UR" | "u8R");
            let raw_end = || {
                let open = src[i + 1..].find('(').filter(|&o| o <= 16 && !src[i + 1..i + 1 + o].contains(['"', '\n', ' ', ')', '\\']))?;
                let close = format!("){}\"", &src[i + 1..i + 1 + open]);
                let body = i + 1 + open + 1;
                Some(src[body..].find(&close).map_or(n, |e| body + e + close.len()))
            };
            let raw_end = if raw { raw_end() } else { None };
            let end = raw_end.unwrap_or_else(|| literal_end(b, i));
            match raw_end {
                _ if blank_strings => out.push_str("\"\""),
                // A continuation joins the lines of an ordinary literal, and is plain text in a raw one.
                None => out.push_str(&src[i..end].replace("\\\r\n", "").replace("\\\n", "")),
                Some(_) => out.push_str(&src[i..end]),
            }
            i = end;
            continue;
        }
        // `1'000` is a digit separator, `L'x'` a character.
        let in_number = || {
            let word = out[line_start..].rsplit(|x: char| !(x.is_alphanumeric() || matches!(x, '_' | '\'' | '.'))).next().unwrap_or("");
            word.starts_with(|x: char| x.is_ascii_digit())
        };
        if c == b'\'' && !in_number() {
            let end = literal_end(b, i);
            out.push_str(if blank_strings { "' '" } else { &src[i..end] });
            i = end;
            continue;
        }
        let len = src[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&src[i..i + len]);
        i += len;
    }
    out
}

/// End (exclusive) of the literal whose quote is at `b[i]`. A literal cannot cross a line, so a lone apostrophe in
/// an `#error` or in skipped text ends there instead of swallowing the rest of the file.
fn literal_end(b: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += if b.get(j + 1) == Some(&b'\r') && b.get(j + 2) == Some(&b'\n') { 3 } else { 2 },
            b'\n' => return j,
            c if c == b[i] => return j + 1,
            _ => j += 1,
        }
    }
    b.len()
}

/// Does this start of a line lead to a header name (`#include`, `#embed`, `__has_include(`)?
fn is_header_directive(line: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^\s*(?:#|%:)\s*(?:(?:include|include_next|import|embed)\s*$|.*\b__has_(?:include|include_next|embed)\s*\(\s*$)|^\s*(?:export\s+)?import\s*$").is_match(line)
}

/// Fingerprint of a source file: comments and the amount of white space do not count. Whether there is white space
/// does (`#define F (x)` is not `#define F(x)`, and `#x` in a macro sees it), and so does the end of a directive.
pub fn fingerprint(src: &str) -> String {
    let text = program_text(src, false);
    let mut out = String::with_capacity(text.len());
    let b = text.as_bytes();
    let mut i = 0;
    let (mut blank, mut directive, mut line_empty) = (false, false, true);
    // `program_text` keeps literals whole; their blanks are content, so they are copied as they are.
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            if directive && !out.ends_with('\n') {
                out.push('\n');
            }
            (blank, directive, line_empty) = (!directive, false, true);
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            blank = true;
            i += 1;
            continue;
        }
        if line_empty && (c == b'#' || text[i..].starts_with("%:")) {
            directive = true;
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            blank = false;
        }
        line_empty = false;
        if blank && !out.is_empty() && !out.ends_with('\n') {
            out.push(' ');
        }
        blank = false;
        let end = token_end(&text, i);
        out.push_str(&text[i..end]);
        i = end;
    }
    hash_str(out.trim())
}

/// End (exclusive) of the token at `i` of [`program_text`]'s output: a word with the literal it prefixes, a literal,
/// or one character.
fn token_end(text: &str, i: usize) -> usize {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    if word(b[i]) {
        let number = b[i].is_ascii_digit();
        let mut j = i;
        while j < b.len() && (word(b[j]) || (number && (b[j] == b'.' || (b[j] == b'\'' && b.get(j + 1).is_some_and(|&c| word(c)))))) {
            j += 1;
        }
        if b.get(j) == Some(&b'"') && matches!(&text[i..j], "R" | "LR" | "uR" | "UR" | "u8R") {
            if let Some(open) = text[j + 1..].find('(').filter(|&o| o <= 16) {
                let close = format!("){}\"", &text[j + 1..j + 1 + open]);
                let body = j + 1 + open + 1;
                return text[body..].find(&close).map_or(b.len(), |e| body + e + close.len());
            }
        }
        return j;
    }
    if matches!(b[i], b'"' | b'\'') {
        return literal_end(b, i);
    }
    i + text[i..].chars().next().map_or(1, char::len_utf8)
}

/// What the file includes, one spec per header: `"a.h"` and `<a.h>` as written, `next<a.h>` for `#include_next`, and
/// [`ANY_SPEC`] when a macro or a C++ module name says which file it is. Pass each to [`resolve_include`].
pub fn includes(src: &str) -> Vec<String> {
    let text = program_text(src, false);
    let mut out: BTreeSet<String> = BTreeSet::new();
    static LINE: OnceLock<Regex> = OnceLock::new();
    static HAS: OnceLock<Regex> = OnceLock::new();
    static MODULE: OnceLock<Regex> = OnceLock::new();
    static NAME: OnceLock<Regex> = OnceLock::new();
    let line = re(&LINE, r"(?m)^[ \t]*(?:#|%:)[ \t]*(include_next|include|import)\b[ \t]*(.*)$");
    let name = re(&NAME, r#"^(?:"([^"\n]+)"|<([^>\n]+)>)"#);
    for c in line.captures_iter(&text) {
        let Some(h) = name.captures(c[2].trim_start()) else {
            out.insert(ANY_SPEC.to_string());
            continue;
        };
        let next = &c[1] == "include_next";
        out.insert(match (h.get(1), h.get(2)) {
            (Some(q), _) if !next => format!("\"{}\"", q.as_str()),
            (Some(p), _) | (_, Some(p)) => format!("{}<{}>", if next { "next" } else { "" }, p.as_str().trim()),
            _ => continue,
        });
    }
    for c in re(&HAS, r#"\b__has_include(?:_next)?\s*\(\s*(?:"([^"\n]+)"|<([^>\n]+)>)"#).captures_iter(&text) {
        if let Some(p) = c.get(1).or(c.get(2)) {
            out.insert(format!("next<{}>", p.as_str().trim()));
        }
    }
    // C++20: `import "a.h";` names a header, `import a.b;` a module that any file may provide.
    for c in re(&MODULE, r#"(?m)^[ \t]*(?:export[ \t]+)?(?:import[ \t]*("[^"\n]+"|<[^>\n]+>|:?[A-Za-z_][\w.:]*)|module[ \t]+([A-Za-z_][\w.:]*))[ \t]*;"#).captures_iter(&text) {
        match c.get(1).map(|m| m.as_str()) {
            Some(h) if h.starts_with(['"', '<']) => out.insert(h.to_string()),
            _ => out.insert(ANY_SPEC.to_string()),
        };
    }
    out.into_iter().collect()
}

/// The symbols to put in `Extracted.provides`, so that [`resolve_include`] can find a file by its name.
pub fn provides(rel: &str) -> Vec<String> {
    vec![name_symbol(rel)]
}

fn name_symbol(path: &str) -> String {
    format!("file:{}", file_name(path).to_ascii_lowercase())
}

/// Globs of the files this one pulls in that are not C-family text: `#embed`, `.incbin`, and includes of other
/// kinds of file (`#include "shader.glsl"`). For `Extracted.reads`.
pub fn data_reads(src: &str) -> Vec<String> {
    let text = program_text(src, false);
    let mut out: BTreeSet<String> = BTreeSet::new();
    static EMBED: OnceLock<Regex> = OnceLock::new();
    static INCBIN: OnceLock<Regex> = OnceLock::new();
    // Only the file name is compared: the directory it is looked up in is the compiler's business.
    let mut read = |path: Option<&str>| {
        out.insert(path.map(|p| escape_glob(file_name(&p.replace('\\', "/")))).filter(|p| !p.is_empty()).unwrap_or_else(|| "**".into()));
    };
    for c in re(&EMBED, r#"(?m)^[ \t]*(?:#|%:)[ \t]*embed\b[ \t]*(?:"([^"\n]+)"|<([^>\n]+)>)?"#).captures_iter(&text) {
        read(c.get(1).or(c.get(2)).map(|m| m.as_str()));
    }
    // In assembler (`.incbin "x"`) and in a C string (`".incbin \"x\"\n"`).
    for c in re(&INCBIN, r#"\.incbin\b\s*(?:\\?"([^"\\\n]+)\\?")?"#).captures_iter(&text) {
        read(c.get(1).map(|m| m.as_str()));
    }
    for spec in includes(src) {
        let path = spec_path(&spec);
        if spec != ANY_SPEC && path.contains('.') && !owns_ext(path) {
            read(Some(path));
        }
    }
    out.into_iter().collect()
}

pub fn escape_glob(name: &str) -> String {
    name.chars().flat_map(|c| if "*?[]{}!".contains(c) { vec!['\\', c] } else { vec![c] }).collect()
}

/// The path inside a spec made by [`includes`].
fn spec_path(spec: &str) -> &str {
    spec.strip_prefix("next").filter(|s| s.starts_with('<')).unwrap_or(spec).trim_matches(['"', '<', '>'])
}

/// The files an include can mean. `dirs` are the include directories known for `from`, relative to the repository.
///
/// A quoted include that exists beside `from` is that file. Otherwise the answer is the match in every directory of
/// `dirs` (which one comes first is not known here), and when none has it, every indexed file whose path ends in the
/// spec: an include directory nobody told us about must not lose an edge.
pub fn resolve_include(from: &str, spec: &str, dirs: &[String], idx: &Index) -> Vec<String> {
    if spec == ANY_SPEC {
        return Vec::new();
    }
    let path = spec_path(spec).replace('\\', "/");
    let absolute = path.starts_with('/') || path.as_bytes().get(1) == Some(&b':');
    if spec.starts_with('"') && !absolute {
        if let Some(p) = normalize(&join(parent(from), &path)).filter(|p| idx.has(p)) {
            return vec![p];
        }
    }
    // `#include_next` and `__has_include` look past the first match, so every candidate counts for them.
    if !spec.starts_with("next") && !absolute {
        let found: BTreeSet<String> = dirs.iter().filter_map(|d| normalize(&join(d, &path))).filter(|p| idx.has(p)).collect();
        if !found.is_empty() {
            return found.into_iter().collect();
        }
    }
    by_suffix(&path, idx)
}

/// Every indexed file whose path ends in `path`, whatever the case of its letters (Windows and macOS ignore it).
fn by_suffix(path: &str, idx: &Index) -> Vec<String> {
    let mut tail: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            // Above an unknown directory: only what follows is known.
            ".." => {
                tail.pop();
            }
            p => tail.push(p),
        }
    }
    let tail = tail.join("/").to_ascii_lowercase();
    if tail.is_empty() {
        return Vec::new();
    }
    let ends = |f: &String| {
        let f = f.to_ascii_lowercase();
        f == tail || f.strip_suffix(&tail).is_some_and(|head| head.ends_with('/'))
    };
    idx.provided(&name_symbol(&tail)).into_iter().filter(ends).collect::<BTreeSet<_>>().into_iter().collect()
}

/// Does the file define `main`? Text in strings and comments does not count.
pub fn defines_main(src: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b(?:w?main|wWinMain|WinMain|SDL_main)\s*\([^;{]*\)[^;{=]*\{").is_match(&program_text(src, true))
}

/// Does the file start another program, or load code by a name chosen at run time? A test linked with it can run
/// anything the project builds, and no include says what.
pub fn starts_other_code(src: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b(?:system|_?w?popen|_?w?exec(?:l|le|lp|lpe|v|ve|vp|vpe|veat)|fexecve|posix_spawnp?|_?w?spawn[lv]p?e?|CreateProcess\w*|ShellExecute\w*|g_spawn_\w+|dlopen|dlmopen|LoadLibrary\w*|g_module_open\w*)\s*\(")
        .is_match(&program_text(src, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &[&str]) -> Index {
        let mut idx = Index::default();
        for f in files {
            idx.files.insert(f.to_string());
            for p in provides(f) {
                idx.provides.entry(p).or_default().push(f.to_string());
            }
        }
        idx
    }

    fn dirs(d: &[&str]) -> Vec<String> {
        d.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn owned_extensions() {
        for f in ["a.c", "a.H", "x/a.hpp", "a.inc", "a.def", "a.cu", "a.mm", "a.S", "a.ipp"] {
            assert!(owns_ext(f), "{f}");
        }
        for f in ["a.txt", "Makefile", "a.c.in", "c", "a.py"] {
            assert!(!owns_ext(f), "{f}");
        }
    }

    #[test]
    fn comments_and_spacing_do_not_count() {
        let a = fingerprint("int f(void) { return 1; } // one\n/* two\n lines */\nint g;\n");
        assert_eq!(a, fingerprint("int f(void)  {\n  return 1;\n}\n\n\nint g;"));
        assert_ne!(a, fingerprint("int f(void) { return 2; }\nint g;"));
        assert_eq!(fingerprint("int a;\n// c\n#define X 1\nint b;"), fingerprint("int a;\n#define  X   1 /* c */\n\nint b;"));
        assert_eq!(fingerprint("int a; // trailing \\\n still a comment\nint b;"), fingerprint("int a;\nint b;"));
        assert_eq!(fingerprint("/\\\n/ note\nint a;"), fingerprint("int a;"), "a comment opener split by a continuation");
    }

    #[test]
    fn what_a_compiler_can_see_does_count() {
        for (a, b) in [
            ("#define F (x)\n", "#define F(x)\n"),
            ("#define A 1\nint x;\n", "#define A 1 int x;\n"),
            ("char *s = \"a  b\";", "char *s = \"a b\";"),
            ("char *s = \"// a\";", "char *s = \"// b\";"),
            ("char *s = \"/*\"; int a; /* */", "char *s = \"/*\"; int b; /* */"),
            ("auto s = R\"(a\n  // b)\";", "auto s = R\"(a\n // b)\";"),
            ("auto s = R\"x(\")\" 1)x\"; int a;", "auto s = R\"x(\")\" 1)x\"; int b;"),
            ("int a = 1'000; int b = 2; // '", "int a = 1'000; int b = 3; // '"),
            ("int a = 0xAB'CD; f('\"'); int b;", "int a = 0xAB'CD; f('\"'); int c;"),
            ("#error don't\nint a; // x", "#error don't\nint b; // x"),
            ("char c = '\\''; int a;", "char c = '\\''; int b;"),
            ("int a; int b;", "int a, b;"),
        ] {
            assert_ne!(fingerprint(a), fingerprint(b), "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn a_continued_line_is_one_line() {
        assert_eq!(fingerprint("#define A \\\n  1\nint x;"), fingerprint("#define A 1\nint x;"));
        assert_ne!(fingerprint("#define A \\\n  1\nint x;"), fingerprint("#define A\n  1\nint x;"));
        assert_eq!(includes("#inc\\\nlude \"a.h\"\n"), ["\"a.h\""]);
    }

    #[test]
    fn odd_input_does_not_panic() {
        for src in ["\"", "'", "/*", "/", "R\"", "R\"(", "R\"é(", "\\", "#", "#include", "#include <", "#include <é", "/* é", "'é", "\"\\", "1'", "é\\\né", "%:", "u8R\"abc(x)ab\""] {
            fingerprint(src);
            includes(src);
            data_reads(src);
            defines_main(src);
        }
    }

    #[test]
    fn includes_keep_their_form() {
        let src = "#include \"a.h\"\n  #  include <sys/b.h> // c\n#import \"o.h\"\n#include_next <c.h>\n#if __has_include(<d.h>)\n#endif\n// #include \"no.h\"\n/*\n#include \"no.h\"\n*/\nchar *s = \"\\\n#include <no.h>\";\n#include <a//b.h>\n";
        assert_eq!(includes(src), ["\"a.h\"", "\"o.h\"", "<a//b.h>", "<sys/b.h>", "next<c.h>", "next<d.h>"]);
    }

    #[test]
    fn an_include_that_names_no_file_can_be_any() {
        assert_eq!(includes("#include HEADER\n"), [ANY_SPEC]);
        assert_eq!(includes("#include STR(a.h)\n"), [ANY_SPEC]);
        assert_eq!(includes("import my.module;\n"), [ANY_SPEC]);
        assert_eq!(includes("import <vector>;\n"), ["<vector>"]);
        assert!(includes("int import = 1;\nimporter(x);\n").is_empty());
    }

    #[test]
    fn embedded_files_are_reads() {
        assert_eq!(data_reads("#embed \"d/logo.png\"\n"), ["logo.png"]);
        assert_eq!(data_reads("#embed FILE\n"), ["**"]);
        assert_eq!(data_reads("__asm__(\".incbin \\\"x/blob.bin\\\"\\n\");"), ["blob.bin"]);
        assert_eq!(data_reads(".incbin \"blob.bin\"\n"), ["blob.bin"]);
        assert_eq!(data_reads("__asm__(\".incbin \" NAME);"), ["**"]);
        assert_eq!(data_reads("#include \"gen/shader.glsl\"\n#include \"a.h\"\n#include <vector>\n"), ["shader.glsl"]);
    }

    #[test]
    fn a_quoted_include_is_the_file_beside_it() {
        let idx = index(&["src/a.h", "include/a.h", "src/sub/x.c"]);
        assert_eq!(resolve_include("src/x.c", "\"a.h\"", &dirs(&["include"]), &idx), ["src/a.h"]);
        assert_eq!(resolve_include("src/x.c", "<a.h>", &dirs(&["include"]), &idx), ["include/a.h"]);
        assert_eq!(resolve_include("src/sub/x.c", "\"../a.h\"", &[], &idx), ["src/a.h"]);
    }

    #[test]
    fn an_unknown_include_directory_never_loses_an_edge() {
        let idx = index(&["src/util/str.h", "other/util/str.h", "src/mystr.h", "a/Config.H"]);
        assert_eq!(resolve_include("t/x.c", "\"util/str.h\"", &[], &idx), ["other/util/str.h", "src/util/str.h"]);
        assert_eq!(resolve_include("t/x.c", "<str.h>", &[], &idx).len(), 2, "`mystr.h` is another name");
        assert_eq!(resolve_include("t/x.c", "\"../../gone/util/str.h\"", &[], &idx).len(), 0);
        assert_eq!(resolve_include("t/x.c", "\"../../util/str.h\"", &[], &idx).len(), 2);
        assert_eq!(resolve_include("t/x.c", "\"config.h\"", &[], &idx), ["a/Config.H"]);
        assert_eq!(resolve_include("t/x.c", "\"util\\str.h\"", &[], &idx).len(), 2);
        assert!(resolve_include("t/x.c", "<stdio.h>", &[], &idx).is_empty());
    }

    #[test]
    fn include_next_looks_past_the_first_match() {
        let idx = index(&["wrap/a.h", "real/a.h"]);
        assert_eq!(resolve_include("wrap/a.h", "next<a.h>", &dirs(&["wrap"]), &idx).len(), 2);
    }

    #[test]
    fn programs_and_plugins_started_at_run_time() {
        for yes in ["execvp(argv[0], argv);", "r = system (cmd);", "h = dlopen(path, RTLD_NOW);", "posix_spawnp(&p, a, 0, 0, v, e);"] {
            assert!(starts_other_code(yes), "{yes}");
        }
        for no in ["// system(x)", "s = \"system(x)\";", "file_system(x);", "my_exec(x);", "int system;"] {
            assert!(!starts_other_code(no), "{no}");
        }
    }

    #[test]
    fn main_is_a_definition() {
        assert!(defines_main("int main(int argc, char *argv[]) {\n"));
        assert!(defines_main("int\nmain (void)\n{ }"));
        assert!(!defines_main("// int main(void) {\nint domain(void) { return 0; }"));
        assert!(!defines_main("int main(void);\nchar *s = \"int main(void) {\";"));
    }
}
