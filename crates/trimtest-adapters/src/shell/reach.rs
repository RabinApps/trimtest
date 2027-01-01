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
/// Starts a path below a folder that was the current one when a variable got its name (`root=$(pwd)`), as far as is
/// known the one the script was started in.
const SAVED: char = '\u{6}';
const MARKS: [char; 6] = [OUTSIDE, HERE, CURRENT, MAYBE, GIVEN, SAVED];
/// More possible values than this count as unknown.
const MAX_VALUES: usize = 64;
/// How deep `eval`, `bash -c` and function calls are followed. What goes deeper counts as using any file.
const MAX_DEPTH: usize = 24;
/// How often scripts are read again while what is known about functions still changes.
pub const MAX_ROUNDS: usize = 8;
/// All values of one word together are no longer than this.
const MAX_TEXT: usize = 1 << 18;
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
    /// See [`Uses::ends`], for each script that has such functions.
    pub ends: BTreeMap<String, BTreeMap<String, Place>>,
    /// See [`Uses::sweeping`].
    pub sweeping: BTreeSet<String>,
    /// The scripts that define a function.
    pub defined: BTreeMap<String, Vec<String>>,
    /// The scripts that a script sources.
    pub loads: BTreeMap<String, BTreeSet<String>>,
    /// See [`Uses::running`].
    pub running: BTreeMap<String, BTreeSet<Place>>,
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

    /// The scripts that `from` names and all that those source.
    fn loaded(&self, from: &BTreeSet<String>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut next: Vec<String> = from.iter().flat_map(|p| self.matching(&p.split('/').map(String::from).collect::<Vec<_>>()).iter().cloned().collect::<Vec<_>>()).collect();
        while let Some(f) = next.pop() {
            next.extend(self.loads.get(&f).into_iter().flatten().filter(|l| !out.contains(*l)).cloned());
            out.insert(f);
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
    /// Those that it sources.
    pub loads: BTreeSet<String>,
    /// Why the script can use any file, worded to follow its name.
    pub any: Option<String>,
    /// What it does in the folder it is started in.
    pub here: Here,
    /// What it goes on with while it is in a folder of the repository for certain. `any` stays empty.
    pub there: Here,
    /// The same for each of its functions, which other scripts can call.
    pub funcs: BTreeMap<String, Here>,
    /// It starts a build, another test runner or a container.
    pub starts_tools: bool,
    /// It works on another machine.
    pub remote: bool,
    /// Where its functions leave the current folder, unless that is where they were called.
    pub ends: BTreeMap<String, Place>,
    /// Functions that call others by names worked out at run time, which can be those of the script that loads them.
    pub sweeping: BTreeSet<String>,
    /// Functions that run their arguments, and where they are when they do.
    pub running: BTreeMap<String, BTreeSet<Place>>,
    /// It calls functions by names worked out at run time while it is read, not only inside a function.
    pub sweeps: bool,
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
    let settled = |r: &Reader| r.noted == r.saved && r.runs == r.ran_before || r.steps.get() > MAX_STEPS;
    for _ in 0..MAX_ROUNDS {
        if settled(&r) {
            break;
        }
        // Now it is known where the current folder was when a variable kept it, and which functions run what they get.
        let (noted, runs) = (std::mem::take(&mut r.noted), std::mem::take(&mut r.runs));
        r = Reader::new(script, known);
        (r.saved, r.ran_before) = (noted, runs);
        r.whole(&script.cmds);
    }
    if !settled(&r) {
        r.too_deep();
    }
    r.out.running = std::mem::take(&mut r.runs);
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
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Place {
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

/// A function called while the current folder is a certain one.
type Call = (String, Place);

/// What a function does when it is called that way, without the functions of this script that it calls in turn.
struct Done {
    end: Place,
    here: Here,
    calls: BTreeSet<Call>,
}

/// An `if`, `case` or loop that is being read.
struct Branches {
    before: Place,
    /// Where the branches so far end.
    ends: Option<Place>,
    /// One of the branches always runs.
    complete: bool,
    /// Where the commands of a loop begin.
    again: Option<usize>,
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
    // A mark that text follows is the front of a name: `"$1.out"` is `*.out`.
    let rest = path.trim_start_matches(MARKS);
    let own = matches!(rest.split('/').next(), Some("" | "." | ".."));
    let front = if rest.len() < path.len() && !own { "*" } else { "" };
    for c in blur(&format!("{front}{rest}")).split('/') {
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
            // `{a,b}`, `{1..9}`, and the `{}` of `xargs` and `find`.
            '{' if close(i, '}').is_some_and(|e| e == i + 1 || b[i..e].contains(&',') || b[i..e].windows(2).any(|w| w == ['.', '.'])) => {
                out.push('*');
                i = close(i, '}').unwrap_or(i);
            }
            '[' if close(i, ']').is_some_and(|e| e > i + 1) => {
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
    v.starts_with([HERE, CURRENT, GIVEN, SAVED]) && v[1..].split('/').all(|c| matches!(c, "" | "." | "..")) || !v.is_empty() && v.split('/').all(|c| matches!(c, "." | ".."))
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
    /// Functions already read.
    called: BTreeMap<Call, Done>,
    /// Functions of this script that are called by what is being read.
    calls: BTreeSet<Call>,
    /// Where the current folder was when a variable got it as its value: from an earlier reading, and from this one.
    saved: HashMap<String, Place>,
    noted: HashMap<String, Place>,
    /// Every place the script has been in so far: `cd -` and `popd` can go back to any.
    been: Place,
    /// Where the function that is being read can return early.
    returned: Option<Place>,
    /// Functions that are being read, one in the other, each with the place it was called in.
    frames: Vec<(String, Place)>,
    /// See [`Uses::running`]: from an earlier reading, and from this one.
    ran_before: BTreeMap<String, BTreeSet<Place>>,
    runs: BTreeMap<String, BTreeSet<Place>>,
    /// How many functions that run their arguments were given one another.
    handed: usize,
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
        Reader {
            known,
            funcs: &script.funcs,
            bodies,
            tests,
            own,
            memo: RefCell::default(),
            place: Place::Start,
            called: BTreeMap::new(),
            calls: BTreeSet::new(),
            saved: HashMap::new(),
            noted: HashMap::new(),
            been: Place::Start,
            returned: None,
            frames: Vec::new(),
            ran_before: BTreeMap::new(),
            runs: BTreeMap::new(),
            handed: 0,
            modest: false,
            steps: Cell::new(0),
            out: Uses::default(),
        }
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
            } else if tests && self.defined_by(n, true).next().is_some() {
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
        let calls = std::mem::take(&mut self.calls);
        let here = std::mem::take(&mut self.out.here);
        let here = self.with_calls(here, &calls);
        let seen: HashSet<String> = self.called.keys().map(|(n, _)| n.clone()).collect();
        // Those that are called above come last: what they use was noted there. Elsewhere it says nothing about this
        // script, and only what others get when they call them is of interest.
        let (again, new): (Vec<&'a str>, Vec<&'a str>) = self.bodies.keys().copied().partition(|n| seen.contains(*n));
        for n in new.iter().chain(&again).copied() {
            let quiet = seen.contains(n).then(|| {
                let fresh = Uses { loads: self.out.loads.clone(), ..Uses::default() };
                std::mem::replace(&mut self.out, fresh)
            });
            self.place = Place::Start;
            self.function(n, 0);
            self.calls.clear();
            if let Some(out) = quiet {
                self.out = out;
            }
            let at = self.with_calls(Here::default(), &BTreeSet::from([(n.to_string(), Place::Start)]));
            self.out.funcs.insert(n.to_string(), at);
            if self.place != Place::Start {
                self.out.ends.insert(n.to_string(), self.place);
            }
            let (mut runs, mut sweeps) = (false, false);
            for b in &self.bodies[n] {
                each(b, &mut |c| {
                    let at = self.name_at(c).0;
                    sweeps |= c.words.get(at).is_some_and(|w| matches!(w.as_slice(), [Part::Var { name, .. }] if !is_argument(name)) && self.eval(w, 0).iter().any(|v| v == "*"));
                    runs |= matches!(c.words.get(at).map(Vec::as_slice), Some([Part::Var { name, .. }]) if is_argument(name)) || c.words.get(at).and_then(literal).as_deref() == Some("eval");
                });
            }
            if sweeps {
                self.out.sweeping.insert(n.to_string());
            }
            if runs {
                self.runs.entry(n.to_string()).or_insert_with(|| BTreeSet::from([Place::Start]));
            }
        }
        self.out.here = here;
        self.place = place;
    }

    /// `here` with all that the functions in `calls` add to it.
    fn with_calls(&self, mut here: Here, calls: &BTreeSet<Call>) -> Here {
        let (mut next, mut seen) = (calls.iter().collect::<Vec<_>>(), BTreeSet::new());
        while let Some(c) = next.pop() {
            let Some(done) = self.called.get(c).filter(|_| seen.insert(c)) else { continue };
            self.steps.set(self.steps.get() + 8 + done.calls.len());
            if self.steps.get() > MAX_STEPS {
                break;
            }
            here.any = here.any.or_else(|| done.here.any.clone());
            here.scripts.extend(done.here.scripts.iter().cloned());
            here.funcs.extend(done.here.funcs.iter().cloned());
            next.extend(&done.calls);
        }
        here
    }

    fn any(&mut self, why: impl Into<String>) {
        if self.out.any.is_none() {
            self.out.any = Some(why.into());
        }
    }

    /// It goes on with something that can use any file below the current folder.
    fn goes_on(&mut self, with: impl Fn(&mut Here)) {
        match self.place {
            Place::Start => with(&mut self.out.here),
            Place::Repository => with(&mut self.out.there),
            Place::Given => self.out.widens = true,
            Place::Outside => {}
        }
    }

    /// Any file below the current folder can be used here.
    fn current(&mut self, why: impl Into<String>) {
        match self.place {
            Place::Repository => self.any(why),
            Place::Given => self.out.widens = true,
            Place::Start => self.at_start(why),
            Place::Outside => {}
        }
    }

    /// Any file below the folder the script was started in can be used.
    fn at_start(&mut self, why: impl Into<String>) {
        if self.out.here.any.is_none() {
            self.out.here.any = Some(why.into());
        }
    }

    /// Any file below where `value` starts can be used.
    fn below(&mut self, value: &str, why: impl Into<String>) {
        match value.chars().next() {
            Some(HERE | MAYBE) => self.any(why),
            Some(GIVEN) => self.out.widens = true,
            Some(SAVED) => self.at_start(why),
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
            let then = match self.saved.get(name) {
                Some(Place::Repository) => HERE,
                Some(Place::Outside) => OUTSIDE,
                Some(Place::Given) => GIVEN,
                Some(Place::Start) | None => SAVED,
            };
            let out = limited(out.into_iter().map(|v| if v.starts_with(CURRENT) { v.replacen(CURRENT, &then.to_string(), 1) } else { v }).collect());
            self.memo.borrow_mut().insert(name.to_string(), out.clone());
            return out;
        }
        match self.known.vars.get(name) {
            // An argument of some other script: where that was handed over, nothing showed that it is used here.
            Some(v) if name != "HOME" && !self.unset_value(name).starts_with([HERE, CURRENT, SAVED]) => {
                v.iter().map(|v| v.replace(GIVEN, &MAYBE.to_string()).replace(SAVED, &HERE.to_string())).collect()
            }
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
            "PWD" => CURRENT.to_string(),
            "OLDPWD" => SAVED.to_string(),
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
                        let how = other.as_ref().and_then(literal);
                        let all: BTreeSet<String> = v.iter().flat_map(|v| cut(v, how.as_deref())).collect();
                        v = all.into_iter().collect();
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
            let size = out.iter().map(String::len).sum::<usize>();
            self.steps.set(self.steps.get() + size / 64);
            if size > MAX_TEXT {
                self.steps.set(MAX_STEPS + 1);
                return vec![MAYBE.to_string()];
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
        [HERE, SAVED, CURRENT, MAYBE, GIVEN, OUTSIDE].iter().find(|m| starts.contains(m)).map_or("*".to_string(), |m| m.to_string())
    }

    // ---- commands

    fn commands(&mut self, cmds: &[Cmd], depth: usize) {
        if self.steps.get() > MAX_STEPS {
            return;
        }
        let mut open: Vec<Branches> = Vec::new();
        let mut i = 0;
        while let Some(c) = cmds.get(i) {
            i += 1;
            match c.flow {
                Some(Flow::Open) => open.push(Branches { before: self.place, ends: None, complete: false, again: None }),
                Some(Flow::Loop) => open.push(Branches { before: self.place, ends: None, complete: false, again: Some(i) }),
                Some(Flow::Next { last }) => {
                    if let Some(b) = open.last_mut() {
                        b.ends = Some(b.ends.map_or(self.place, |e| e.or(self.place)));
                        b.complete |= last;
                        self.place = b.before;
                    }
                }
                Some(Flow::Close) => {
                    let (start, before) = open.last().map_or((None, self.place), |b| (b.again, b.before));
                    self.meet(open.pop());
                    // The next round starts where this one ended.
                    if let Some(start) = start.filter(|_| self.place != before && self.steps.get() <= MAX_STEPS) {
                        open.push(Branches { before: self.place, ends: None, complete: false, again: Some(start) });
                        i = start;
                    }
                }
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
        self.goes_on(|h| {
            h.funcs.insert(name.to_string());
        });
        if self.known.sweeping.contains(name) {
            self.dispatch("*", depth);
        }
        // The one that this script loads, or else any of them.
        if self.known.ends.values().any(|l| l.contains_key(name)) {
            let mut by: Vec<String> = self.defined_by(name, true).collect();
            if by.is_empty() {
                by = self.defined_by(name, false).collect();
            }
            let ends = by.iter().map(|f| self.known.ends.get(f).and_then(|l| l.get(name)).copied().unwrap_or(self.place));
            self.place = ends.reduce(Place::or).unwrap_or(self.place);
        }
    }

    /// The scripts that define the function `name`; `loaded`: only those that this script sources.
    fn defined_by(&self, name: &str, loaded: bool) -> impl Iterator<Item = String> {
        let all = self.known.defined.get(name).cloned().unwrap_or_default();
        let by = if loaded && !all.is_empty() { self.known.loaded(&self.out.loads) } else { BTreeSet::new() };
        all.into_iter().filter(move |f| !loaded || by.contains(f))
    }

    /// The function that is being read runs what it was given, in one of these places.
    fn runs_given(&mut self, at: &BTreeSet<Place>) {
        if let Some((f, Place::Start)) = self.frames.last() {
            self.runs.entry(f.clone()).or_default().extend(at);
        }
    }

    /// Call every function whose name can be `name`: `"cmd_$1"`, or `"$t"` after `compgen -A function`.
    fn dispatch(&mut self, name: &str, depth: usize) {
        let pattern = name.replace(MARKS, "*");
        let named = pattern.chars().any(|c| c.is_alphanumeric());
        // What a function is given to run is looked at where it is called.
        if !named && !self.frames.is_empty() && name.starts_with(GIVEN) {
            return self.runs_given(&BTreeSet::from([self.place]));
        }
        self.out.sweeps |= !named && self.frames.is_empty();
        let mut called: BTreeSet<String> = self.funcs.iter().filter(|f| component(&pattern, f)).cloned().collect();
        if named {
            called.extend(self.known.funcs.iter().filter(|f| component(&pattern, f)).cloned());
        }
        let (before, mut end) = (self.place, self.place);
        for f in called {
            self.place = before;
            self.call(&f, depth);
            end = end.or(self.place);
        }
        self.place = end;
    }

    /// Call a function of this script.
    fn function(&mut self, name: &str, depth: usize) {
        let Some(bodies) = self.bodies.get(name).cloned() else { return };
        let key = (name.to_string(), self.place);
        self.calls.insert(key.clone());
        if let Some(done) = self.called.get(&key) {
            self.place = done.end;
            return;
        }
        if depth > MAX_DEPTH {
            return self.too_deep();
        }
        self.frames.push(key.clone());
        let (calls, here) = (std::mem::take(&mut self.calls), std::mem::take(&mut self.out.here));
        // A function that calls itself ends where it began.
        self.called.insert(key.clone(), Done { end: self.place, here: Here::default(), calls: BTreeSet::new() });
        let returned = self.returned.take();
        let (start, mut end) = (self.place, None::<Place>);
        for b in bodies {
            self.place = start;
            self.commands(b, depth + 1);
            end = Some(end.map_or(self.place, |e| e.or(self.place)));
        }
        self.frames.pop();
        let early = std::mem::replace(&mut self.returned, returned);
        self.place = end.into_iter().chain(early).reduce(Place::or).unwrap_or(start);
        let (calls, here) = (std::mem::replace(&mut self.calls, calls), std::mem::replace(&mut self.out.here, here));
        self.called.insert(key, Done { end: self.place, here, calls });
    }

    fn too_deep(&mut self) {
        self.any("which is nested too deep to follow");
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
            let values: Vec<String> = items.into_iter().flat_map(|w| self.eval(w, 0)).collect();
            if values.iter().any(|v| v.starts_with(CURRENT)) {
                let at = self.noted.get(name).map_or(self.place, |p| p.or(self.place));
                self.noted.insert(name.clone(), at);
            }
            for v in values {
                self.mention(&v, How::Name, false);
            }
        }
        // Text that is written to a file can be a script that runs later.
        let printed = c.words.first().and_then(literal).is_some_and(|n| PRINTERS.contains(&n.as_str())) && c.writes;
        for w in c.inputs.iter().chain(c.words.iter().filter(|_| printed)) {
            for v in self.eval(w, 0) {
                self.mention(&v, if v.contains('\n') || printed { How::Run } else { How::Read }, true);
                if !printed {
                    self.computed(&v);
                }
                let text = v.trim_start();
                if text.lines().next().is_some_and(super::find::is_shell_line) {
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
        let mut args: Vec<Word> = c.words[at + 1..].to_vec();
        if let Some(mark) = placeholder(&c.words[..at]) {
            args.iter_mut().flatten().for_each(|p| {
                if let Part::Text(t) = p {
                    *t = t.replace(&mark, "*");
                }
            });
        }
        if source {
            self.sourced(name_word, &names, matches!(c.words.first().and_then(literal).as_deref(), Some("load" | "bats_load_library")));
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
            if matches!(t.as_str(), "." | "source" | "load" | "bats_load_library" | "Include") && at + 1 < c.words.len() {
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
                // A library for `bats_load_library` is a folder with this file.
                ends.push(comps.iter().cloned().chain(["load.bash".to_string()]).collect());
            }
            let missing = found.is_empty() && ends.iter().all(|c| self.known.matching(c).is_empty());
            for c in &ends {
                self.out.paths.insert(c.join("/"));
                self.out.scripts.insert(c.join("/"));
                self.out.loads.insert(c.join("/"));
                self.goes_on(|h| {
                    h.scripts.insert(c.join("/"));
                });
            }
            if let Some(f) = found.iter().find(|f| self.known.programs.contains(*f)) {
                self.any(format!("which sources {f}"));
            }
            if found.iter().any(|f| self.known.sweeping.contains(f)) {
                self.dispatch("*", 0);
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
        if name.is_empty() && !args.is_empty() {
            if depth >= MAX_DEPTH {
                return self.too_deep();
            }
            return self.command(&Cmd { words: args.to_vec(), ..Cmd::default() }, depth + 1);
        }
        // A command kept in one string: `CLI="node cli.js"; $CLI x`.
        if name.trim().contains(char::is_whitespace) {
            self.script(name, depth);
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
            // These build the project they lie in.
            if let Some(tool) = comps.last().filter(|c| matches!(c.as_str(), "gradlew" | "mvnw" | "configure")) {
                self.out.starts_tools = true;
                self.below(if name.contains(MARKS) { name } else { "./" }, format!("which runs {tool}"));
            }
            return self.arguments("", args);
        }
        if name.contains('*') || name.starts_with(MARKS) {
            self.dispatch(name, depth);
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
            let before = self.place;
            self.call(name, depth);
            if self.place == Place::Given && before != Place::Given {
                // It goes to a folder that it is given here.
                let to: Vec<String> = args.iter().flat_map(|w| self.eval(w, 0)).collect();
                self.place = before;
                self.place = to.iter().map(|t| self.place_of(t)).reduce(Place::or).unwrap_or(Place::Given);
            }
            // `command name` and the like, or a function that is not loaded here: then it is the program.
            let wrapped = c.words.first().and_then(literal).is_some_and(|f| f != name && !matches!(f.as_str(), "run" | "assert" | "refute" | "bats_pipe"));
            if own && !wrapped || self.known.matching(&[name.to_string()]).is_empty() && !is_system(name) {
                return;
            }
        }
        if name == "autoload" {
            for w in args.iter().filter(|w| !literal(w).is_some_and(|t| t.starts_with(['-', '+']))) {
                let names = self.eval(w, 0);
                self.sourced(w, &names, true);
            }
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
            "popd" => self.place = self.been,
            // With an error the caller is not expected to go on.
            "return" if !self.frames.is_empty() && args.first().and_then(literal).is_none_or(|t| t == "0") => {
                self.returned = Some(self.returned.map_or(self.place, |p| p.or(self.place)));
            }
            "eval" | "trap" => {
                let code = if name == "trap" { args.len().min(1) } else { args.len() };
                let text = args[..code].iter().flat_map(|w| self.eval(w, 0)).collect::<Vec<_>>();
                let place = self.place;
                text.iter().for_each(|t| self.script(t, depth));
                if name == "trap" {
                    self.place = place;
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
        if found.iter().any(|f| self.known.shell.contains(f)) {
            self.goes_on(|h| {
                h.scripts.insert(comps.join("/"));
            });
        }
        if let Some(p) = found.iter().find(|f| self.known.programs.contains(*f)) {
            self.any(format!("which runs {p}"));
        }
    }

    /// A build or test tool works on the project in the current folder, or on the one it is given.
    fn tool(&mut self, name: &str, args: &[Word]) {
        if matches!(args.first().and_then(literal).as_deref(), Some("version" | "--version" | "-version" | "-V" | "--help" | "help")) {
            return;
        }
        let given = args.iter().flat_map(|w| self.eval(w, 0)).any(|v| v.contains([HERE, MAYBE, GIVEN]));
        if given {
            self.any(format!("which runs {name} on the repository"));
        } else if args.iter().flat_map(|w| self.eval(w, 0)).any(|v| v.contains(SAVED)) {
            self.at_start(format!("which runs {name} on the folder it is started in"));
        } else {
            self.current(format!("which runs {name}"));
        }
    }

    fn go(&mut self, args: &[Word]) {
        let to: Vec<String> = args.iter().filter(|w| !literal(w).is_some_and(|t| t.starts_with('-') && t.len() > 1)).flat_map(|w| self.eval(w, 0)).collect();
        let places: Vec<Place> = to.iter().map(|t| self.place_of(t)).collect();
        // Without an argument: the home folder.
        self.place = [Place::Repository, Place::Start, Place::Given].into_iter().find(|p| places.contains(p)).unwrap_or(Place::Outside);
        self.been = self.been.or(self.place);
    }

    /// The current folder after `cd to`.
    fn place_of(&self, to: &str) -> Place {
        if is_outside(to) {
            Place::Outside
        } else if to.starts_with([HERE, MAYBE]) {
            Place::Repository
        } else if to == "-" || to.starts_with(SAVED) {
            self.been
        } else if to.starts_with(['*', GIVEN]) || to.is_empty() {
            Place::Given
        } else {
            self.place
        }
    }

    /// The commands whose existence is asked for. What is found can be run later through a variable.
    fn lookup(&mut self, args: &[Word]) {
        for v in args.iter().flat_map(|w| self.eval(w, 0)).collect::<Vec<_>>() {
            let name = v.as_str();
            if name.is_empty() || name.starts_with('-') || is_outside(name) || BUILDERS.contains(&name) {
                continue;
            }
            self.mention(name, How::Run, false);
            if self.funcs.contains(name) {
                continue;
            }
            if self.known.declared.contains(name) && !is_system(name) && !self.known.by_name.contains_key(name) {
                self.any(format!("which looks for {name}"));
            }
        }
    }

    /// Shell code in a string.
    fn script(&mut self, text: &str, depth: usize) {
        if depth >= MAX_DEPTH {
            return self.too_deep();
        }
        self.steps.set(self.steps.get() + 50 + text.len() / 8);
        // Where its paths start is lost in the text, so they are noted here.
        for t in text.split(|c: char| c.is_whitespace() || "\"';()=".contains(c)).filter(|t| t.contains('/') && t.contains([HERE, CURRENT, SAVED])) {
            if known_end(t).is_empty() && blur(t).ends_with('*') {
                self.below(t, "which uses a file whose path is computed");
            }
        }
        let inner = lex::parse(&text.replace(OUTSIDE, "/tmp/x").replace([HERE, MAYBE], "$BATS_TEST_DIRNAME").replace(CURRENT, "$PWD").replace(SAVED, "$OLDPWD"));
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
                if t.contains(char::is_whitespace) {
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
                for t in texts {
                    // `check() { sh -c "$1"; }` runs what it is given.
                    if t.contains(GIVEN) {
                        self.runs_given(&BTreeSet::from([place]));
                    }
                    self.script(&t, depth);
                    if t.contains(GIVEN) {
                        self.runs_given(&BTreeSet::from([self.place]));
                    }
                    self.place = place;
                }
                return self.arguments("", &args[(k + 2).min(args.len())..]);
            }
            // `-euo pipefail`: the last letter takes the next word.
            let option = t.starts_with(['-', '+']) && !t.starts_with("--") && t.ends_with(['o', 'O']);
            if option || matches!(t.as_str(), "--rcfile" | "--init-file") {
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
        } else if value.starts_with([HERE, '.']) || comps.len() > 1 {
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
        if text.contains(SAVED) {
            self.at_start("which runs code on the folder it is started in");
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
        // `git hello` is the command `git-hello`.
        let own = [format!("git-{sub}")];
        let found = self.known.matching(&own);
        if !sub.is_empty() && !found.is_empty() {
            self.ran(&own, &found);
        }
        if sub == "clone" {
            let from: Vec<String> = args[k + 1..].iter().flat_map(|w| self.eval(w, 0)).map(|v| v.trim_start_matches("file://").to_string()).filter(|v| is_folder(v) || v.starts_with(MAYBE)).collect();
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
        let pattern = words.iter().zip(words.iter().skip(1)).any(|(a, b)| matches!(a.as_str(), "-name" | "-path") && !known_end(b).is_empty());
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
        // The last argument is where the files go, but for `-t folder`.
        let into = args.iter().position(|w| literal(w).is_some_and(|t| t.starts_with("--target-directory") || t.starts_with('-') && !t.starts_with("--") && t.ends_with('t')));
        if let Some(i) = into.filter(|_| matches!(name, "cp" | "mv" | "ln")) {
            let takes = args.get(i).and_then(literal).is_some_and(|t| !t.contains('='));
            paths.retain(|w| !takes || !args.get(i + 1).is_some_and(|a| std::ptr::eq(a, *w)));
        } else if matches!(name, "cp" | "mv" | "ln" | "rsync" | "scp") && paths.len() > 1 {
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
        let runs = match self.bodies.contains_key(name) {
            true => self.runs.get(name).or_else(|| self.ran_before.get(name)),
            false => self.known.running.get(name),
        };
        let runs = runs.cloned().unwrap_or_default();
        let running = !runs.is_empty();
        if running {
            self.handed_over(&runs, args);
        }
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
                if v == "*" && matches!(w.as_slice(), [Part::Text(_)]) && name != "expr" {
                    self.below("./*", "which uses a file whose path is computed");
                }
                self.computed(&v);
            }
        }
    }

    /// A function runs its arguments: `ok ./build.sh`, `in_folder "$ROOT" make`. Which of them is the command is not
    /// known, so every one that can be is read as one.
    fn handed_over(&mut self, at: &BTreeSet<Place>, args: &[Word]) {
        let values: Vec<Vec<String>> = args.iter().map(|w| self.eval(w, 0)).collect();
        let to = values.iter().flatten().filter(|v| !v.is_empty() && !v.starts_with('*')).map(|v| self.place_of(v)).reduce(Place::or);
        let places: BTreeSet<Place> = at
            .iter()
            .filter_map(|p| match p {
                Place::Start => Some(self.place),
                Place::Given => to,
                p => Some(*p),
            })
            .filter(|p| *p != Place::Outside)
            .collect();
        if values.iter().flatten().any(|v| v.starts_with(GIVEN)) {
            self.runs_given(at);
        }
        if places.is_empty() {
            return;
        }
        if self.handed > 3 {
            return self.too_deep();
        }
        self.handed += 1;
        let before = self.place;
        for (i, values) in values.iter().enumerate() {
            let command = values.iter().any(|v| {
                let v = v.as_str();
                BUILDERS.contains(&v)
                    || SHELLS.contains(&v)
                    || INTERPRETERS.contains(&v)
                    || TREES.contains(&v)
                    || v == "git"
                    || self.funcs.contains(v)
                    || self.known.funcs.contains(v)
                    || !is_outside(v) && !v.contains(char::is_whitespace) && self.known.matching(&known_end(v)).iter().any(|f| self.known.shell.contains(f))
            });
            for p in &places {
                self.place = *p;
                // `run_test "it works" "make all"`: text for `eval` or `sh -c`.
                for v in values.iter().filter(|v| v.trim().contains(|c: char| c.is_whitespace() || "()`;&|<>".contains(c))) {
                    self.script(v, 1);
                    self.place = *p;
                }
                if !command {
                    continue;
                }
                self.steps.set(self.steps.get() + 50);
                self.command(&Cmd { words: args[i..].to_vec(), ..Cmd::default() }, 1);
            }
        }
        self.place = before;
        self.handed -= 1;
    }

    /// `"$ROOT/$x"`: the name of the file is not in this word.
    fn computed(&mut self, v: &str) {
        let path = v.contains('/') || v.starts_with([HERE, CURRENT, SAVED]) && v.len() > 1;
        if path && !v.contains(char::is_whitespace) && !is_outside(v) && known_end(v).is_empty() && blur(v).ends_with('*') {
            self.below(v, "which uses a file whose path is computed");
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
                if comps[0].contains('*') || e.is_empty() || !e.starts_with(|c: char| c.is_ascii_alphabetic()) || e.len() > 8 || t.starts_with('.') && t.matches('.').count() == 1 {
                    continue;
                }
            }
            // `*s` and the like come from text around a variable.
            if bare && letters < 2 && !(comps[0].starts_with("*.") && letters == 1) {
                continue;
            }
            if bare && matches!(t.as_str(), "run" | "test" | "load" | "install" | "setup") && (how == How::Name || found.is_empty()) {
                continue;
            }
            self.out.paths.insert(comps.join("/"));
            // `"$name.py"` is still a part of a name.
            if how == How::Run && !(bare && comps[0].contains('*')) {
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

/// What `xargs -I%` and the like replace with each line of their input.
fn placeholder(words: &[Word]) -> Option<String> {
    let text = |i: usize| words.get(i).and_then(literal).unwrap_or_default();
    let at = (0..words.len()).find(|i| text(*i) == "xargs")?;
    (at + 1..words.len())
        .find_map(|i| match text(i).strip_prefix("-I") {
            Some("") => Some(text(i + 1)),
            Some(mark) => Some(mark.to_string()),
            None => None,
        })
        .filter(|m| !m.is_empty())
}

/// What `${x%.in}`, `${x/a/b}` and the like make of the value `v`. `how` is what stands after the name, when that is
/// plain text. A `*` in the value stands for text that can hold what is looked for.
fn cut(v: &str, how: Option<&str>) -> Vec<String> {
    let mark = v.chars().next().filter(|c| MARKS.contains(c)).map(String::from).unwrap_or_default();
    let body = &v[mark.len()..];
    let whole = || v.to_string();
    if body.split('/').all(|c| matches!(c, "" | "." | ".." | "*")) || v.starts_with([OUTSIDE, MAYBE, GIVEN]) {
        // `${x/in/out}` of something unknown has an `out` in it.
        let with = how.and_then(|h| h.strip_prefix('/')).map(|h| h.trim_start_matches('/').replace("\\/", "\u{7}")).and_then(|h| h.split_once('/').map(|(_, w)| w.replace('\u{7}', "/")));
        let named = with.filter(|w| w.chars().filter(|c| c.is_alphanumeric()).count() > 1 && !w.contains(['&', '\\', '*'])).filter(|_| !v.starts_with(OUTSIDE));
        return [if mark.is_empty() { "*".to_string() } else { mark }].into_iter().chain(named.map(|w| format!("*{w}*"))).collect();
    }
    let unknown = || match v.chars().next() {
        Some(HERE | SAVED | CURRENT) => vec![mark.clone(), format!("{mark}*")],
        _ if body.contains('/') => vec![format!("{CURRENT}*")],
        _ => vec!["*".to_string()],
    };
    let Some(how) = how else { return unknown() };
    let plain = |p: &str| !p.is_empty() && !p.contains(['*', '?', '[', '\\', '(']);
    // Can `p` begin or end inside what a `*` stands for?
    let across = |p: &str| {
        let parts: Vec<&str> = body.split('*').collect();
        let splits = || p.char_indices().skip(1).map(|(i, _)| p.split_at(i));
        parts.len() > 1
            && splits().any(|(a, b)| {
                parts[1..].iter().any(|t| t.starts_with(b) || b.starts_with(t) && !t.is_empty()) || parts[..parts.len() - 1].iter().any(|t| t.ends_with(a) || a.ends_with(t) && !t.is_empty())
            })
    };
    // zsh: `${x:A:h}`.
    if let Some(steps) = how.strip_prefix(':').filter(|s| s.split(':').all(|m| matches!(m, "a" | "A" | "P" | "h" | "t" | "r"))) {
        return steps.split(':').fold(vec![whole()], |all, m| match m {
            "h" => all.iter().flat_map(|v| cut(v, Some("%/*"))).collect(),
            "t" => all.iter().flat_map(|v| cut(v, Some("##*/"))).collect(),
            "r" => all.iter().flat_map(|v| cut(v, Some("%.*"))).collect(),
            _ => all,
        });
    }
    if how == "%/*" {
        let Some((folder, name)) = body.rsplit_once('/') else { return vec![whole()] };
        let mut out = vec![format!("{mark}{folder}")];
        if name.contains('*') {
            out.push(whole());
        }
        return out;
    }
    if how == "##*/" {
        return vec![file_name(body).to_string()];
    }
    if how == "%.*" {
        let at = body.len() - file_name(body).len();
        return match body[at..].rfind('.') {
            Some(i) if i > 0 => vec![format!("{mark}{}", &body[..at + i])],
            _ if body.contains('*') => vec![whole()],
            _ => unknown(),
        };
    }
    if let Some(p) = how.strip_prefix("%%").or_else(|| how.strip_prefix('%')).filter(|p| plain(p)) {
        return match body.strip_suffix(p) {
            Some(b) => vec![format!("{mark}{b}")],
            None if body.ends_with('*') || !across(p) => vec![whole()],
            None => unknown(),
        };
    }
    if let Some(p) = how.strip_prefix("##").or_else(|| how.strip_prefix('#')).filter(|p| plain(p) && mark.is_empty() && !body.starts_with('*')) {
        return match body.strip_prefix(p) {
            Some(b) => vec![b.to_string()],
            None if !across(p) => vec![whole()],
            None => unknown(),
        };
    }
    // `\/` is a slash in the pattern.
    let how = how.replace("\\/", "\u{7}");
    if let Some(rest) = how.strip_prefix('/') {
        let (all, rest) = rest.strip_prefix('/').map_or((false, rest), |r| (true, r));
        let (p, with) = rest.split_once('/').unwrap_or((rest, ""));
        let (p, with) = (&*p.replace('\u{7}', "/"), &*with.replace('\u{7}', "/"));
        if plain(p) && !p.starts_with(['#', '%']) && !with.contains(['&', '\\']) && !across(p) {
            let new = if all { body.replace(p, with) } else { body.replacen(p, with, 1) };
            let mut out = vec![format!("{mark}{new}")];
            // It can stand earlier in the path, where it is not seen.
            if !mark.is_empty() || body.contains('*') {
                out.push(whole());
            }
            return out;
        }
    }
    unknown()
}

/// Where a value starts when there are too many to list.
fn mark_of(values: &[String]) -> String {
    [HERE, MAYBE, SAVED, CURRENT, GIVEN]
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
    if before.ends_with("file://") || before.ends_with(|c: char| c.is_whitespace() || "=:\"',(".contains(c)) {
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
        assert_eq!(u.ends.iter().collect::<Vec<_>>(), [(&"leave".to_string(), &Place::Outside)]);
        assert_eq!(u.running.keys().collect::<Vec<_>>(), ["attempt"]);
        assert!(u.here.any.is_none() && u.funcs["build"].any.is_some() && u.funcs["leave"].any.is_none());
        assert!(!read("show() { cat \"$1/list.txt\"; }").widens);
        assert!(read("show() { cat \"$1/$2\"; }").widens);
    }
}
