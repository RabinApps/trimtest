//! What a shell script uses: the files and folders it names, and whether it can use files that it does not name.
//!
//! A script only reaches a file of the repository through a name, or from a folder it starts at: its own (`$0`,
//! `BASH_SOURCE`, `BATS_TEST_DIRNAME`) or the current one. So each command is read with the values its variables can
//! have, and each value remembers where it starts. `"$ROOT/hooks/$name.sh"` is `hooks/*.sh`. A name that is missing
//! altogether (`"$ROOT/$x"`, `find "$ROOT"`) is any file ([`Uses::any`]), and so is the work of a program in another
//! language. Below the current folder ([`Uses::cwd`]) it depends on the test: most change to a temporary folder first.
//!
//! An argument (`"$1/$x"`) is judged where it is passed: handing the repository's folder to a function or script
//! counts as using any file.
use super::lex::{self, literal, Cmd, Flow, Part, Word};
use super::names::*;
use crate::util::{ext, file_name};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Starts a value that lies outside the repository: a temporary file, the home folder, a system path.
const OUTSIDE: char = '\u{1}';
/// Starts a path below the folder of the script, or one reached from there.
const HERE: char = '\u{2}';
/// Starts a path below the current folder.
const CURRENT: char = '\u{3}';
/// Starts the output of a function or script of the repository, which may be a path of it.
const MAYBE: char = '\u{4}';
/// Starts an argument of the script or function.
const GIVEN: char = '\u{5}';
const MARKS: [char; 5] = [OUTSIDE, HERE, CURRENT, MAYBE, GIVEN];
/// More possible values than this count as unknown.
const MAX_VALUES: usize = 64;
/// How deep `eval`, `bash -c`, function calls and variables in variables are followed.
const MAX_DEPTH: usize = 8;
/// A script that takes more steps than this to follow counts as using any file. In 18 popular
/// projects no script took more than 170,000.
const MAX_STEPS: usize = 1_000_000;

/// What is known about the whole repository when one script is read.
#[derive(Default)]
pub struct Known {
    /// Every file, by its base name.
    pub by_name: HashMap<String, Vec<String>>,
    /// Base names of all folders.
    pub dirs: HashSet<String>,
    /// Files in another programming language.
    pub programs: HashSet<String>,
    /// Shell scripts.
    pub shell: BTreeSet<String>,
    pub funcs: BTreeSet<String>,
    /// See [`Uses::leaving`].
    pub leaving: BTreeSet<String>,
    /// See [`Uses::running`].
    pub running: BTreeSet<String>,
    /// Scripts that are not [`Uses::widens`], by path, and functions that only such scripts define.
    pub modest: BTreeSet<String>,
    pub modest_funcs: BTreeSet<String>,
    /// Variables the scripts set, with their possible values.
    pub vars: BTreeMap<String, BTreeSet<String>>,
    /// Names that the build files of the repository contain. A command with such a name may be built from it; any other
    /// that is in no script is installed from elsewhere.
    pub built: BTreeSet<String>,
    /// The names of the programs among them, as the build files declare them.
    pub declared: BTreeSet<String>,
    /// Files found for a path ending, see [`Known::matching`].
    pub found: Mutex<HashMap<String, Arc<Vec<String>>>>,
}

impl Known {
    /// The files of the repository whose path ends in `comps`.
    pub fn matching(&self, comps: &[String]) -> Arc<Vec<String>> {
        let Some(last) = comps.last() else { return Arc::default() };
        let key = comps.join("/");
        if let Some(hit) = self.found.lock().ok().and_then(|f| f.get(&key).cloned()) {
            return hit;
        }
        let mut out: Vec<String> = if last.contains('*') {
            self.by_name.iter().filter(|(n, _)| component(&last[last.rfind('*').unwrap_or(0)..], n)).flat_map(|(_, f)| f).filter(|f| ends_in(f, comps)).cloned().collect()
        } else {
            self.by_name.get(last).into_iter().flatten().filter(|f| ends_in(f, comps)).cloned().collect()
        };
        out.sort();
        let out = Arc::new(out);
        if let Ok(mut f) = self.found.lock() {
            f.insert(key, out.clone());
        }
        out
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Uses {
    /// Path endings of the files used. `*` stands for anything inside one name.
    pub paths: BTreeSet<String>,
    /// Folders used as a whole (path endings).
    pub trees: BTreeSet<String>,
    /// Path endings of the files it sources or hands to a shell, which are shell scripts whatever they are called.
    pub scripts: BTreeSet<String>,
    /// Why the script can use any file, worded to follow its name.
    pub any: Option<String>,
    /// What it does in the folder it is started in.
    pub here: Here,
    /// The same for each of its functions, which other scripts can call.
    pub funcs: BTreeMap<String, Here>,
    /// It starts a build, another test runner or a container.
    pub starts_tools: bool,
    /// It works on another machine.
    pub remote: bool,
    /// Functions that leave the current folder somewhere outside the repository.
    pub leaving: BTreeSet<String>,
    /// Functions that run their arguments.
    pub running: BTreeSet<String>,
    /// It can use any file below a folder that is handed to it or to one of its functions.
    pub widens: bool,
}

/// What a script or function does while the current folder can be one of the repository.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Here {
    /// Why it can use any file below that folder.
    pub any: Option<String>,
    /// Path endings of the scripts it goes on with.
    pub scripts: BTreeSet<String>,
    /// Functions of other files it goes on with.
    pub funcs: BTreeSet<String>,
}

/// The variables a script sets, each with what it can hold.
pub fn variables(script: &lex::Script, known: &Known) -> BTreeMap<String, BTreeSet<String>> {
    let r = Reader::new(script, known);
    r.own.keys().map(|n| (n.clone(), r.values_of(n, 0).into_iter().collect())).collect()
}

pub fn uses(script: &lex::Script, known: &Known) -> Uses {
    let mut r = Reader::new(script, known);
    if script.broken {
        // What was read is not reliable, and every file is covered now.
        r.any("which could not be read to the end");
        return r.out;
    }
    r.whole(&script.cmds);
    if r.steps.get() > MAX_STEPS {
        r.any("which is too long to follow");
    }
    r.out
}

/// Every command in `cmds`, those inside substitutions and functions too.
fn each<'a>(cmds: &'a [Cmd], f: &mut dyn FnMut(&'a Cmd)) {
    fn word<'a>(w: &'a Word, f: &mut dyn FnMut(&'a Cmd)) {
        for p in w {
            match p {
                Part::Run(c) => each(c, f),
                Part::List(l) => l.iter().for_each(|w| word(w, f)),
                Part::Var { other: Some(w), .. } => word(w, f),
                _ => {}
            }
        }
    }
    for c in cmds {
        f(c);
        c.sets.iter().map(|(_, w)| w).chain(&c.words).chain(&c.inputs).for_each(|w| word(w, f));
        if let Some((_, b)) = &c.body {
            each(b, f);
        }
    }
}

/// Where the current folder is.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    /// Where the script was started.
    Start,
    Repository,
    Outside,
    /// In a folder that was passed in.
    Given,
}

impl Place {
    /// Either of two places: the one from which more of the repository is in reach.
    fn or(self, other: Place) -> Place {
        [Place::Repository, Place::Start, Place::Given].into_iter().find(|p| [self, other].contains(p)).unwrap_or(Place::Outside)
    }
}

/// An `if`, `case` or loop that is being read.
struct Branches {
    before: Place,
    /// Where the branches so far end.
    ends: Option<Place>,
    /// One of the branches always runs.
    complete: bool,
}

/// How a command treats the files it names.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// It may run them or hand them to something that does.
    Run,
    Read,
    /// Only the name matters.
    Name,
}

