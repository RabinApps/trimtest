//! How build files and CI workflows start the shell tests: with which arguments, and with bashunit or not.
use super::lex::{self, Cmd, Part, Script};
use crate::util::re;
use regex::{Captures, Regex};
use std::collections::{BTreeMap, BTreeSet};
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

/// The variables that Makefiles give a value, and the value where it is the same text every time.
pub fn make_sets<'a>(sources: impl Iterator<Item = &'a str>) -> BTreeMap<String, Option<String>> {
    static SET: OnceLock<Regex> = OnceLock::new();
    static OF_TARGET: OnceLock<Regex> = OnceLock::new();
    let mut out = BTreeMap::new();
    for src in sources {
        let mut conditions = 0usize;
        for line in src.replace("\\\n", " ").lines() {
            match line.split_whitespace().next() {
                Some("ifdef" | "ifndef" | "ifeq" | "ifneq") => conditions += 1,
                Some("endif") => conditions = conditions.saturating_sub(1),
                _ => {}
            }
            if let Some(c) = re(&SET, r"^\s*(?:export\s+|override\s+)?([\w.-]+)\s*[:+?!]{0,2}=(.*)$").captures(line) {
                let value = Some(c[2].trim().to_string()).filter(|v| conditions == 0 && !v.contains(['$', '#', '`']));
                out.entry(c[1].to_string()).and_modify(|v| *v = None).or_insert(value);
            } else if let Some(c) = re(&OF_TARGET, r"^[^\s#:=][^:=#]*:\s*(?:export\s+|override\s+)?([\w.-]+)\s*[:+?!]{0,2}=").captures(line) {
                // `test: ARGS = --quick`
                out.insert(c[1].to_string(), None);
            }
        }
    }
    out
}

