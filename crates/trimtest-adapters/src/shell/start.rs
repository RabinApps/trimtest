//! How build files and CI workflows start the shell tests: with which arguments, and with bashunit or not.
use super::lex::{self, Cmd, Part, Script};
use crate::util::re;
use regex::{Captures, Regex};
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// One place where a script is started.
#[derive(Debug, PartialEq)]
pub struct Start {
    /// The path as written, which may start with a variable.
    pub path: String,
    /// `None`: computed there, or they make the test rewrite what it expects.
    pub args: Option<Vec<String>>,
}

/// A word in the place of a value that is not known.
const UNKNOWN: &str = "$unknown";

/// The names of the variables that a Makefile gives a value.
pub fn make_sets(src: &str) -> BTreeSet<String> {
    static SET: OnceLock<Regex> = OnceLock::new();
    re(&SET, r"(?m)^\s*(?:export\s+|override\s+)?([\w.-]+)\s*[:+?!]{0,2}=[ \t]*\S").captures_iter(&src.replace("\\\n", " ")).map(|c| c[1].to_string()).collect()
}

/// Recipes of a Makefile as the shell gets them. A variable that no Makefile sets (`$(ARGS)`) is for whoever calls make.
pub fn of_make(recipes: &str, set: &BTreeSet<String>) -> String {
    static USE: OnceLock<Regex> = OnceLock::new();
    // Built in, or from the environment.
    let known = |n: &str| set.contains(n) || matches!(n, "MAKE" | "SHELL" | "SH" | "BASH" | "ZSH" | "CURDIR" | "HOME" | "PWD" | "CC");
    let out = re(&USE, r"\$\$|\$\(([\w.-]+)\)|\$\{([\w.-]+)\}|\$[@<^*?%+]").replace_all(recipes, |c: &Captures| match c.get(1).or(c.get(2)) {
        _ if &c[0] == "$$" => "$".to_string(),
        Some(n) if !known(n.as_str()) => String::new(),
        _ => UNKNOWN.to_string(),
    });
    without_comments(&out)
}

fn without_comments(text: &str) -> String {
    text.lines().filter(|l| !l.trim_start_matches([' ', '\t', '@', '-']).starts_with('#')).collect::<Vec<_>>().join("\n")
}

/// The commands of a CI workflow. An expression that may be empty (`${{ inputs.all && '--all' || '' }}`) is left out.
pub fn of_ci(src: &str) -> String {
    static EXPRESSION: OnceLock<Regex> = OnceLock::new();
    static ITEM: OnceLock<Regex> = OnceLock::new();
    static KEY: OnceLock<Regex> = OnceLock::new();
    let mut commands = true;
    let mut out = String::new();
    for line in without_comments(&src.replace("\\\n", " ")).lines() {
        if let Some(c) = re(&KEY, r"^[ \t]*(?:-[ \t]+)?([\w-]+):[ \t]*$").captures(line) {
            commands = matches!(&c[1], "script" | "before_script" | "after_script" | "run" | "commands");
        }
        // `paths:` lists files, too.
        if commands || !re(&ITEM, r#"^\s*-\s*["']?[\w./*-]+["']?\s*$"#).is_match(line) {
            out.push_str(line);
            out.push('\n');
        }
    }
    re(&EXPRESSION, r"\$\{\{[^}\n]*\}\}").replace_all(&out, |c: &Captures| if c[0].contains("''") { "" } else { UNKNOWN }).into_owned()
}

/// `--update`, `bless`: with that, a test writes down what it should compare with, and passes.
fn rewrites(arg: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^(?:-u|-{0,2}(?:[a-z]+[-_])*(?:update|bless|accept|approve|overwrite|rewrite|refresh|record|regen|regenerate|generate|write|fix|save)(?:[-_=].*)?)$").is_match(arg)
}