/// A path without what is unknown at its front: `*/../lib/x.sh` is `lib/x.sh`.
fn known_end(path: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in blur(path.trim_start_matches(MARKS)).split('/') {
        match c {
            "" | "." => {}
            ".." => match out.pop() {
                Some(p) if p != "*" => {}
                _ => out.clear(),
            },
            c => {
                // `{{ROOT}}` is filled in by a template.
                let mut c = if c.contains("{{") { "*".to_string() } else { c.replace('?', "*") };
                c = c.replace(MARKS, "*");
                while c.contains("**") {
                    c = c.replace("**", "*");
                }
                if c != "*" || !out.is_empty() {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// Does a name or path match a pattern with `*`?
fn component(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = name.strip_prefix(first) else { return false };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else { return rest.is_empty() };
    for p in parts {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// Does `path` end in `comps`? A `*` can stand for more than one folder: what a variable holds is not known.
pub fn ends_in(path: &str, comps: &[String]) -> bool {
    if comps.iter().any(|c| c.contains('*')) {
        let pattern = comps.join("/");
        return component(&pattern, path) || path.match_indices('/').any(|(i, _)| component(&pattern, &path[i + 1..]));
    }
    let p: Vec<&str> = path.split('/').collect();
    p.len() >= comps.len() && p[p.len() - comps.len()..].iter().zip(comps).all(|(n, c)| n == c)
}

/// Is `path` below a folder whose path ends in `comps`?
pub fn is_below(path: &str, comps: &[String]) -> bool {
    path.match_indices('/').any(|(i, _)| ends_in(&path[..i], comps))
}

/// `{a,b}`, `[ab]` and variables written in quoted text stand for anything.
fn blur(text: &str) -> String {
    let b: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let close = |from: usize, c: char| b[from..].iter().take(200).take_while(|x| !x.is_whitespace() && **x != '/').position(|x| *x == c).map(|n| from + n);
    while i < b.len() {
        match b[i] {
            '$' if b.get(i + 1) == Some(&'{') => match close(i, '}') {
                Some(e) => {
                    out.push('*');
                    i = e;
                }
                None => out.push('*'),
            },
            '$' if b.get(i + 1).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') => {
                out.push('*');
                while b.get(i + 1).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    i += 1;
                }
            }
            '{' if close(i, '}').is_some_and(|e| b[i..e].contains(&',')) => {
                out.push('*');
                i = close(i, '}').unwrap_or(i);
            }
            '[' if close(i, ']').is_some_and(|e| e > i + 1) && i > 0 && !b[i - 1].is_whitespace() => {
                out.push('*');
                i = close(i, ']').unwrap_or(i);
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// The pieces of a value that can each be a path or a name.
fn tokens(value: &str) -> Vec<String> {
    blur(value)
        .split(|c: char| c.is_whitespace() || "\"'`;|&<>()=,:\\".contains(c))
        .filter(|t| !t.is_empty() && !t.contains(OUTSIDE))
        .filter_map(|t| match t.strip_prefix('-') {
            // `-I$ROOT/include`: the path starts where the letters of the option end.
            Some(_) => t.find(['/', '*', '.']).map(|i| t[i..].to_string()),
            None => Some(t.trim_end_matches(['!', '?']).to_string()),
        })
        .map(|t| if t.ends_with("..") { t } else { t.trim_end_matches('.').to_string() })
        .filter(|t| !t.is_empty())
        .collect()
}

/// An absolute path of the system, or one below the home folder.
fn is_outside(t: &str) -> bool {
    t.starts_with(OUTSIDE) || t.starts_with('~') || t.contains("://") || t.strip_prefix('/').is_some_and(|r| SYSTEM_DIRS.contains(&r.split('/').next().unwrap_or("")))
}

/// Is the value only a folder mark, perhaps with `..`, and no name?
fn is_folder(v: &str) -> bool {
    v.starts_with([HERE, CURRENT, GIVEN]) && v[1..].split('/').all(|c| matches!(c, "" | "." | "..")) || !v.is_empty() && v.split('/').all(|c| matches!(c, "." | ".."))
}

struct Reader<'a> {
    known: &'a Known,
    funcs: &'a BTreeSet<String>,
    /// Functions, each with every definition.
    bodies: BTreeMap<&'a str, Vec<&'a [Cmd]>>,
    /// The bodies of `@test` blocks.
    tests: Vec<&'a [Cmd]>,
    own: BTreeMap<String, Vec<&'a [Part]>>,
    /// Values worked out so far.
    memo: RefCell<HashMap<String, Vec<String>>>,
    place: Place,
    /// Functions already read, each with the place it was called in and the place it ends in.
    called: HashMap<(String, u8), Place>,
    /// The script that is started right now does not look for more files in a folder it is given.
    modest: bool,
    /// Work done so far, see [`MAX_STEPS`].
    steps: Cell<usize>,
    out: Uses,
}

static UNKNOWN: [Part; 1] = [Part::Any];

impl<'a> Reader<'a> {
    fn new(script: &'a lex::Script, known: &'a Known) -> Reader<'a> {
        let mut own: BTreeMap<String, Vec<&[Part]>> = BTreeMap::new();
        let mut bodies: BTreeMap<&str, Vec<&[Cmd]>> = BTreeMap::new();
        let mut tests: Vec<&[Cmd]> = Vec::new();
        each(&script.cmds, &mut |c| {
            for (n, w) in &c.sets {
                own.entry(n.clone()).or_default().push(w);
            }
            match &c.body {
                Some((n, b)) if n == "@test" => tests.push(b),
                Some((n, b)) => bodies.entry(n).or_default().push(b),
                None => {}
            }
            // `read x`, `mapfile -t x`, `printf -v x`, `local x`: the value comes from somewhere else.
            if matches!(c.words.first().and_then(literal).as_deref(), Some("read" | "mapfile" | "readarray" | "printf" | "getopts" | "local" | "declare" | "typeset" | "integer")) {
                for n in c.words[1..].iter().filter_map(literal).filter(|n| !n.starts_with('-')) {
                    own.entry(n).or_default().push(&UNKNOWN);
                }
            }
        });
        Reader { known, funcs: &script.funcs, bodies, tests, own, memo: RefCell::default(), place: Place::Start, called: HashMap::new(), modest: false, steps: Cell::new(0), out: Uses::default() }
    }

    /// The whole script: what runs when it starts, then its tests, then the functions nothing here calls.
    fn whole(&mut self, cmds: &[Cmd]) {
        self.commands(cmds, 0);
        let place = self.place;
        // Frameworks call these before every test.
        let tests = !self.tests.is_empty() || self.bodies.keys().any(|n| n.starts_with("test"));
        for n in ["setup_suite", "setup_file", "oneTimeSetUp", "setup", "setUp", "teardown", "teardown_file", "tearDown", "oneTimeTearDown"] {
            let before = self.place;
            if self.bodies.contains_key(n) {
                self.function(n, 0);
            } else if tests && self.known.funcs.contains(n) {
                // From a file that this one loads.
                self.call(n, 0);
            }
            if n.to_lowercase().contains("teardown") {
                self.place = before;
            }
        }
        let ready = self.place;
        // shunit2 calls these itself.
        let found: Vec<&'a str> = self.bodies.keys().filter(|n| n.starts_with("test") && !self.called.keys().any(|(c, _)| c == *n)).copied().collect();
        for n in found {
            self.place = ready;
            self.function(n, 0);
        }
        for b in self.tests.clone() {
            self.place = ready;
            self.commands(b, 0);
        }
        let all: Vec<&'a str> = self.bodies.keys().copied().collect();
        let here = std::mem::take(&mut self.out.here);
        for n in all {
            let quiet = self.called.keys().any(|(c, _)| c == n).then(|| self.out.clone());
            let called = std::mem::take(&mut self.called);
            self.place = Place::Start;
            self.function(n, 0);
            self.called = called;
            let at = std::mem::take(&mut self.out.here);
            // It was read where it is called. Elsewhere it says nothing about this script.
            if let Some(out) = quiet {
                self.out = out;
            }
            self.out.funcs.insert(n.to_string(), at);
            if self.place == Place::Outside {
                self.out.leaving.insert(n.to_string());
            }
            let mut runs = false;
            for b in &self.bodies[n] {
                each(b, &mut |c| {
                    let at = self.name_at(c).0;
                    runs |= matches!(c.words.get(at).map(Vec::as_slice), Some([Part::Var { name, .. }]) if is_argument(name)) || c.words.first().and_then(literal).as_deref() == Some("eval");
                });
            }
            if runs {
                self.out.running.insert(n.to_string());
            }
        }
        self.out.here = here;
        self.place = place;
    }

    fn any(&mut self, why: impl Into<String>) {
        if self.out.any.is_none() {
            self.out.any = Some(why.into());
        }
    }

    /// Is the current folder one of the repository, as far as is known?
    fn inside(&self) -> bool {
        matches!(self.place, Place::Start | Place::Repository)
    }

    /// Any file below the current folder can be used here.
    fn current(&mut self, why: impl Into<String>) {
        match self.place {
            Place::Repository => self.any(why),
            Place::Given => self.out.widens = true,
            Place::Start if self.out.here.any.is_none() => self.out.here.any = Some(why.into()),
            _ => {}
        }
    }

    /// Any file below where `value` starts can be used.
    fn below(&mut self, value: &str, why: impl Into<String>) {
        match value.chars().next() {
            Some(HERE | MAYBE) => self.any(why),
            Some(GIVEN) => self.out.widens = true,
            Some(OUTSIDE | '*' | '/') | None => {}
            _ => self.current(why),
        }
    }

    // ---- values

    fn values_of(&self, name: &str, depth: usize) -> Vec<String> {
        if depth > 40 {
            return vec![MAYBE.to_string()];
        }
        if let Some(words) = self.own.get(name) {
            if let Some(v) = self.memo.borrow().get(name) {
                return v.clone();
            }
            // In its own value (`dir="$dir/x"`) a variable stands for what it gets elsewhere.
            self.memo.borrow_mut().insert(name.to_string(), vec!["*".into()]);
            let (again, first): (Vec<&[Part]>, Vec<&[Part]>) = words.iter().partition(|w| mentions(w, name));
            let mut out: BTreeSet<String> = first.iter().flat_map(|w| self.eval(w, depth + 1)).collect();
            if !again.is_empty() {
                let starts: BTreeSet<String> = out.iter().map(|v| v.chars().next().filter(|c| MARKS.contains(c)).unwrap_or('*').to_string()).collect();
                self.memo.borrow_mut().insert(name.to_string(), if starts.is_empty() { vec![self.unset_value(name)] } else { starts.into_iter().collect() });
                out.extend(again.iter().flat_map(|w| self.eval(w, depth + 1)));
            }
            let out = limited(out);
            self.memo.borrow_mut().insert(name.to_string(), out.clone());
            return out;
        }
        match self.known.vars.get(name) {
            // An argument of some other script: where that was handed over, nothing showed that it is used here.
            Some(v) if name != "HOME" => v.iter().map(|v| v.replace(GIVEN, &MAYBE.to_string())).collect(),
            _ => vec![self.unset_value(name)],
        }
    }

    /// The value of a variable that no script sets.
    fn unset_value(&self, name: &str) -> String {
        if OUTSIDE_VARS.contains(&name) {
            return OUTSIDE.to_string();
        }
        match name {
            "0" | "BASH_SOURCE" | "BATS_TEST_DIRNAME" | "BATS_TEST_FILENAME" | "BATS_CWD" | "ZSH_SCRIPT" | "ZSH_ARGZERO" | "funcsourcetrace" | "funcfiletrace" => HERE.to_string(),
            "PWD" | "OLDPWD" => CURRENT.to_string(),
            n if is_argument(n) => GIVEN.to_string(),
            n if SHELL_VARS.contains(&n) => "*".to_string(),
            // Set by whoever runs the tests: it can be the repository.
            _ => MAYBE.to_string(),
        }
    }

    /// Everything a word can stand for. `*` is an unknown piece.
    fn eval(&self, w: &[Part], depth: usize) -> Vec<String> {
        if self.steps.get() > MAX_STEPS {
            return vec![MAYBE.to_string()];
        }
        let mut out = vec![String::new()];
        for p in w {
            self.steps.set(self.steps.get() + out.len());
            let values: Vec<String> = match p {
                Part::Text(t) => vec![t.replace(MARKS, "")],
                Part::Any => vec!["*".into()],
                Part::List(l) => l.iter().flat_map(|w| self.eval(w, depth)).collect(),
                Part::Run(c) => vec![self.output(c, depth)],
                Part::Var { name, edited, other } => {
                    let mut v = if name.is_empty() {
                        // zsh: `${(%):-%x}` is the file being read.
                        let own = other.as_ref().and_then(literal).is_some_and(|t| t.contains("(%") && (t.contains("%x") || t.contains("%N")));
                        vec![if own { HERE.to_string() } else { "*".into() }]
                    } else {
                        self.values_of(name, depth)
                    };
                    if *edited {
                        // What is cut from a path still starts where it did.
                        let starts: BTreeSet<String> = v.iter().map(|v| v.chars().next().filter(|c| MARKS.contains(c)).unwrap_or('*').to_string()).collect();
                        v = starts.into_iter().collect();
                    } else if let Some(o) = other {
                        v.extend(self.eval(o, depth + 1));
                    }
                    v
                }
            };
            if values.len() * out.len() > 4 * MAX_VALUES {
                let mark = if out.iter().all(String::is_empty) { mark_of(&values) } else { "*".to_string() };
                out.iter_mut().for_each(|o| o.push_str(&mark));
            } else if !values.is_empty() {
                out = out.iter().flat_map(|o| values.iter().map(move |v| if o.is_empty() { v.clone() } else { format!("{o}{}", inner_mark(o, v)) })).collect();
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// What a substitution prints, as far as it is a path: where that path starts.
    fn output(&self, cmds: &[Cmd], depth: usize) -> String {
        if depth > 40 {
            return MAYBE.to_string();
        }
        let mut starts: BTreeSet<char> = BTreeSet::new();
        let moved = cmds.iter().any(|c| matches!(c.words.first().and_then(literal).as_deref(), Some("cd" | "pushd")));
        for c in cmds {
            let name = c.words.first().and_then(literal).unwrap_or_default();
            match name.as_str() {
                "mktemp" | "temp_make" => return OUTSIDE.to_string(),
                "basename" | "cat" | "date" | "uname" | "wc" | "git" if name != "git" || !c.words.iter().filter_map(literal).any(|t| t.starts_with("--show-") || t.starts_with("--git-")) => continue,
                "git" => {
                    starts.insert(CURRENT);
                }
                "pwd" if !moved => {
                    starts.insert(CURRENT);
                }
                n if self.funcs.contains(n) || self.known.funcs.contains(n) || self.known.by_name.contains_key(n) && !is_system(n) => {
                    starts.insert(MAYBE);
                }
                _ => {}
            }
            for v in c.words.iter().skip(1).chain(&c.inputs).flat_map(|w| self.eval(w, depth + 1)) {
                let path_tool = matches!(name.as_str(), "cd" | "pushd" | "pwd" | "realpath" | "readlink" | "dirname" | "cygpath" | "echo" | "printf");
                match v.chars().next() {
                    Some(m) if MARKS.contains(&m) && (path_tool || v.chars().count() == 1) => {
                        starts.insert(m);
                    }
                    Some('.') if path_tool && matches!(name.as_str(), "cd" | "realpath" | "readlink") => {
                        starts.insert(CURRENT);
                    }
                    _ => {}
                }
            }
        }
        // `cd "$(dirname "$0")/.." && pwd` starts at the script, though `pwd` alone is the current folder.
        [HERE, CURRENT, MAYBE, GIVEN, OUTSIDE].iter().find(|m| starts.contains(m)).map_or("*".to_string(), |m| m.to_string())
    }

    // ---- commands

    fn commands(&mut self, cmds: &[Cmd], depth: usize) {
        if self.steps.get() > MAX_STEPS {
            return;
        }
        let mut open: Vec<Branches> = Vec::new();
        for c in cmds {
            match c.flow {
                Some(Flow::Open) => open.push(Branches { before: self.place, ends: None, complete: false }),
                Some(Flow::Next { last }) => {
                    if let Some(b) = open.last_mut() {
                        b.ends = Some(b.ends.map_or(self.place, |e| e.or(self.place)));
                        b.complete |= last;
                        self.place = b.before;
                    }
                }
                Some(Flow::Close) => self.meet(open.pop()),
                None if c.body.is_none() => self.command(c, depth),
                None => {}
            }
        }
        while let Some(b) = open.pop() {
            self.meet(Some(b));
        }
    }

    /// After the last branch the current folder can be that of any of them.
    fn meet(&mut self, b: Option<Branches>) {
        if let Some(b) = b {
            let ends = b.ends.map_or(self.place, |e| e.or(self.place));
            self.place = if b.complete { ends } else { ends.or(b.before) };
        }
    }

    /// Call a function of this script or of another one.
    fn call(&mut self, name: &str, depth: usize) {
        if self.bodies.contains_key(name) {
            return self.function(name, depth);
        }
        if self.inside() {
            self.out.here.funcs.insert(name.to_string());
        }
        if self.known.leaving.contains(name) {
            self.place = Place::Outside;
        }
    }

    /// Call a function of this script.
    fn function(&mut self, name: &str, depth: usize) {
        let Some(bodies) = self.bodies.get(name).cloned() else { return };
        let key = (name.to_string(), self.place as u8);
        if let Some(end) = self.called.get(&key) {
            self.place = *end;
            return;
        }
        if depth > MAX_DEPTH {
            return;
        }
        // A function that calls itself ends where it began.
        self.called.insert(key.clone(), self.place);
        let (start, mut end) = (self.place, None::<Place>);
        for b in bodies {
            self.place = start;
            self.commands(b, depth + 1);
            end = Some(end.map_or(self.place, |e| e.or(self.place)));
        }
        self.place = end.unwrap_or(start);
        self.called.insert(key, self.place);
    }

    /// The commands inside the words of this one. They cannot change its folder.
    fn inner(&mut self, w: &Word, depth: usize) {
        for p in w {
            match p {
                Part::Run(c) => {
                    let place = self.place;
                    self.commands(c, depth);
                    self.place = place;
                }
                Part::List(l) => l.iter().for_each(|w| self.inner(w, depth)),
                Part::Var { other: Some(w), .. } => self.inner(w, depth),
                _ => {}
            }
        }
    }

    fn command(&mut self, c: &Cmd, depth: usize) {
        c.sets.iter().map(|(_, w)| w).chain(&c.words).chain(&c.inputs).for_each(|w| self.inner(w, depth));
        for (name, w) in &c.sets {
            // Folders on the search path are covered by the names of the commands in them.
            if matches!(name.as_str(), "PATH" | "path" | "fpath" | "MANPATH" | "IFS") {
                continue;
            }
            // A file in a variable is used, whatever happens to the value later. A folder counts where it is used.
            let items: Vec<&Word> = w.iter().filter_map(|p| if let Part::List(l) = p { Some(l) } else { None }).flatten().chain([w]).collect();
            for v in items.into_iter().flat_map(|w| self.eval(w, 0)).collect::<Vec<_>>() {
                self.mention(&v, How::Name, false);
            }
        }
        // Text that is written to a file can be a script that runs later.
        let printed = c.words.first().and_then(literal).is_some_and(|n| PRINTERS.contains(&n.as_str())) && c.writes;
        for w in c.inputs.iter().chain(c.words.iter().filter(|_| printed)) {
            for v in self.eval(w, 0) {
                self.mention(&v, if v.contains('\n') || printed { How::Run } else { How::Read }, true);
                let text = v.trim_start();
                if text.lines().next().is_some_and(super::find::is_shell_line) && depth < MAX_DEPTH {
                    // It is started somewhere else, and what it defines stays there.
                    let place = std::mem::replace(&mut self.place, Place::Given);
                    self.script(text, depth);
                    self.place = place;
                }
            }
        }
        let (at, source) = self.name_at(c);
        let Some(name_word) = c.words.get(at) else { return };
        if matches!(name_word.as_slice(), [Part::Run(_)]) && at == 0 && c.words.len() == 1 {
            return;
        }
        let names = self.eval(name_word, 0);
        let args: Vec<Word> = c.words[at + 1..].to_vec();
        if source {
            self.sourced(name_word, &names, c.words.first().and_then(literal).as_deref() == Some("load"));
            self.arguments("", &args);
            return;
        }
        for name in &names {
            self.modest = false;
            self.start(name, name_word, &args, c, depth);
        }
        self.modest = false;
        // The words before the name belong to what runs it: `env -C dir`, `timeout 5`.
        self.arguments("env", &c.words[..at]);
    }

    /// Where the word is that names what really runs, and whether that is a script read into this shell.
    fn name_at(&self, c: &Cmd) -> (usize, bool) {
        let text = |i: usize| c.words.get(i).and_then(literal).unwrap_or_default();
        let mut at = 0;
        loop {
            let t = text(at);
            if matches!(t.as_str(), "." | "source" | "load" | "Include") && at + 1 < c.words.len() {
                return (at + 1, true);
            }
            // `command -v x` only asks.
            let asks = t == "command" && matches!(text(at + 1).as_str(), "-v" | "-V");
            if !WRAPPERS.contains(&t.as_str()) || asks || at + 1 >= c.words.len() {
                return (at, false);
            }
            let wrapper = at;
            let mut counted = false;
            at += 1;
            let takes = WRAPPER_OPTIONS.iter().find(|(w, _)| *w == t).map_or(&[][..], |(_, o)| *o);
            while at < c.words.len() {
                let t = text(at);
                if takes.contains(&t.as_str()) {
                    at += 2;
                    continue;
                }
                let option = t.starts_with('-') || t == "!";
                let set = matches!(c.words[at].first(), Some(Part::Text(x)) if x.contains('=') && !x.starts_with('/'));
                let count = !counted && matches!(text(wrapper).as_str(), "timeout" | "gtimeout");
                if option || set || count {
                    counted |= count && !option && !set;
                    at += 1;
                } else {
                    break;
                }
            }
            if at >= c.words.len() {
                return (wrapper, false);
            }
        }
    }

    fn sourced(&mut self, word: &Word, names: &[String], load: bool) {
        for n in names.iter().filter(|n| !is_outside(n)) {
            let comps = known_end(n);
            if comps.is_empty() {
                if n.contains('/') {
                    self.below(n, "which sources a file whose name is computed");
                } else if self.unset(word) {
                    self.any("which sources a file that a variable from outside names");
                }
                continue;
            }
            let found = self.known.matching(&comps);
            let mut ends = vec![comps.clone()];
            if load {
                let mut c = comps.clone();
                if let Some(l) = c.last_mut() {
                    l.push_str(".bash");
                }
                ends.push(c);
            }
            let missing = found.is_empty() && ends.iter().all(|c| self.known.matching(c).is_empty());
            for c in &ends {
                self.out.paths.insert(c.join("/"));
                self.out.scripts.insert(c.join("/"));
                if self.inside() {
                    self.out.here.scripts.insert(c.join("/"));
                }
            }
            if let Some(f) = found.iter().find(|f| self.known.programs.contains(*f)) {
                self.any(format!("which sources {f}"));
            }
            // Helper libraries of the test frameworks are often installed or checked out apart from the repository.
            let library = n.contains("bats") || n.contains("shunit") || load;
            if missing && !library {
                self.missing(n, &comps);
            }
        }
    }

    /// Is this a lone variable that no script sets?
    fn unset(&self, word: &Word) -> bool {
        let [Part::Var { name, other: None, edited: false }] = word.as_slice() else { return false };
        !self.own.contains_key(name) && !self.known.vars.contains_key(name) && self.unset_value(name).starts_with(MAYBE)
    }

    /// A command called `name`.
    fn start(&mut self, name: &str, word: &Word, args: &[Word], c: &Cmd, depth: usize) {
        // `$SUDO make`, with nothing in the variable: the next word is the command.
        if name.is_empty() && !args.is_empty() && depth < MAX_DEPTH {
            return self.command(&Cmd { words: args.to_vec(), ..Cmd::default() }, depth + 1);
        }
        // A command kept in one string: `CLI="node cli.js"; $CLI x`.
        if name.trim().contains(char::is_whitespace) {
            if depth < MAX_DEPTH {
                self.script(name, depth);
            }
            self.arguments("", args);
            return;
        }
        if is_outside(name) {
            let base = file_name(name).to_string();
            // `/usr/bin/python3 x.py` is python3.
            if name.starts_with(OUTSIDE) || !is_system(&base) {
                self.arguments("", args);
                return;
            }
            return self.start(&base, word, args, c, depth);
        }
        if name.contains('/') {
            let comps = known_end(name);
            let found = self.known.matching(&comps);
            if comps.is_empty() {
                self.below(name, "which runs a command whose path is computed");
            } else if found.is_empty() {
                self.missing(name, &comps);
            } else {
                self.ran(&comps, &found);
            }
            return self.arguments("", args);
        }
        if name.contains('*') || name.starts_with(MARKS) {
            let comps = known_end(name);
            if !comps.is_empty() {
                let found = self.known.matching(&comps);
                self.ran(&comps, &found);
                if found.is_empty() && self.known.declared.iter().any(|d| component(&comps[0], d)) {
                    self.any("which runs a command whose name is computed");
                }
            } else if self.unset(word) {
                self.any("which runs a command that a variable from outside names");
            }
            return self.arguments("", args);
        }
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || "._+-@[:".contains(c)) {
            return self.arguments("", args);
        }
        let own = self.funcs.contains(name);
        if own || self.known.funcs.contains(name) {
            self.arguments(name, args);
            self.call(name, depth);
            return;
        }
        self.out.remote |= matches!(name, "ssh" | "scp");
        if !SHELL_BUILTIN_NAMES.contains(&name) {
            // A script of that name can stand in for a system tool when its folder is on the search path.
            let comps = [name.to_string()];
            let found = self.known.matching(&comps);
            if !found.is_empty() {
                self.ran(&comps, &found);
            } else if BUILDERS.contains(&name) {
                self.out.starts_tools = true;
                self.tool(name, args);
            } else if name == "bats" {
                self.out.starts_tools = true;
            } else if !is_system(name) {
                if self.known.built.contains(name) {
                    self.any(format!("which runs {name}"));
                }
                // Installed from elsewhere. It uses what it is given.
                self.tree("other", args);
            }
        }
        if LOOKUPS.contains(&name) || name == "command" {
            return self.lookup(args);
        }
        match name {
            "cd" | "pushd" => self.go(args),
            "popd" => self.place = Place::Start,
            "eval" | "trap" => {
                let code = if name == "trap" { args.len().min(1) } else { args.len() };
                let text = args[..code].iter().flat_map(|w| self.eval(w, 0)).collect::<Vec<_>>();
                if depth < MAX_DEPTH {
                    let place = self.place;
                    text.iter().for_each(|t| self.script(t, depth));
                    if name == "trap" {
                        self.place = place;
                    }
                }
            }
            "git" => self.git(args),
            n if SHELLS.contains(&n) => return self.shell(args, c, depth),
            n if INTERPRETERS.contains(&n) || n.starts_with("python") => return self.interpreter(args, c),
            _ => {}
        }
        if TREES.contains(&name) {
            self.tree(name, args);
        }
        self.arguments(name, args);
    }

    /// Files of the repository are run as commands.
    fn ran(&mut self, comps: &[String], found: &[String]) {
        self.modest = !found.is_empty() && found.iter().all(|f| self.known.modest.contains(f));
        self.out.paths.insert(comps.join("/"));
        if self.inside() {
            self.out.here.scripts.insert(comps.join("/"));
        }
        if let Some(p) = found.iter().find(|f| self.known.programs.contains(*f)) {
            self.any(format!("which runs {p}"));
        }
    }

    /// A build or test tool works on the project in the current folder, or on the one it is given.
    fn tool(&mut self, name: &str, args: &[Word]) {
        if matches!(args.first().and_then(literal).as_deref(), Some("version" | "--version" | "-V" | "--help" | "help")) {
            return;
        }
        let given = args.iter().flat_map(|w| self.eval(w, 0)).any(|v| v.contains([HERE, MAYBE, GIVEN]));
        if given {
            self.any(format!("which runs {name} on the repository"));
        } else {
            self.current(format!("which runs {name}"));
        }
    }

    fn go(&mut self, args: &[Word]) {
        let to: Vec<String> = args.iter().filter(|w| !literal(w).is_some_and(|t| t.starts_with('-') && t.len() > 1)).flat_map(|w| self.eval(w, 0)).collect();
        let places: Vec<Place> = to
            .iter()
            .map(|t| {
                if is_outside(t) {
                    Place::Outside
                } else if t.starts_with([HERE, MAYBE]) {
                    Place::Repository
                } else if t == "-" {
                    Place::Start
                } else if t.starts_with(['*', GIVEN]) || t.is_empty() {
                    Place::Given
                } else {
                    self.place
                }
            })
            .collect();
        // Without an argument: the home folder.
        self.place = [Place::Repository, Place::Start, Place::Given].into_iter().find(|p| places.contains(p)).unwrap_or(Place::Outside);
    }

    /// The commands whose existence is asked for. What is found can be run later through a variable.
    fn lookup(&mut self, args: &[Word]) {
        for v in args.iter().flat_map(|w| self.eval(w, 0)).collect::<Vec<_>>() {
            let name = v.as_str();
            if name.is_empty() || name.starts_with('-') || is_outside(name) || BUILDERS.contains(&name) || self.funcs.contains(name) || self.known.funcs.contains(name) {
                continue;
            }
            self.mention(name, How::Run, false);
            if self.known.declared.contains(name) && !is_system(name) && !self.known.by_name.contains_key(name) {
                self.any(format!("which looks for {name}"));
            }
        }
    }

    /// Shell code in a string.
    fn script(&mut self, text: &str, depth: usize) {
        // Where its paths start is lost in the text, so they are noted here.
        for t in text.split(|c: char| c.is_whitespace() || "\"';()=".contains(c)).filter(|t| t.contains('/') && t.contains([HERE, CURRENT])) {
            if known_end(t).is_empty() && blur(t).ends_with('*') {
                self.below(t, "which uses a file whose path is computed");
            }
        }
        let inner = lex::parse(&text.replace(OUTSIDE, "/tmp/x").replace([HERE, MAYBE], "$BATS_TEST_DIRNAME").replace(CURRENT, "$PWD"));
        // Part of a command line, such as the start of a pipe, is no error here: its words were seen.
        self.commands(&inner.cmds, depth + 1);
        for c in &inner.cmds {
            if let Some((_, b)) = &c.body {
                self.commands(b, depth + 1);
            }
        }
    }

    /// `bash file args`, `bash -c text`, or a script on standard input.
    fn shell(&mut self, args: &[Word], c: &Cmd, depth: usize) {
        let place = self.place;
        for i in &c.inputs {
            for t in self.eval(i, 0) {
                if depth < MAX_DEPTH && t.contains(char::is_whitespace) {
                    self.script(&t, depth);
                    self.place = place;
                }
            }
        }
        let mut k = 0;
        while let Some(w) = args.get(k) {
            let t = literal(w).unwrap_or_default();
            if t.starts_with('-') && !t.starts_with("--") && t.contains('c') {
                let texts = args.get(k + 1).map(|w| self.eval(w, 0)).unwrap_or_default();
                if depth < MAX_DEPTH {
                    for t in texts {
                        self.script(&t, depth);
                        self.place = place;
                    }
                }
                return self.arguments("", &args[(k + 2).min(args.len())..]);
            }
            if matches!(t.as_str(), "-o" | "+o" | "-O" | "--rcfile" | "--init-file") {
                k += 2;
            } else if t.starts_with(['-', '+']) {
                k += 1;
            } else {
                break;
            }
        }
        let Some(w) = args.get(k) else { return };
        for v in self.eval(w, 0) {
            self.script_file(&v, w);
            if !is_outside(&v) {
                self.out.scripts.insert(known_end(&v).join("/"));
            }
        }
        self.arguments("", &args[k + 1..]);
        self.arguments("env", &args[..k]);
    }

    /// A file given to a shell or an interpreter to run.
    fn script_file(&mut self, v: &str, w: &Word) {
        if is_outside(v) {
            return;
        }
        let comps = known_end(v);
        if comps.is_empty() {
            if v.contains('/') {
                self.below(v, "which runs a script whose path is computed");
            } else if self.unset(w) {
                self.any("which runs a script that a variable from outside names");
            }
            return;
        }
        let found = self.known.matching(&comps);
        self.ran(&comps, &found);
        if found.is_empty() {
            self.missing(v, &comps);
        }
    }

    /// A script or program that is run but not there. Either the scripts write it, and what it holds was seen there, or
    /// a build makes it: then its name is in a build file, or it lies in a folder below the repository.
    fn missing(&mut self, value: &str, comps: &[String]) {
        let name = comps.last().map(String::as_str).unwrap_or("");
        let why = format!("which runs {}, a file that is not in the repository", comps.join("/"));
        if self.known.built.contains(name) && !value.starts_with('*') {
            self.any(why);
        } else if value.starts_with(HERE) || comps.len() > 1 {
            self.below(value, why);
        }
    }

    fn interpreter(&mut self, args: &[Word], c: &Cmd) {
        let mut code: Vec<String> = c.inputs.iter().flat_map(|w| self.eval(w, 0)).collect();
        let mut k = 0;
        let mut inline = !code.is_empty();
        while let Some(w) = args.get(k) {
            let t = literal(w).unwrap_or_default();
            if t == "-m" {
                let module = args.get(k + 1).and_then(literal).unwrap_or_default();
                self.out.starts_tools |= matches!(module.as_str(), "pytest" | "unittest" | "build" | "pip" | "tox" | "nox");
                if !PLAIN_MODULES.contains(&module.as_str()) {
                    let top = module.split('.').next().unwrap_or("");
                    if self.known.dirs.contains(top) || self.known.by_name.contains_key(&format!("{top}.py")) || module.is_empty() {
                        self.any(format!("which runs the Python module {module}"));
                    } else {
                        self.tool(&module, args);
                    }
                }
                return self.arguments("", &args[(k + 2).min(args.len())..]);
            }
            let eval = matches!(t.as_str(), "--eval" | "--print" | "-Command" | "-command") || t.starts_with('-') && !t.starts_with("--") && t.len() <= 6 && t.ends_with(['c', 'e', 'p', 'E', 'r']);
            if eval {
                inline = true;
                code.extend(args.get(k + 1).map(|w| self.eval(w, 0)).unwrap_or_default());
                k += 2;
                break;
            }
            if matches!(t.as_str(), "test" | "--test") {
                // `bun test`, `node --test`: another test runner.
                self.out.starts_tools = true;
                self.tool("the tests of another language", args);
            }
            if t.starts_with('-') || t == "run" || t == "eval" {
                inline |= t == "-";
                k += 1;
                if t == "-" {
                    break;
                }
            } else {
                break;
            }
        }
        if !inline {
            if let Some(w) = args.get(k) {
                for v in self.eval(w, 0) {
                    self.script_file(&v, w);
                }
                k += 1;
            }
        }
        code.iter().for_each(|t| self.code(t));
        self.arguments("", args.get(k..).unwrap_or_default());
    }

    /// Code of another language inside the script.
    fn code(&mut self, text: &str) {
        self.mention(text, How::Read, true);
        if text.contains(HERE) && text.split(|c: char| !(MARKS.contains(&c) || c.is_alphanumeric() || "_-./*".contains(c))).any(is_folder) {
            self.any("which runs code on the repository");
        }
        let word = |c: char| !(c.is_alphanumeric() || "_-./*".contains(c));
        let loads = |line: &str| ["import", "require", "load", "use ", "include"].iter().any(|k| line.contains(k));
        for (t, loads) in text.lines().flat_map(|l| l.split(word).map(move |t| (t, loads(l)))).filter(|(t, _)| !t.is_empty()) {
            let t = t.trim_matches('.');
            let module = t.trim_start_matches("./").split('.').next().unwrap_or(t);
            if loads && !module.is_empty() && self.known.programs.iter().any(|p| file_name(p).split('.').next() == Some(file_name(module))) {
                return self.any(format!("which runs code that can load {module}"));
            }
            if !t.contains('/') && self.known.dirs.contains(t) {
                self.out.trees.insert(t.to_string());
            }
        }
    }

    fn git(&mut self, args: &[Word]) {
        let mut k = 0;
        let mut at: Option<Vec<String>> = None;
        while let Some(w) = args.get(k) {
            match literal(w).as_deref() {
                Some("-C") => {
                    at = args.get(k + 1).map(|w| self.eval(w, 0));
                    k += 2;
                }
                Some("-c") => k += 2,
                _ if matches!(w.first(), Some(Part::Text(t)) if t.starts_with("--git-dir=") || t.starts_with("--work-tree=")) => {
                    at = Some(self.eval(w, 0).iter().filter_map(|v| v.split_once('=')).map(|(_, v)| v.to_string()).collect());
                    k += 1;
                }
                Some(t) if t.starts_with('-') => k += 1,
                _ => break,
            }
        }
        let sub = args.get(k).and_then(literal).unwrap_or_default();
        if matches!(sub.as_str(), "ls-files" | "grep" | "archive" | "worktree" | "stash" | "ls-tree" | "checkout-index" | "check-ignore" | "check-attr" | "submodule") {
            let why = format!("which runs git {sub} in the repository");
            match at {
                Some(at) => at.iter().for_each(|v| self.below(v, why.clone())),
                None => self.current(why),
            }
        }
        if sub == "clone" {
            let from: Vec<String> = args[k + 1..].iter().flat_map(|w| self.eval(w, 0)).filter(|v| is_folder(v) || v.starts_with(MAYBE)).collect();
            from.iter().for_each(|v| self.below(v, "which clones the repository"));
        }
    }

    /// Commands that use whole folders.
    fn tree(&mut self, name: &str, args: &[Word]) {
        let flags: String = args.iter().filter_map(literal).filter(|t| t.starts_with('-') && !t.starts_with("--")).collect();
        let long: Vec<String> = args.iter().filter_map(literal).filter(|t| t.starts_with("--")).collect();
        let deep = flags.contains(['r', 'R']) || flags.contains('a') && !name.ends_with("grep") || long.iter().any(|f| f.starts_with("--recursive") || f == "--archive");
        if matches!(name, "grep" | "egrep" | "fgrep" | "cp" | "diff" | "scp") && !deep {
            return;
        }
        // `find "$ROOT" -name '*.md'` uses only what has such a name, and the name is followed like any other.
        let words: Vec<String> = args.iter().flat_map(|w| self.eval(w, 0)).collect();
        let pattern = words.iter().zip(words.iter().skip(1)).any(|(a, b)| matches!(a.as_str(), "-name" | "-iname" | "-path") && !known_end(b).is_empty());
        if name == "find" && pattern && !words.iter().any(|t| matches!(t.as_str(), "!" | "-not" | "-o" | "-or")) {
            return;
        }
        let mut paths: Vec<&Word> = args.iter().filter(|w| !literal(w).is_some_and(|t| t.starts_with('-'))).collect();
        if name == "find" {
            // The folders come first, then the tests.
            paths = args.iter().take_while(|w| !literal(w).is_some_and(|t| t.starts_with(['-', '(', '!']))).collect();
        }
        if name == "for" {
            paths.drain(..paths.len().min(2));
        }
        // The last argument is where the files go.
        if matches!(name, "cp" | "mv" | "ln" | "rsync" | "scp") && paths.len() > 1 {
            paths.pop();
        }
        // The first is what to look for, not where.
        if matches!(name, "grep" | "egrep" | "fgrep" | "rg" | "fd") && !paths.is_empty() {
            paths.remove(0);
        }
        if name == "ls" && flags.contains('d') {
            return;
        }
        if name == "tar" && !flags.contains('c') && !args.first().and_then(literal).is_some_and(|t| t.starts_with('c')) {
            return;
        }
        // Without a folder `grep` reads its input.
        if paths.is_empty() && matches!(name, "find" | "ls" | "tree" | "fd" | "grep") && (name != "grep" || deep) {
            return self.current(format!("which runs {name} in the current folder"));
        }
        for v in paths.into_iter().flat_map(|w| self.eval(w, 0)).collect::<Vec<_>>() {
            let comps = known_end(&v);
            if name != "for" && is_folder(&v) || v.starts_with(MAYBE) && comps.is_empty() && name != "for" && name != "other" {
                self.below(&v, if name == "other" { "which hands over the folder of the repository".to_string() } else { format!("which runs {name} on the repository") });
            } else if !is_outside(&v) && comps.len() == 1 && self.known.dirs.contains(&comps[0]) {
                self.out.trees.insert(comps.join("/"));
            }
        }
    }

    /// The words after the name of command `name` (empty: a script or program that can do anything with them).
    fn arguments(&mut self, name: &str, args: &[Word]) {
        if MAKERS.contains(&name) {
            return;
        }
        let printer = PRINTERS.contains(&name);
        let ours = name.is_empty() || self.funcs.contains(name) || self.known.funcs.contains(name);
        let how = if !ours && (READERS.contains(&name) || printer || matches!(name, "for" | "env")) { How::Read } else { How::Run };
        let how = if args.iter().any(|w| matches!(literal(w).as_deref(), Some("-exec" | "-execdir" | "-ok"))) { How::Run } else { how };
        let exists = !ours && (matches!(name, "[" | "[[" | "test") || printer);
        let modest = self.known.modest_funcs.contains(name) || name.is_empty() && self.modest;
        // `assert_ok cargo build`: a function that runs its arguments.
        let running = self.known.running.contains(name) || self.out.running.contains(name);
        for (i, w) in args.iter().enumerate() {
            for v in self.eval(w, 0) {
                // `check "label" my_function`: the name of a function is a call that happens in there.
                if ours && v != name && (self.funcs.contains(&v) || self.known.funcs.contains(&v)) {
                    let place = self.place;
                    self.call(&v, 1);
                    self.place = place;
                }
                if ours && !v.starts_with(OUTSIDE) {
                    let first = v.split_whitespace().next().unwrap_or("");
                    let more = i + 1 < args.len() || v.contains(' ');
                    let tool = BUILDERS.contains(&first)
                        && (running || more && name.is_empty() && i == 0)
                        && !(v != first && matches!(first, "go" | "make" | "just" | "task" | "swift" | "mix" | "cross" | "black"));
                    if tool && !self.known.by_name.contains_key(first) {
                        self.tool(first, &args[i + 1..]);
                    } else if running && self.known.declared.contains(first) && !is_system(first) && !self.known.by_name.contains_key(first) {
                        self.any(format!("which hands over the command {first}"));
                    }
                }
                self.mention(&v, if exists { How::Name } else { how }, !exists);
                if exists {
                    continue;
                }
                if how == How::Run && is_folder(&v) && !(is_system(name) && !ours) && !modest {
                    self.below(&v, "which hands over the folder of the repository");
                }
                // `"$ROOT/$x"`: the name of the file is not in this word.
                let one = !v.contains(char::is_whitespace);
                if one && v.contains('/') && !is_outside(&v) && known_end(&v).is_empty() && blur(&v).ends_with('*') || v == "*" && matches!(w.as_slice(), [Part::Text(_)]) && name != "expr" {
                    let value = if v == "*" { "./*" } else { v.as_str() };
                    self.below(value, "which uses a file whose path is computed");
                }
            }
        }
    }

    /// Note the files that `value` names. `folders`: a named folder is used with all it holds.
    fn mention(&mut self, value: &str, how: How, folders: bool) {
        self.steps.set(self.steps.get() + value.len() / 16);
        if self.steps.get() > MAX_STEPS {
            return;
        }
        // A path with a space in it is one name.
        if value.contains(' ') && !value.contains('\n') && !value.contains(OUTSIDE) {
            let comps = known_end(value);
            if !comps.is_empty() && !self.known.matching(&comps).is_empty() {
                self.out.paths.insert(comps.join("/"));
            }
        }
        for t in tokens(value) {
            if is_outside(&t) {
                continue;
            }
            let comps = known_end(&t);
            let Some(last) = comps.last() else { continue };
            let bare = comps.len() == 1 && !t.contains('/');
            let letters = comps.iter().flat_map(|c| c.chars()).filter(|c| c.is_alphanumeric()).count();
            let found = self.known.matching(&comps);
            if bare && found.is_empty() {
                // A file that was deleted is still named like one.
                let e = ext(&t);
                if t.contains('*') || e.is_empty() || !e.starts_with(|c: char| c.is_ascii_alphabetic()) || e.len() > 8 || t.starts_with('.') && t.matches('.').count() == 1 {
                    continue;
                }
            }
            // `*s` and the like come from text around a variable.
            if bare && letters < 2 {
                continue;
            }
            if bare && matches!(t.as_str(), "run" | "test" | "load" | "install" | "setup") && how != How::Run {
                continue;
            }
            self.out.paths.insert(comps.join("/"));
            // `"$name.py"` is still a part of a name.
            if how == How::Run && !(bare && t.contains('*')) {
                if let Some(p) = found.iter().find(|f| self.known.programs.contains(*f)) {
                    self.any(format!("which hands over {p}"));
                }
            }
            if !bare && !last.contains('*') && self.known.dirs.contains(last) && folders {
                self.out.trees.insert(comps.join("/"));
            }
        }
    }
}

/// `$1`, `$@`, `$*`.
fn is_argument(name: &str) -> bool {
    matches!(name, "@" | "*") || !name.is_empty() && name != "0" && name.bytes().all(|c| c.is_ascii_digit())
}

/// Where a value starts when there are too many to list.
fn mark_of(values: &[String]) -> String {
    [HERE, MAYBE, CURRENT, GIVEN]
        .iter()
        .find(|m| values.iter().any(|v| v.starts_with(**m)))
        .map_or_else(|| if values.iter().all(|v| v.starts_with(OUTSIDE)) { OUTSIDE.to_string() } else { "*".to_string() }, |m| m.to_string())
}

fn limited(values: BTreeSet<String>) -> Vec<String> {
    let values: Vec<String> = values.into_iter().collect();
    if values.len() > MAX_VALUES {
        vec![mark_of(&values)]
    } else {
        values
    }
}

/// `v` as it stands after `before`: a mark counts only at the start of a word.
fn inner_mark(before: &str, v: &str) -> String {
    if before.ends_with(|c: char| c.is_whitespace() || "=:\"',(".contains(c)) {
        v.to_string()
    } else {
        v.replacen(MARKS, "*", 1)
    }
}

/// Does a word use the variable `name`?
fn mentions(w: &[Part], name: &str) -> bool {
    w.iter().any(|p| match p {
        Part::Var { name: n, other, .. } => n == name || other.as_ref().is_some_and(|o| mentions(o, name)),
        Part::Run(c) => c.iter().any(|c| c.words.iter().chain(&c.inputs).any(|w| mentions(w, name))),
        Part::List(l) => l.iter().any(|w| mentions(w, name)),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &[&str] = &["lib/a.sh", "lib/b.sh", "hooks/pre/x.sh", "hooks/y.sh", "lib/c.bash", "bin/tool", "src/main.py", "data/list.txt", "docs/a.md"];

    fn known() -> Known {
        let mut k = Known::default();
        for f in FILES {
            k.by_name.entry(file_name(f).to_string()).or_default().push(f.to_string());
            k.dirs.extend(f.split('/').rev().skip(1).map(String::from));
            if f.ends_with(".py") {
                k.programs.insert(f.to_string());
            } else if matches!(ext(f), "sh" | "bash") || *f == "bin/tool" {
                k.shell.insert(f.to_string());
            }
        }
        k.built = BTreeSet::from(["app".to_string()]);
        k.declared = k.built.clone();
        k
    }

    fn read(src: &str) -> Uses {
        uses(&lex::parse(src), &known())
    }

    fn files(src: &str) -> Vec<String> {
        let (k, u) = (known(), read(src));
        let comps = |p: &String| p.split('/').map(String::from).collect::<Vec<_>>();
        FILES
            .iter()
            .filter(|f| u.paths.iter().any(|p| ends_in(f, &comps(p))) || u.trees.iter().any(|t| is_below(f, &comps(t))))
            .filter(|f| k.by_name.contains_key(file_name(f)))
            .map(|f| f.to_string())
            .collect()
    }

    #[test]
    fn named_files_are_followed_through_variables() {
        for (src, expect) in [
            (". ./lib/a.sh", &["lib/a.sh"][..]),
            ("DIR=$(cd \"$(dirname \"$0\")/..\" && pwd)\nsource \"$DIR/lib/a.sh\"", &["lib/a.sh"]),
            ("for n in a b; do . \"lib/$n.sh\"; done", &["lib/a.sh", "lib/b.sh"]),
            ("load ../lib/c", &["lib/c.bash"]),
            ("PATH=bin:$PATH; run tool --x", &["bin/tool"]),
            ("grep -q x \"$BATS_TEST_DIRNAME/../data/list.txt\"", &["data/list.txt"]),
            ("cp -r docs \"$TMPDIR\"", &["docs/a.md"]),
            ("bash -c \"sh bin/tool\"", &["bin/tool"]),
            ("eval 'f=lib/b.sh; . $f'", &["lib/b.sh"]),
            ("cat <<EOF >new.sh\n#!/bin/sh\n. lib/a.sh\nEOF\nsh new.sh", &["lib/a.sh"]),
            ("$SUDO_MAYBE_EMPTY_NOT_SET\nsudo=; $sudo . lib/a.sh", &["lib/a.sh"]),
        ] {
            assert_eq!(files(src), expect, "{src}");
        }
        // What a variable holds can be more than one folder.
        assert_eq!(files("check() { . \"hooks/$1.sh\"; }; check pre/x"), ["hooks/pre/x.sh", "hooks/y.sh"]);
    }

    #[test]
    fn what_cannot_be_named_is_any_file() {
        for src in [
            "cat \"$(dirname \"$0\")/$1\"",
            "find \"$(dirname \"$0\")\" -type f",
            "python3 src/main.py",
            "app --version-check",
            "\"$TOOL_TO_TEST\" run",
            "git -C \"$(dirname \"$0\")\" ls-files",
            "git --git-dir=\"$(dirname \"$0\")/.git\" worktree add /tmp/x",
            "git clone \"$(dirname \"$0\")/..\" /tmp/x",
            "cargo test --manifest-path \"$(dirname \"$0\")/Cargo.toml\"",
            "echo 'never closed",
        ] {
            assert!(read(src).any.is_some(), "{src}");
        }
        for src in [". lib/a.sh", "cat \"$TMPDIR/$1\"", "find /tmp/x", "curl -s http://localhost/", "x=$(mktemp -d); tar cf y.tar \"$x\"", "command -v git"] {
            let u = read(src);
            assert_eq!((u.any, u.here.any), (None, None), "{src}");
        }
    }

    #[test]
    fn the_current_folder_matters_where_it_is_one_of_the_repository() {
        let here = |src: &str| read(src).here.any.is_some();
        assert!(here("find . -type f"));
        assert!(here("make"));
        assert!(!here("cd \"$(mktemp -d)\"\nmake"));
        assert!(here("(cd /tmp/x && true)\nmake"), "a subshell does not move the script");
        assert!(here("if [ -n \"$x\" ]; then cd /tmp/x; fi\nmake"), "only one branch leaves");
        assert!(here("if true; then cd /tmp/x; else make; fi"), "the other branch starts where the first did");
        assert!(!here("if true; then cd /tmp/x; else cd /tmp/y; fi\nmake"));
        assert!(!here("setup() { cd \"$BATS_TEST_TMPDIR\"; }\n@test \"a\" {\n  make\n}"));
        assert!(here("@test \"a\" {\n  cd /tmp/x\n}\n@test \"b\" {\n  make\n}"), "each test starts anew");
        assert!(here("go_there() { cd /tmp/x; }\nbuild() { make; }\nbuild\ngo_there"));
        assert!(!here("go_there() { cd /tmp/x; }\nbuild() { make; }\ngo_there\nbuild"));
        assert!(read("cd \"$(dirname \"$0\")/..\"\nmake").any.is_some());
    }

    #[test]
    fn functions_are_known_by_what_they_do() {
        let u = read("leave() { cd \"$(mktemp -d)\"; }\nattempt() { \"$@\" || exit 1; }\nbuild() { make; }");
        assert_eq!(u.leaving.iter().collect::<Vec<_>>(), ["leave"]);
        assert_eq!(u.running.iter().collect::<Vec<_>>(), ["attempt"]);
        assert!(u.here.any.is_none() && u.funcs["build"].any.is_some() && u.funcs["leave"].any.is_none());
        assert!(!read("show() { cat \"$1/list.txt\"; }").widens);
        assert!(read("show() { cat \"$1/$2\"; }").widens);
    }
}