/// Recipes of a Makefile as the shell gets them. A variable that no Makefile sets (`$(ARGS)`) is for whoever calls make.
pub fn of_make(recipes: &str, set: &BTreeMap<String, Option<String>>) -> String {
    static USE: OnceLock<Regex> = OnceLock::new();
    let out = re(&USE, r"\$\$|\$\(([\w.-]+)\)|\$\{([\w.-]+)\}|\$[@<^*?%+]").replace_all(recipes, |c: &Captures| {
        let Some(name) = c.get(1).or(c.get(2)) else {
            return if &c[0] == "$$" { "$" } else { UNKNOWN }.to_string();
        };
        let before = &recipes[..c.get(0).unwrap().start()];
        let first = before[before.rfind('\n').map_or(0, |i| i + 1)..].trim_matches([' ', '\t', '@', '-', '+']).is_empty();
        match set.get(name.as_str()) {
            // What starts the test is not needed, only that something does.
            Some(Some(value)) if !first => value.clone(),
            Some(_) => UNKNOWN.to_string(),
            // Built in, or from the environment.
            None if name.as_str() == "MAKE" => "make".to_string(),
            None if matches!(name.as_str(), "SHELL" | "SH" | "BASH" | "ZSH" | "CURDIR" | "HOME" | "PWD" | "CC") => UNKNOWN.to_string(),
            None => String::new(),
        }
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

/// `--update`: with that, a test writes down what it should compare with, and passes. A plain `update` can also be the
/// command under test, so only jobs and targets beside `make test`, which can have any purpose, are judged by it.
pub fn rewrites(arg: &str, aside: bool) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    (aside || arg.starts_with('-'))
        && re(&R, r"(?i)^(?:-u|-{0,2}(?:[a-z]+[-_])*(?:update|bless|accept|approve|overwrite|rewrite|refresh|record|regen|regenerate|generate|write|fix|save)(?:[-_=].*)?)$").is_match(arg)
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

/// These commands and the ones in their words (`$(..)`), without those of the functions they define.
fn commands_in<'a>(cmds: &'a [Cmd], out: &mut Vec<&'a Cmd>) {
    for c in cmds {
        out.push(c);
        for p in words_of(c).into_iter().flatten() {
            if let Part::Run(inner) = p {
                commands_in(inner, out);
            }
        }
    }
}

fn words_of(c: &Cmd) -> Vec<&lex::Word> {
    let words = c.words.iter().chain(&c.inputs).chain(c.sets.iter().map(|(_, w)| w));
    words.flat_map(|w| w.iter().filter_map(|p| if let Part::List(l) = p { Some(l) } else { None }).flatten().chain([w])).collect()
}

fn bodies<'a>(cmds: &'a [Cmd], out: &mut Vec<(&'a str, &'a [Cmd])>) {
    for (name, body) in cmds.iter().filter_map(|c| c.body.as_ref()) {
        out.push((name, body));
        bodies(body, out);
    }
}

/// Does the script fail at once without arguments? `${1:?}`, or a check of `$#` or `$1` that ends with `exit 1`.
pub fn needs_arguments(src: &str) -> bool {
    static FUNCTION: OnceLock<Regex> = OnceLock::new();
    static DEMAND: OnceLock<Regex> = OnceLock::new();
    static NONE: OnceLock<Regex> = OnceLock::new();
    static SOME: OnceLock<Regex> = OnceLock::new();
    static FAIL: OnceLock<Regex> = OnceLock::new();
    static STOP: OnceLock<Regex> = OnceLock::new();
    if src.contains("set -- ") {
        return false;
    }
    let fails = |s: &str| re(&FAIL, r"(?:^|[\s;{&|])exit\s+[1-9]").is_match(s);
    let lines: Vec<&str> = src.lines().collect();
    let mut inside = false;
    for (i, line) in lines.iter().enumerate() {
        // Only what stands at the start of a line and outside functions always runs.
        if re(&FUNCTION, r"^(?:function\s|[\w:.-]+\s*\(\))").is_match(line) {
            inside = !line.trim_end().ends_with('}');
            continue;
        }
        if inside {
            inside = !line.starts_with(['}', ')']);
            continue;
        }
        if re(&DEMAND, r#"^(?::\s+|\w+=)"?\$\{[1-9]:?\?"#).is_match(line) {
            return true;
        }
        if let Some(m) = re(&NONE, r#"^(?:if\s+)?(?:test|\[\[?)\s+(?:"?\$#"?\s+(?:-eq\s+0|={1,2}\s+"?0"?|-lt\s+[1-9]|-ne\s+[1-9]|!=\s+"?[1-9]"?)|-z\s+"?\$(?:1|\{1:?-?\})"?)\s*\]?\]?"#).find(line) {
            let rest = line[m.end()..].trim_start();
            if line.starts_with("if") {
                // The branch, as far as nothing in it decides again.
                let simple = |l: &&str| !l.split(|c: char| c.is_whitespace() || c == ';').any(|w| matches!(w, "else" | "elif" | "fi" | "if" | "for" | "while" | "case" | "[" | "[[" | "test"));
                let branch = match rest.strip_prefix(';').map(|r| r.trim_start().trim_start_matches("then")) {
                    Some(here) if !here.trim().is_empty() => here.split(" fi").next().unwrap_or("").to_string(),
                    Some(_) => lines[i + 1..].iter().take_while(|l| simple(l)).copied().collect::<Vec<_>>().join("\n"),
                    None => String::new(),
                };
                if simple(&branch.as_str()) && fails(&branch) {
                    return true;
                }
            } else if rest.starts_with("&&") && !rest.contains("||") && !rest.contains('[') && fails(rest) {
                return true;
            }
        }
        if let Some(m) = re(&SOME, r#"^(?:test|\[\[?)\s+(?:"?\$#"?\s+(?:-gt\s+\d|-ge\s+[1-9]|-eq\s+[1-9])|-n\s+"?\$(?:1|\{1:?-?\})"?)\s*\]?\]?"#).find(line) {
            let rest = line[m.end()..].trim_start();
            if rest.starts_with("||") && !rest.contains("&&") && !rest.contains('[') && fails(rest) {
                return true;
            }
        }
        // What comes after it may not be reached, or not be code.
        if re(&STOP, r"<<|^(?:case|for|while|until|shift|exec)\b|\b(?:exit|return)\b").is_match(line) {
            return false;
        }
    }
    false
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
        let mut run = Vec::new();
        commands_in(cmds, &mut run);
        for w in run.iter().flat_map(|c| words_of(c)) {
            for t in w.iter().filter_map(|p| if let Part::Text(t) = p { Some(t.as_str()) } else { None }) {
                if t == "compgen" || t.contains("shunit2") || w.len() == 1 && t.starts_with("test") && s.funcs.contains(t) {
                    return false;
                }
                if w.len() == 1 && s.funcs.contains(t) && seen.insert(t) {
                    todo.extend(functions.iter().filter(|(n, _)| *n == t).map(|(_, b)| *b));
                }
            }
        }
        if run.into_iter().any(|c| lists_or_dispatches(c, &s.funcs)) {
            return false;
        }
    }
    true
}