/// Every command in `text` that starts a program by a path or name, alone or through a shell.
pub fn starts(text: &str) -> Vec<Start> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(
        &R,
        r#"(?mx) (?:^|[;|&(`]) [\ \t@+-]* (?:(?:do|then|else|if|!)\s+|(?:run|script):[\ \t]+)*
            (?:env\s[^;|&\n]*?\s)? (?:\w+=[^\s;|&]*\s+)*
            (?:(?:[\w./$]*/)?(?:ba|z|k|da)?sh\s+(?:-\w+\s+)* | \$\w+\s+(?:-\w+\s+)*)?
            ["']? (?P<path>(?:[\w./$@+]|\$\{[^}\s]*\})(?:[\w./$@+-]|\$\{[^}\s]*\})*) ["']?
            (?P<args>(?:[\ \t][^;|&<>\n\#`]*)?)"#,
    );
    let one = |c: Captures| {
        let end = c.get(0).unwrap().end();
        // `2>&1`: the digit belongs to the redirection.
        let args = if text[end..].starts_with('>') { c["args"].trim_end_matches(|d: char| d.is_ascii_digit()) } else { &c["args"] };
        Start { path: c["path"].to_string(), args: literal(args).filter(|a| !a.iter().any(|a| rewrites(a))) }
    };
    r.captures_iter(text).map(one).collect()
}

/// The words of `args`, if they are the same every time.
fn literal(args: &str) -> Option<Vec<String>> {
    let s = lex::parse(&format!("x {args}"));
    let mut out = Vec::new();
    if s.broken {
        return None;
    }
    for w in s.cmds.first()?.words.iter().skip(1) {
        // What the caller of the script or target adds.
        if matches!(w.as_slice(), [Part::Var { name, edited: false, other: None }] if name == "@" || name == "*") {
            continue;
        }
        let mut word = String::new();
        for p in w {
            match p {
                Part::Text(t) if !t.contains(['*', '?', '~', '[']) => word.push_str(t),
                _ => return None,
            }
        }
        out.push(word);
    }
    // A bracket that belongs to the command around it.
    out.retain(|w| !matches!(w.as_str(), ")" | "}"));
    Some(out)
}

/// All words of these commands and of the commands inside them, without the functions they define.
fn words_of<'a>(cmds: &'a [Cmd], out: &mut Vec<&'a lex::Word>) {
    for c in cmds {
        for w in c.words.iter().chain(&c.inputs).chain(c.sets.iter().map(|(_, w)| w)) {
            out.push(w);
            for p in w {
                match p {
                    Part::Run(inner) => words_of(inner, out),
                    Part::List(l) => out.extend(l),
                    _ => {}
                }
            }
        }
    }
}

fn bodies<'a>(cmds: &'a [Cmd], out: &mut Vec<(&'a str, &'a [Cmd])>) {
    for (name, body) in cmds.iter().filter_map(|c| c.body.as_ref()) {
        out.push((name, body));
        bodies(body, out);
    }
}

/// Does bashunit have to call the functions of this script? It has `test*` functions, and nothing that runs names them.
pub fn leaves_tests_uncalled(s: &Script) -> bool {
    if s.broken || !s.funcs.iter().any(|f| f.starts_with("test")) {
        return false;
    }
    let mut functions = Vec::new();
    bodies(&s.cmds, &mut functions);
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut todo: Vec<&[Cmd]> = vec![&s.cmds];
    while let Some(cmds) = todo.pop() {
        let mut words = Vec::new();
        words_of(cmds, &mut words);
        for w in words {
            // `test_$name`
            if let [Part::Text(t), Part::Var { .. }, ..] = w.as_slice() {
                if t.starts_with("test_") {
                    return false;
                }
            }
            for t in w.iter().filter_map(|p| if let Part::Text(t) = p { Some(t.as_str()) } else { None }) {
                if t == "compgen" || t.contains("shunit2") || w.len() == 1 && t.starts_with("test") && s.funcs.contains(t) {
                    return false;
                }
                if w.len() == 1 && s.funcs.contains(t) && seen.insert(t) {
                    todo.extend(functions.iter().filter(|(n, _)| *n == t).map(|(_, b)| *b));
                }
            }
        }
        if cmds.iter().any(lists_or_dispatches) {
            return false;
        }
    }
    true
}

/// `declare -F`, `typeset +f`, or `"$@"` as the command.
fn lists_or_dispatches(c: &Cmd) -> bool {
    let word = |i: usize| match c.words.get(i).map(|w| w.as_slice()) {
        Some([Part::Text(t)]) => t.as_str(),
        _ => "",
    };
    let dispatches = matches!(c.words.first().map(|w| w.as_slice()), Some([Part::Var { name, .. }]) if name == "@" || name == "*");
    dispatches || matches!(word(0), "declare" | "typeset" | "functions") && matches!(word(1), "-F" | "-f" | "+f" | "+F")
}

/// Files that bashunit loads first, and whether it has to be told (`--env file`).
pub fn bootstraps(text: &str) -> BTreeSet<(String, bool)> {
    static OPTION: OnceLock<Regex> = OnceLock::new();
    static SET: OnceLock<Regex> = OnceLock::new();
    let option = re(&OPTION, r#"bashunit[^;|&\n]*?\s(?:-e|--env|--boot)[ =]["']?([\w./-]+)"#).captures_iter(text).map(|c| (c[1].to_string(), true));
    option.chain(re(&SET, r#"\bBASHUNIT_BOOTSTRAP=["']?([\w./-]+)"#).captures_iter(text).map(|c| (c[1].to_string(), false))).map(|(f, o)| (f.trim_start_matches("./").to_string(), o)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str, path: &str) -> Vec<Option<Vec<String>>> {
        starts(text).into_iter().filter(|s| s.path.ends_with(path)).map(|s| s.args).collect()
    }
    fn words(w: &[&str]) -> Option<Vec<String>> {
        Some(w.iter().map(|w| w.to_string()).collect())
    }

    #[test]
    fn arguments_are_split_as_the_shell_does_it() {
        assert_eq!(args("./t/a.sh \"two words\" --x='a b' 2>&1 | cat", "a.sh"), [words(&["two words", "--x=a b"])]);
        assert_eq!(args("env -i A=\"$B\" zsh -f t/a.sh one && B=1 bash t/a.sh; for i in 1 2; do sh t/a.sh \"$i\"; done", "a.sh"), [words(&["one"]), words(&[]), None]);
        assert_eq!(args("shellcheck t/a.sh t/b.sh\nt/a.sh \"$@\"", "a.sh"), [words(&[])]);
    }

    #[test]
    fn a_make_variable_without_a_value_is_no_argument() {
        let src = "MODE = fast\nEMPTY =\ntest:\n\t# `t/a.sh --help`\n\t@$(SHELL) t/a.sh $(ARGS) $(EMPTY)   x\n\tt/b.sh $(MODE)\n\tfor i in 1; do $(ZSH) -f t/c.sh \"$$i\"; done\n";
        let make = of_make(src, &make_sets(src));
        assert_eq!((args(&make, "a.sh"), args(&make, "b.sh"), args(&make, "c.sh")), (vec![words(&["x"])], vec![None], vec![None]));
    }

    #[test]
    fn workflows_start_scripts_and_list_them() {
        let ci = of_ci("paths:\n  - t/a.sh\nsteps:\n  - run: bash t/a.sh ${{ x && '--all' || '' }}\n  - run: |\n      t/a.sh \\\n        one\n      bash t/a.sh ${{ matrix.shell }}\n");
        assert_eq!(args(&ci, "a.sh"), [words(&[]), words(&["one"]), None]);
    }

    #[test]
    fn a_list_of_commands_is_no_list_of_files() {
        let ci = of_ci("t:\n  script:\n    - ./t/a.sh --slow\n    - ./t/a.sh\n  cache:\n    paths:\n    - ./t/a.sh\n");
        assert_eq!(args(&ci, "a.sh"), [words(&["--slow"]), words(&[])]);
    }

    #[test]
    fn a_test_is_not_told_to_rewrite_what_it_expects() {
        for update in ["--update", "-u", "bless", "--update-golden", "--snapshot-update", "--write=1"] {
            assert_eq!(args(&format!("t/a.sh {update} x"), "a.sh"), [None], "{update}");
        }
        assert_eq!(args("t/a.sh --prefix writer", "a.sh"), [words(&["--prefix", "writer"])]);
    }

    #[test]
    fn bashunit_is_needed_where_nothing_calls_the_tests() {
        let left = |src: &str| leaves_tests_uncalled(&lex::parse(src));
        assert!(left("mkdir -p out\nif ! command -v jq; then X=1; fi\nfunction test_a() { assert_same 1 1; }"));
        assert!(left("function test_a() { assert_same 1 1; }\nfunction test_b() { test_a; }\nfunction set_up() { d=$(test_dir); }\nfunction test_dir() { pwd; }"));
        for own in [
            "main() { test_a; }\ntest_a() { :; }\nmain",
            "test_a() { :; }\nfor t in a b; do test_$t; done",
            "test_a() { :; }\n\"$@\"",
            "test_a() { :; }\ntest_a",
            "test_a() { :; }\nrun test_a",
            "test_a() { :; }\n. vendor/shunit2",
            "test_a() { :; }\nfor t in $(compgen -A function); do $t; done",
            "a() { :; }",
        ] {
            assert!(!left(own), "{own}");
        }
    }

    #[test]
    fn files_that_bashunit_loads_first() {
        assert_eq!(
            bootstraps("lib/bashunit --env ./tests/env.sh tests\nBASHUNIT_BOOTSTRAP=tests/setup.sh\n"),
            BTreeSet::from([("tests/env.sh".to_string(), true), ("tests/setup.sh".to_string(), false)])
        );
    }
}
