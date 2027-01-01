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
    /// `None`: computed there.
    pub args: Option<Vec<String>>,
}

/// A word in the place of a value that is not known.
const UNKNOWN: &str = "$unknown";

/// The recipes of a Makefile as the shell gets them. A variable without a value (`$(ARGS)`) is for whoever calls make.
pub fn of_make(src: &str) -> String {
    static SET: OnceLock<Regex> = OnceLock::new();
    static USE: OnceLock<Regex> = OnceLock::new();
    let src = src.replace("\\\n", " ");
    let set: BTreeSet<&str> = re(&SET, r"(?m)^\s*(?:export\s+|override\s+)?([\w.-]+)\s*[:+?!]{0,2}=[ \t]*\S").captures_iter(&src).map(|c| c.get(1).unwrap().as_str()).collect();
    // Built in, or from the environment.
    let known = |n: &str| set.contains(n) || matches!(n, "MAKE" | "SHELL" | "SH" | "BASH" | "ZSH" | "CURDIR" | "HOME" | "PWD" | "CC");
    re(&USE, r"\$\$|\$\(([\w.-]+)\)|\$\{([\w.-]+)\}|\$[@<^*?%+]")
        .replace_all(&src, |c: &Captures| match c.get(1).or(c.get(2)) {
            _ if &c[0] == "$$" => "$".to_string(),
            Some(n) if !known(n.as_str()) => String::new(),
            _ => UNKNOWN.to_string(),
        })
        .into_owned()
}

/// The commands of a CI workflow. An expression that may be empty (`${{ inputs.all && '--all' || '' }}`) is left out.
pub fn of_ci(src: &str) -> String {
    static EXPRESSION: OnceLock<Regex> = OnceLock::new();
    static ITEM: OnceLock<Regex> = OnceLock::new();
    let src = src.replace("\\\n", " ");
    // `paths:` lists files, too.
    let src = re(&ITEM, r#"(?m)^\s*-\s*["']?[\w./*-]+["']?\s*$"#).replace_all(&src, "");
    re(&EXPRESSION, r"\$\{\{[^}\n]*\}\}").replace_all(&src, |c: &Captures| if c[0].contains("''") { "" } else { UNKNOWN }).into_owned()
}

/// Every command in `text` that starts a program by a path or name, alone or through a shell.
pub fn starts(text: &str) -> Vec<Start> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(
        &R,
        r#"(?mx) (?:^|[;|&(`]) [\ \t@+-]* (?:(?:do|then|else|if|!|run:|script:)\s+)*
            (?:env\s[^;|&\n]*?\s)? (?:\w+=[^\s;|&]*\s+)*
            (?:(?:[\w./$]*/)?(?:ba|z|k|da)?sh\s+(?:-\w+\s+)* | \$\w+\s+(?:-\w+\s+)*)?
            ["']? (?P<path>(?:[\w./$@+-]|\$\{[^}\s]*\})+) ["']?
            (?P<args>(?:[\ \t][^;|&<>\n\#`]*)?)"#,
    );
    let one = |c: Captures| {
        let end = c.get(0).unwrap().end();
        // `2>&1`: the digit belongs to the redirection.
        let args = if text[end..].starts_with('>') { c["args"].trim_end_matches(|d: char| d.is_ascii_digit()) } else { &c["args"] };
        Start { path: c["path"].to_string(), args: literal(args) }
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

fn any_word(cmds: &[Cmd], is: &dyn Fn(&lex::Word) -> bool) -> bool {
    cmds.iter().any(|c| {
        c.words.iter().chain(&c.inputs).chain(c.sets.iter().map(|(_, w)| w)).any(|w| is(w) || w.iter().any(|p| matches!(p, Part::Run(inner) if any_word(inner, is))))
            || c.body.as_ref().is_some_and(|(_, b)| any_word(b, is))
    })
}

/// Does bashunit have to call the functions of this script? It has `test*` functions and nothing in it names them.
pub fn leaves_tests_uncalled(s: &Script) -> bool {
    let calls = |w: &lex::Word| match w.as_slice() {
        [Part::Text(t)] => t.starts_with("test") && s.funcs.contains(t) || t == "compgen" || t.contains("shunit2"),
        _ => w.iter().any(|p| matches!(p, Part::Text(t) if t.contains("shunit2"))),
    };
    let lists = |c: &Cmd| matches!(c.words.as_slice(), [a, b, ..] if matches!(a.as_slice(), [Part::Text(t)] if t == "declare" || t == "typeset") && matches!(b.as_slice(), [Part::Text(t)] if t == "-F" || t == "-f"));
    !s.broken && s.funcs.iter().any(|f| f.starts_with("test")) && !any_word(&s.cmds, &calls) && !s.cmds.iter().any(lists)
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
        let make = of_make("MODE = fast\nEMPTY =\ntest:\n\t@$(SHELL) t/a.sh $(ARGS) $(EMPTY) \\\n\t  x\n\tt/b.sh $(MODE)\n\tfor i in 1; do $(ZSH) -f t/c.sh \"$$i\"; done\n");
        assert_eq!((args(&make, "a.sh"), args(&make, "b.sh"), args(&make, "c.sh")), (vec![words(&["x"])], vec![None], vec![None]));
    }

    #[test]
    fn workflows_start_scripts_and_list_them() {
        let ci = of_ci("paths:\n  - t/a.sh\nsteps:\n  - run: bash t/a.sh ${{ x && '--all' || '' }}\n  - run: |\n      t/a.sh \\\n        one\n      bash t/a.sh ${{ matrix.shell }}\n");
        assert_eq!(args(&ci, "a.sh"), [words(&[]), words(&["one"]), None]);
    }

    #[test]
    fn bashunit_is_needed_where_nothing_calls_the_tests() {
        let left = |src: &str| leaves_tests_uncalled(&lex::parse(src));
        assert!(left("mkdir -p out\nif ! command -v jq; then X=1; fi\nfunction test_a() { assert_same 1 1; }"));
        for own in ["test_a() { :; }\ntest_a", "test_a() { :; }\nrun test_a", "test_a() { :; }\n. vendor/shunit2", "test_a() { :; }\nfor t in $(compgen -A function); do $t; done", "a() { :; }"] {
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