/// `declare -F`, `typeset +f`, or `"$@"` or `test_$name` as the command. `declare -f log` only asks for one function.
fn lists_or_dispatches(c: &Cmd, funcs: &BTreeSet<String>) -> bool {
    let word = |i: usize| match c.words.get(i).map(|w| w.as_slice()) {
        Some([Part::Text(t)]) => t.as_str(),
        _ => "",
    };
    let dispatches = matches!(c.words.first().map(|w| w.as_slice()), Some([Part::Var { name, .. }]) if name == "@" || name == "*");
    // `mkdir test_$x` runs nothing.
    let runs = if funcs.contains(word(0)) || matches!(word(0), "eval" | "command") { c.words.len() } else { 1 };
    let builds = c.words.iter().take(runs).any(|w| matches!(w.as_slice(), [Part::Text(t), Part::Var { .. }, ..] if t.starts_with("test_")));
    dispatches || builds || c.words.len() == 2 && matches!(word(0), "declare" | "typeset" | "functions") && matches!(word(1), "-F" | "-f" | "+f" | "+F")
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
        let make = of_make(src, &make_sets([src].into_iter()));
        assert_eq!((args(&make, "a.sh"), args(&make, "b.sh"), args(&make, "c.sh")), (vec![words(&["x"])], vec![words(&["fast"])], vec![None]));
    }

    #[test]
    fn a_value_that_depends_on_a_condition_is_not_known() {
        let sets = make_sets(["ifdef QUICK\nARGS = --quick\nendif\nMODE = a\nA = x\nA =\nB = x\ntest: B =\n"].into_iter());
        assert_eq!(["ARGS", "MODE", "A", "B"].map(|n| sets[n].as_deref()), [None, Some("a"), None, None]);
    }

    #[test]
    fn scripts_that_stop_without_arguments() {
        for needs in [
            "set -eu\ndie() { echo a; exit 1; }\nname=${1:?name}\n",
            ": \"${1?}\"\n",
            "usage() {\n  echo a\n}\nif [ $# -lt 1 ]; then\n  usage\n  exit 1\nfi\n",
            "if [[ $# -eq 0 ]]; then echo a; exit 2; fi\n",
            "[ -z \"$1\" ] && { echo a; exit 1; }\n",
            "[ \"$#\" -ge 2 ] || exit 64\n",
        ] {
            assert!(needs_arguments(needs), "{needs}");
        }
        for does_without in [
            "grep ok \"$1\"\n",
            "f() {\n[ $# -eq 0 ] && exit 1\n}\n",
            "if [ $# -eq 0 ]; then\n  set -- a b\nelse\n  exit 1\nfi\n",
            "[ $# -eq 0 ] && set -- a\n[ $# -eq 0 ] && exit 0\n",
            "if [ -z \"$1\" ]; then\n  exit 0\nfi\n",
            "set -- a b\nx=${1:?}\n",
            "cat <<E\nx=${1:?}\nE\n",
            "[ $# -gt 0 ] && exit 1\n",
            "if [ $# -eq 0 ]; then\n  if ci; then\n    exit 1\n  fi\n  all\nfi\n",
            "if [ $# -eq 0 ]; then all; else exit 1; fi\n",
            "[ $# -eq 0 ] && [ -z \"$CI\" ] && exit 1\n",
            "if [ $# -eq 0 ]; then\n  all\n  exit\nfi\nx=${1:?}\n",
        ] {
            assert!(!needs_arguments(does_without), "{does_without}");
        }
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
    fn arguments_that_rewrite_what_a_test_expects() {
        for option in ["--update", "-u", "--update-golden", "--snapshot-update", "--write=1"] {
            assert!(rewrites(option, false), "{option}");
        }
        assert!(rewrites("bless", true) && !rewrites("update", false) && !rewrites("--prefix", true) && !rewrites("writer", true));
    }

    #[test]
    fn bashunit_is_needed_where_nothing_calls_the_tests() {
        let left = |src: &str| leaves_tests_uncalled(&lex::parse(src));
        assert!(left("mkdir -p out\nif ! command -v jq; then X=1; fi\nfunction test_a() { assert_same 1 1; }"));
        assert!(left("function test_a() { assert_same 1 1; }\nfunction test_b() { test_a; }\nfunction set_up() { d=$(test_dir); }\nfunction test_dir() { pwd; }"));
        assert!(left("DB=\"test_$RANDOM\"\nmkdir \"test_$$\"\ndeclare -f log >/dev/null || source src/log.sh\ntest_a() { :; }"));
        for own in [
            "test_a() { :; }\nfor t in $(declare -F); do $t; done",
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
