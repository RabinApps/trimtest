//! What a Meson build file builds and tests, worked out without running Meson.
//!
//! The file is interpreted with incomplete knowledge: options, the compiler and the machine are unknown, so an `if`
//! that asks about them runs every branch and what they set is joined. The result covers every configuration: a test
//! has the sources it has in any of them. A source list that cannot be worked out makes its target `unknown`, never
//! shorter.
use super::parse::{parse, Args, Expr, Op, Stmt};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::rc::Rc;
use trimtest_core::adapter::{join, normalize, parent};

/// A value. `Alt` is one of several, `Maybe` (only inside a list) an element that some configurations have.
#[derive(Clone, Debug, PartialEq)]
enum V {
    Unknown,
    /// A value that names no project file whatever it is: a compiler, a dependency's version, a machine.
    Object(&'static str),
    Str(Rc<str>),
    Int(i64),
    Bool(bool),
    List(Rc<Vec<V>>),
    Dict(Rc<Vec<(Rc<str>, V)>>),
    /// A file of the source tree, relative to the repository.
    File(Rc<str>),
    /// An include directory, relative to the repository.
    Dir(Rc<str>),
    /// Index into [`Eval::nodes`].
    Node(usize),
    Alt(Rc<Vec<V>>),
    Maybe(Rc<V>),
}

/// Something built: a program, a library, a dependency, a generated file.
#[derive(Clone, Debug, Default)]
pub struct Node {
    /// Source tree files it is made from, relative to the repository.
    pub files: BTreeSet<String>,
    /// Files listed directly as its sources, in order.
    pub own: Vec<String>,
    pub links: BTreeSet<usize>,
    /// Part of what it is made from could not be worked out.
    pub unknown: bool,
}

/// The node of everything that comes from outside the project.
const EXTERNAL: usize = 0;

/// How a test starts.
#[derive(Clone, Debug, PartialEq)]
pub enum Program {
    /// A program the project builds.
    Built(usize),
    /// A file of the source tree.
    Script(String),
    /// An installed program, or one that could not be worked out.
    Other,
}

#[derive(Clone, Debug)]
pub struct Test {
    /// `None`: computed, so not known.
    pub name: Option<String>,
    pub program: Program,
    /// The node of the whole test: program, arguments and `depends`.
    pub node: usize,
    /// Files named by its arguments, in order.
    pub args: Vec<String>,
    /// The build file that declares it.
    pub declared_in: String,
}

/// Everything read from a project's build files.
#[derive(Default)]
pub struct Model {
    pub project: Option<String>,
    pub nodes: Vec<Node>,
    pub tests: Vec<Test>,
    /// Every include directory any target uses, relative to the repository.
    pub include_dirs: BTreeSet<String>,
    /// Some include directories are not in the list.
    pub unknown_includes: bool,
    /// Files read while configuring, or included by the compiler command line: they can reach any target.
    pub configure_inputs: BTreeSet<String>,
    /// Why the build files could not be read to the end.
    pub unreadable: Option<String>,
}

impl Model {
    /// Every source file below a node, and whether some are unknown.
    pub fn closure(&self, node: usize) -> (BTreeSet<String>, bool) {
        let (mut files, mut unknown) = (BTreeSet::new(), false);
        let (mut seen, mut queue) = (BTreeSet::from([node]), vec![node]);
        while let Some(n) = queue.pop() {
            let n = &self.nodes[n];
            files.extend(n.files.iter().cloned());
            unknown |= n.unknown;
            queue.extend(n.links.iter().copied().filter(|l| seen.insert(*l)));
        }
        (files, unknown)
    }
}

/// How far a block ran.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    Break,
    Continue,
    /// `subdir_done()`
    Done,
}

/// How strings are read when a value becomes part of a node.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Strings {
    /// Each is a source file.
    Files,
    /// Each may be a file's name, or anything else.
    Words,
}

/// Marks a string that is a path from the repository root (`meson.current_source_dir()`), and one into the build
/// directory.
const SRC: &str = "\u{1}src/";
const BUILD: &str = "\u{1}build/";

/// More evaluation than any project needs.
const MAX_STEPS: usize = 3_000_000;
/// Values kept apart in an `Alt` before it becomes unknown.
const MAX_ALT: usize = 24;
/// Elements in one value, also those of the lists inside it. systemd has one of 32,000; a list added to itself doubles each time.
const MAX_ITEMS: usize = 200_000;
/// Bytes in a string put together from others.
const MAX_TEXT: usize = 64 * 1024;
/// Comparisons to join two values, or to add two dictionaries.
const MAX_COMPARED: usize = 20_000_000;

struct Eval<'a> {
    /// Absolute path of the repository.
    repo: &'a Path,
    /// Project root, relative to the repository.
    root: String,
    /// Directory of the build file being run.
    dir: String,
    vars: HashMap<Rc<str>, V>,
    /// For each branch being run speculatively: what each variable it wrote held before.
    journal: Vec<HashMap<Rc<str>, Option<V>>>,
    /// Variables as they were where a speculative branch left a loop or a file.
    escaped: Vec<HashMap<Rc<str>, Option<V>>>,
    overrides: HashMap<String, V>,
    model: Model,
    steps: usize,
    /// Directories being run, against a build file that enters itself.
    entered: Vec<String>,
}

type Kw = BTreeMap<String, V>;

fn str_v(s: impl AsRef<str>) -> V {
    V::Str(Rc::from(s.as_ref()))
}

fn list(items: Vec<V>) -> V {
    V::List(Rc::new(items))
}

/// A string put together from others, unknown when it is longer than any name or path.
fn text_v(s: impl AsRef<str>) -> V {
    if s.as_ref().len() > MAX_TEXT {
        V::Unknown
    } else {
        str_v(s)
    }
}

/// How many elements `v` holds at any depth. Counting stops soon after `MAX_ITEMS`.
fn weight(v: &V) -> usize {
    fn add(v: &V, n: &mut usize) {
        *n += 1;
        let mut below = |items: &mut dyn Iterator<Item = &V>| {
            for i in items {
                if *n > MAX_ITEMS {
                    return;
                }
                add(i, n);
            }
        };
        match v {
            V::List(items) | V::Alt(items) => below(&mut items.iter()),
            V::Dict(items) => below(&mut items.iter().map(|(_, v)| v)),
            V::Maybe(v) => add(v, n),
            _ => {}
        }
    }
    let mut n = 0;
    add(v, &mut n);
    n
}

/// The value when a branch gave `a` and another gave `b`. Lists keep what they share and mark the rest as optional,
/// so a list built through many `if`s grows with their number, not with their combinations.
fn join_values(a: &V, b: &V) -> V {
    if a == b {
        return a.clone();
    }
    match (a, b) {
        (V::Unknown, _) | (_, V::Unknown) => V::Unknown,
        (V::List(x), V::List(y)) => {
            let same = x.iter().zip(y.iter()).take_while(|(p, q)| p == q).count();
            if (x.len() - same + y.len() - same).pow(2) > MAX_COMPARED {
                return V::Unknown;
            }
            let mut out: Vec<V> = x[..same].to_vec();
            for v in x[same..].iter().chain(&y[same..]) {
                let v = match v {
                    V::Maybe(_) => v.clone(),
                    v => V::Maybe(Rc::new(v.clone())),
                };
                if !out[same..].contains(&v) {
                    out.push(v);
                }
            }
            list(out)
        }
        (V::Dict(x), V::Dict(y)) if x.len().max(y.len()).pow(2) > MAX_COMPARED => V::Unknown,
        (V::Dict(x), V::Dict(y)) => {
            let mut out: Vec<(Rc<str>, V)> = x.to_vec();
            for (k, v) in y.iter() {
                match out.iter_mut().find(|(n, _)| n == k) {
                    Some((_, old)) => *old = join_values(old, v),
                    None => out.push((k.clone(), V::Maybe(Rc::new(v.clone())))),
                }
            }
            for (k, v) in out.iter_mut() {
                if !y.iter().any(|(n, _)| n == k) && !matches!(v, V::Maybe(_)) {
                    *v = V::Maybe(Rc::new(v.clone()));
                }
            }
            V::Dict(Rc::new(out))
        }
        _ => {
            let mut out: Vec<V> = Vec::new();
            for v in [a, b] {
                let items: &[V] = if let V::Alt(items) = v { items } else { std::slice::from_ref(v) };
                for i in items {
                    if !out.contains(i) {
                        out.push(i.clone());
                    }
                }
            }
            if out.len() > MAX_ALT {
                return V::Unknown;
            }
            V::Alt(Rc::new(out))
        }
    }
}

/// `f` over each value `v` may be.
fn each(v: &V, f: &mut dyn FnMut(&V) -> V) -> V {
    match v {
        V::Alt(items) => items.iter().map(&mut *f).reduce(|a, b| join_values(&a, &b)).unwrap_or(V::Unknown),
        V::Maybe(v) => each(v, f),
        v => f(v),
    }
}

/// Is it certainly true or false?
fn truth(v: &V) -> Option<bool> {
    match v {
        V::Bool(b) => Some(*b),
        V::Alt(items) => {
            let first = truth(items.first()?)?;
            items.iter().all(|i| truth(i) == Some(first)).then_some(first)
        }
        _ => None,
    }
}

fn as_str(v: &V) -> Option<&str> {
    match v {
        V::Str(s) => Some(s),
        _ => None,
    }
}

/// Text of a value inside a formatted string.
fn text(v: &V) -> Option<String> {
    match v {
        V::Str(s) => Some(s.to_string()),
        V::Int(n) => Some(n.to_string()),
        V::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `@0@` in `s` replaced by what `lookup` says. `None` when a placeholder has no known text, or the result is too long.
fn format(s: &str, lookup: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('@') {
        let tail = &rest[a + 1..];
        let len = tail.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
        if out.len() > MAX_TEXT {
            return None;
        }
        out.push_str(&rest[..a]);
        if len > 0 && tail.as_bytes().get(len) == Some(&b'@') {
            out.push_str(&lookup(&tail[..len])?);
            rest = &tail[len + 1..];
        } else {
            out.push('@');
            rest = tail;
        }
    }
    out.push_str(rest);
    Some(out)
}

/// Meson's `/`: an absolute right side wins.
fn join_path(a: &str, b: &str) -> String {
    if b.starts_with(['/', '\u{1}']) || a.is_empty() {
        return b.to_string();
    }
    format!("{}/{b}", a.trim_end_matches('/'))
}

/// Read the project whose top build file is in `root` (relative to `repo`).
pub fn evaluate(repo: &Path, root: &str) -> Model {
    let mut e = Eval {
        repo,
        root: root.to_string(),
        dir: root.to_string(),
        vars: HashMap::new(),
        journal: Vec::new(),
        escaped: Vec::new(),
        overrides: HashMap::new(),
        model: Model { nodes: vec![Node::default()], ..Model::default() },
        steps: 0,
        entered: Vec::new(),
    };
    e.enter(root);
    e.model
}

impl Eval<'_> {
    fn give_up(&mut self, why: String) {
        self.model.unreadable.get_or_insert(why);
    }

    fn node(&mut self, n: Node) -> V {
        self.model.nodes.push(n);
        V::Node(self.model.nodes.len() - 1)
    }

    fn is_file(&self, rel: &str) -> bool {
        self.repo.join(rel).is_file()
    }

    /// The repository path a string names from the current directory. `None` outside the source tree.
    fn path(&self, s: &str) -> Option<String> {
        match s.strip_prefix(SRC) {
            Some(p) => normalize(p),
            None if s.starts_with(['/', '\u{1}']) || s.as_bytes().get(1) == Some(&b':') => None,
            None => normalize(&join(&self.dir, s)),
        }
    }

    // ---- statements

    /// Run the build file of a directory.
    fn enter(&mut self, dir: &str) {
        let file = join(dir, "meson.build");
        if self.entered.iter().any(|d| d == dir) || self.entered.len() > 60 {
            return;
        }
        let Ok(src) = std::fs::read_to_string(self.repo.join(&file)) else {
            // `subdir()` into a directory that is not checked out (a submodule): nothing of it is here to track.
            return;
        };
        let program = match parse(&src) {
            Ok(p) => p,
            Err(why) => return self.give_up(format!("{file}, {why}")),
        };
        let outer = std::mem::replace(&mut self.dir, dir.to_string());
        self.entered.push(dir.to_string());
        let mark = self.escaped.len();
        self.block(&program);
        self.rejoin(mark);
        self.entered.pop();
        self.dir = outer;
    }

    fn block(&mut self, stmts: &[Stmt]) -> Flow {
        for s in stmts {
            let flow = self.statement(s);
            if flow != Flow::Next {
                return flow;
            }
        }
        Flow::Next
    }

    /// Count the size of `v` as work. Unknown when it is larger than a build file needs.
    fn sized(&mut self, v: V) -> V {
        let n = weight(&v);
        self.steps += n / 64;
        if n <= MAX_ITEMS {
            return v;
        }
        self.give_up(format!("{}, a list that is too long to follow", join(&self.dir, "meson.build")));
        V::Unknown
    }

    fn set(&mut self, name: &str, v: V) {
        let v = self.sized(v);
        let name: Rc<str> = Rc::from(name);
        let old = self.vars.insert(name.clone(), v);
        if let Some(j) = self.journal.last_mut() {
            j.entry(name).or_insert(old);
        }
    }

    fn statement(&mut self, s: &Stmt) -> Flow {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            self.give_up(format!("{}/meson.build does too much to follow", self.dir));
            return Flow::Done;
        }
        match s {
            Stmt::Expr(Expr::Call(name, _)) if name == "subdir_done" => return Flow::Done,
            Stmt::Expr(e) => {
                self.eval(e);
            }
            Stmt::Set(name, e) => {
                let v = self.eval(e);
                self.set(name, v);
            }
            Stmt::Add(name, e) => {
                let add = self.eval(e);
                let old = self.vars.get(name.as_str()).cloned().unwrap_or(V::Unknown);
                // The variable gives its list up first, so that a list built in a loop is extended, not copied.
                self.set(name, V::Unknown);
                let v = match (old, add) {
                    (V::List(mut items), add) => {
                        let to = Rc::make_mut(&mut items);
                        match add {
                            V::List(more) => to.extend(more.iter().cloned()),
                            one => to.push(one),
                        }
                        V::List(items)
                    }
                    (old, add) => self.binary(Op::Add, &old, &add),
                };
                self.set(name, v);
            }
            Stmt::Break => return Flow::Break,
            Stmt::Continue => return Flow::Continue,
            Stmt::If(arms) => return self.branch(arms),
            Stmt::Each(names, over, body) => return self.repeat(names, over, body),
        }
        Flow::Next
    }

    /// Run `body` so that its writes can be taken back; returns them.
    fn attempt(&mut self, body: &[Stmt]) -> (Flow, HashMap<Rc<str>, Option<V>>) {
        self.journal.push(HashMap::new());
        let flow = self.block(body);
        let old = self.journal.pop().unwrap_or_default();
        let mut new = HashMap::with_capacity(old.len());
        for (name, before) in old {
            let after = match before {
                Some(v) => self.vars.insert(name.clone(), v),
                None => self.vars.remove(&name),
            };
            new.insert(name, after);
        }
        (flow, new)
    }

    /// Give each variable the join of what the `outcomes` say, and what it holds now when `or_now`.
    fn merge(&mut self, outcomes: Vec<HashMap<Rc<str>, Option<V>>>, or_now: bool) {
        let names: BTreeSet<Rc<str>> = outcomes.iter().flat_map(|o| o.keys().cloned()).collect();
        for name in names {
            let now = self.vars.get(&name).cloned();
            // A variable that only some branches set holds what they set: reading it in the others is an error.
            let mut values: Vec<V> = outcomes.iter().filter_map(|o| o.get(&name).cloned().unwrap_or_else(|| now.clone())).collect();
            if or_now {
                values.extend(now);
            }
            if let Some(v) = values.into_iter().reduce(|a, b| join_values(&a, &b)) {
                self.set(&name, v);
            }
        }
    }

    /// Bring back what the branches that left early (since `mark`) had set.
    fn rejoin(&mut self, mark: usize) {
        let left = self.escaped.split_off(mark);
        if !left.is_empty() {
            self.merge(left, true);
        }
    }

    fn branch(&mut self, arms: &[(Option<Expr>, Vec<Stmt>)]) -> Flow {
        let mut outcomes = Vec::new();
        let mut open = true;
        for (cond, body) in arms {
            let known = cond.as_ref().map_or(Some(true), |c| {
                let v = self.eval(c);
                truth(&v)
            });
            match known {
                Some(false) => continue,
                Some(true) if outcomes.is_empty() => return self.block(body),
                _ => {}
            }
            let (flow, new) = self.attempt(body);
            if flow == Flow::Next {
                outcomes.push(new);
            } else {
                // It may have left the loop or the file: the rest runs as if not, and gets its values at the end.
                self.escaped.push(new.clone());
                outcomes.push(HashMap::new());
            }
            if known == Some(true) {
                open = false;
                break;
            }
        }
        self.merge(outcomes, open);
        Flow::Next
    }

    fn repeat(&mut self, names: &[String], over: &Expr, body: &[Stmt]) -> Flow {
        let over = self.eval(over);
        let mark = self.escaped.len();
        let mut sure = true;
        let rounds: Vec<(Vec<V>, bool)> = match &over {
            V::List(items) => items.iter().map(|i| if let V::Maybe(v) = i { (vec![(**v).clone()], false) } else { (vec![i.clone()], true) }).collect(),
            V::Dict(items) => items.iter().map(|(k, v)| if let V::Maybe(v) = v { (vec![V::Str(k.clone()), (**v).clone()], false) } else { (vec![V::Str(k.clone()), v.clone()], true) }).collect(),
            V::Alt(alts) if alts.iter().all(|a| matches!(a, V::List(_))) => {
                alts.iter().flat_map(|a| if let V::List(items) = a { items.to_vec() } else { Vec::new() }).map(|i| (vec![if let V::Maybe(v) = &i { (**v).clone() } else { i }], false)).collect()
            }
            _ => {
                sure = false;
                vec![(vec![V::Unknown; names.len()], false)]
            }
        };
        for (values, certain) in rounds {
            let run = |e: &mut Self| {
                for (i, n) in names.iter().enumerate() {
                    e.set(n, values.get(i).cloned().unwrap_or(V::Unknown));
                }
                e.block(body)
            };
            let flow = if certain && sure {
                run(self)
            } else {
                self.journal.push(HashMap::new());
                let flow = run(self);
                let old = self.journal.pop().unwrap_or_default();
                if let Some(outer) = self.journal.last_mut() {
                    for (name, before) in &old {
                        outer.entry(name.clone()).or_insert_with(|| before.clone());
                    }
                }
                self.merge(vec![old], true);
                if flow == Flow::Break {
                    Flow::Next
                } else {
                    flow
                }
            };
            self.rejoin(mark);
            match flow {
                Flow::Break => break,
                Flow::Done => return Flow::Done,
                _ => {}
            }
        }
        Flow::Next
    }

    // ---- expressions

    fn eval(&mut self, e: &Expr) -> V {
        self.steps += 1;
        match e {
            Expr::Str(s) => str_v(s),
            Expr::FStr(s) => format(s, &mut |n| self.vars.get(n).and_then(text)).map_or(V::Unknown, str_v),
            Expr::Int(n) => V::Int(*n),
            Expr::Bool(b) => V::Bool(*b),
            Expr::Id(n) => match self.vars.get(n.as_str()) {
                Some(v) => v.clone(),
                None => match n.as_str() {
                    "meson" => V::Object("meson"),
                    "host_machine" | "build_machine" | "target_machine" => V::Object("machine"),
                    _ => V::Unknown,
                },
            },
            Expr::List(items) => list(items.iter().map(|i| self.eval(i)).collect()),
            Expr::Dict(items) => {
                let mut out: Vec<(Rc<str>, V)> = Vec::new();
                let mut known = true;
                for (k, v) in items {
                    let (k, v) = (self.eval(k), self.eval(v));
                    match k {
                        V::Str(k) => {
                            out.retain(|(n, _)| *n != k);
                            out.push((k, v));
                        }
                        _ => known = false,
                    }
                }
                if known {
                    V::Dict(Rc::new(out))
                } else {
                    V::Unknown
                }
            }
            Expr::Not(e) => {
                let v = self.eval(e);
                truth(&v).map_or(V::Unknown, |b| V::Bool(!b))
            }
            Expr::Neg(e) => match self.eval(e) {
                V::Int(n) => V::Int(n.wrapping_neg()),
                _ => V::Unknown,
            },
            Expr::Bin(op @ (Op::And | Op::Or), a, b) => {
                let stop = *op == Op::Or;
                let a = self.eval(a);
                if truth(&a) == Some(stop) {
                    return V::Bool(stop);
                }
                let b = self.eval(b);
                match (truth(&a), truth(&b)) {
                    (_, Some(b)) if b == stop => V::Bool(stop),
                    (Some(_), Some(b)) => V::Bool(b),
                    _ => V::Unknown,
                }
            }
            Expr::Bin(op, a, b) => {
                let (a, b) = (self.eval(a), self.eval(b));
                self.binary(*op, &a, &b)
            }
            Expr::Pick(c, yes, no) => {
                let c = self.eval(c);
                match truth(&c) {
                    Some(true) => self.eval(yes),
                    Some(false) => self.eval(no),
                    None => {
                        let (a, b) = (self.eval(yes), self.eval(no));
                        join_values(&a, &b)
                    }
                }
            }
            Expr::Index(of, i) => {
                let (of, i) = (self.eval(of), self.eval(i));
                each(&of, &mut |of| index(of, &i, None))
            }
            Expr::Call(name, args) => {
                let (pos, kw) = self.args(args);
                self.call(name, pos, kw)
            }
            Expr::Method(on, name, args) => {
                let on = self.eval(on);
                let (pos, kw) = self.args(args);
                if let V::Alt(items) = &on {
                    return items.iter().map(|v| self.method(v, name, &pos, &kw)).collect::<Vec<_>>().into_iter().reduce(|a, b| join_values(&a, &b)).unwrap_or(V::Unknown);
                }
                self.method(&on, name, &pos, &kw)
            }
        }
    }

    /// Arguments of a call. An element of a `kwargs:` dictionary is an argument like any other.
    fn args(&mut self, a: &Args) -> (Vec<V>, Kw) {
        let pos = a.pos.iter().map(|e| self.eval(e)).collect::<Vec<_>>().into_iter().map(|v| self.sized(v)).collect();
        let mut kw = Kw::new();
        for (k, e) in &a.named {
            let v = self.eval(e);
            let v = self.sized(v);
            if k != "kwargs" {
                kw.insert(k.clone(), v);
                continue;
            }
            match v {
                V::Dict(items) => kw.extend(items.iter().map(|(k, v)| (k.to_string(), v.clone()))),
                _ => {
                    kw.insert(k.clone(), V::Unknown);
                }
            }
        }
        (pos, kw)
    }

    fn binary(&mut self, op: Op, a: &V, b: &V) -> V {
        if let (V::Alt(items), false) = (a, matches!(b, V::Unknown)) {
            return items.iter().map(|a| self.binary(op, a, b)).collect::<Vec<_>>().into_iter().reduce(|a, b| join_values(&a, &b)).unwrap_or(V::Unknown);
        }
        let len = |v: &V| match v {
            V::List(items) => items.len(),
            V::Dict(items) => items.len(),
            _ => 0,
        };
        let (x, y) = (len(a), len(b));
        self.steps += (x + y) / 64;
        let dicts = matches!((a, b), (V::Dict(_), V::Dict(_)));
        if op == Op::Add && (x + y > MAX_ITEMS || dicts && x * y > MAX_COMPARED) {
            self.give_up(format!("{}, a list that is too long to follow", join(&self.dir, "meson.build")));
            return V::Unknown;
        }
        // An unknown element is one unknown source among the known ones, not an unknown list.
        if let (Op::Add, V::List(x)) = (op, a) {
            let mut out = x.to_vec();
            match b {
                V::List(y) => out.extend(y.iter().cloned()),
                b => out.push(b.clone()),
            }
            return list(out);
        }
        if let V::Alt(items) = b {
            return items.iter().map(|b| self.binary(op, a, b)).collect::<Vec<_>>().into_iter().reduce(|a, b| join_values(&a, &b)).unwrap_or(V::Unknown);
        }
        match (op, a, b) {
            (Op::Add, V::Dict(x), V::Dict(y)) => {
                let mut out: Vec<(Rc<str>, V)> = x.iter().filter(|(k, _)| !y.iter().any(|(n, _)| n == k)).cloned().collect();
                for (k, v) in y.iter() {
                    // An entry that may be absent on the right leaves the left one in place.
                    let old = x.iter().find(|(n, _)| n == k).map(|(_, v)| v);
                    out.push((k.clone(), if let (V::Maybe(_), Some(old)) = (v, old) { join_values(old, v) } else { v.clone() }));
                }
                V::Dict(Rc::new(out))
            }
            (Op::Add, V::Str(x), V::Str(y)) => text_v(format!("{x}{y}")),
            (Op::Div, V::Str(x), V::Str(y)) => text_v(join_path(x, y)),
            (Op::Add, V::Int(x), V::Int(y)) => V::Int(x.wrapping_add(*y)),
            (Op::Sub, V::Int(x), V::Int(y)) => V::Int(x.wrapping_sub(*y)),
            (Op::Mul, V::Int(x), V::Int(y)) => V::Int(x.wrapping_mul(*y)),
            (Op::Div, V::Int(x), V::Int(y)) => x.checked_div_euclid(*y).map_or(V::Unknown, V::Int),
            (Op::Rem, V::Int(x), V::Int(y)) => x.checked_rem_euclid(*y).map_or(V::Unknown, V::Int),
            (Op::Lt, V::Int(x), V::Int(y)) => V::Bool(x < y),
            (Op::Le, V::Int(x), V::Int(y)) => V::Bool(x <= y),
            (Op::Gt, V::Int(x), V::Int(y)) => V::Bool(x > y),
            (Op::Ge, V::Int(x), V::Int(y)) => V::Bool(x >= y),
            (Op::Eq, a, b) => same(a, b).map_or(V::Unknown, V::Bool),
            (Op::Ne, a, b) => same(a, b).map_or(V::Unknown, |s| V::Bool(!s)),
            (Op::In, a, b) => contains(b, a).map_or(V::Unknown, V::Bool),
            (Op::NotIn, a, b) => contains(b, a).map_or(V::Unknown, |c| V::Bool(!c)),
            _ => V::Unknown,
        }
    }

    // ---- nodes

    /// Make `v` part of node `n`.
    fn absorb(&self, n: &mut Node, v: &V, strings: Strings) {
        match v {
            V::Unknown => n.unknown = true,
            V::Str(s) => {
                if s.starts_with(BUILD) {
                    n.unknown |= strings == Strings::Files;
                    return;
                }
                if strings == Strings::Files {
                    match self.path(s) {
                        Some(p) => add_file(n, p),
                        None => n.unknown = true,
                    }
                    return;
                }
                // `--config=file`, or the path alone.
                for word in [Some(&**s), s.split_once('=').map(|(_, v)| v)].into_iter().flatten() {
                    if let Some(p) = self.path(word).filter(|p| self.is_file(p)) {
                        add_file(n, p);
                    }
                }
            }
            V::File(p) => add_file(n, p.to_string()),
            V::Node(i) => {
                n.links.insert(*i);
            }
            V::List(items) | V::Alt(items) => items.iter().for_each(|i| self.absorb(n, i, strings)),
            V::Dict(items) => items.iter().for_each(|(_, i)| self.absorb(n, i, strings)),
            V::Maybe(i) => self.absorb(n, i, strings),
            V::Object(_) | V::Int(_) | V::Bool(_) | V::Dir(_) => {}
        }
    }

    /// Remember the include directories in `v`.
    fn include_dirs(&mut self, v: &V) {
        match v {
            V::Dir(d) => {
                self.model.include_dirs.insert(d.to_string());
            }
            // Meson accepts plain names here too.
            V::Str(s) => match self.path(s) {
                Some(p) => {
                    self.model.include_dirs.insert(p);
                }
                None => self.model.unknown_includes = true,
            },
            V::List(items) | V::Alt(items) => items.iter().for_each(|i| self.include_dirs(i)),
            V::Maybe(i) => self.include_dirs(i),
            V::Unknown => self.model.unknown_includes = true,
            _ => {}
        }
    }

    /// Compiler arguments: `-I` adds a directory, `-include` a header to every file compiled with it.
    fn compiler_args(&mut self, v: &V) {
        let mut words: Vec<String> = Vec::new();
        fn collect(v: &V, out: &mut Vec<String>) {
            match v {
                V::Str(s) => out.push(s.to_string()),
                V::List(items) | V::Alt(items) => items.iter().for_each(|i| collect(i, out)),
                V::Maybe(i) => collect(i, out),
                // Keeps `-include` apart from what follows.
                _ => out.push(String::new()),
            }
        }
        collect(v, &mut words);
        let mut it = words.iter().peekable();
        while let Some(w) = it.next() {
            if w.starts_with("-I") || w.starts_with("/I") || w.starts_with("-iquote") || w.starts_with("-isystem") {
                self.model.unknown_includes = true;
            }
            for flag in ["-include", "-imacros", "/FI"] {
                if let Some(rest) = w.strip_prefix(flag) {
                    let name = if rest.is_empty() { it.peek().map_or("", |s| s.as_str()) } else { rest };
                    let name = name.rsplit(['/', '\\']).next().unwrap_or("");
                    if !name.is_empty() {
                        // Without its directory: a trigger with no `/` matches the name anywhere.
                        self.model.configure_inputs.insert(name.to_string());
                    }
                }
            }
        }
    }

    /// `executable()`, a library, or `declare_dependency()`. `pos` holds the sources.
    fn target(&mut self, pos: &[V], kw: &Kw) -> V {
        let mut n = Node { unknown: kw.contains_key("kwargs"), ..Node::default() };
        for v in pos.iter().chain(kw.get("sources")) {
            self.absorb(&mut n, v, Strings::Files);
        }
        // What was listed as its sources, before what it links.
        let own = std::mem::take(&mut n.own);
        for k in ["objects", "link_with", "link_whole", "dependencies", "c_pch", "cpp_pch", "link_depends", "extra_files", "resources", "vs_module_defs"] {
            if let Some(v) = kw.get(k) {
                self.absorb(&mut n, v, Strings::Files);
            }
        }
        n.own = own;
        if let Some(v) = kw.get("include_directories") {
            self.include_dirs(v);
        }
        for k in ["c_args", "cpp_args", "objc_args", "objcpp_args", "compile_args"] {
            if let Some(v) = kw.get(k) {
                self.compiler_args(v);
            }
        }
        // The directory of the build file is on the include path of its targets.
        self.model.include_dirs.insert(self.dir.clone());
        self.node(n)
    }

    /// Something a command makes: `custom_target()`, a generator's output.
    fn generated(&mut self, inputs: &[&V], command: &[&V]) -> V {
        let mut n = Node::default();
        for v in inputs {
            self.absorb(&mut n, v, Strings::Files);
        }
        for v in command {
            self.absorb(&mut n, v, Strings::Words);
        }
        self.node(n)
    }

    /// Files read while configuring: what they decide is not tracked, so a change to one can reach anything.
    fn configured_from(&mut self, values: &[&V], strings: Strings) {
        let mut n = Node::default();
        for v in values {
            self.absorb(&mut n, v, strings);
        }
        self.model.configure_inputs.extend(n.files);
    }

    /// `find_program()`: a script of the project, or an installed program.
    fn program(&self, pos: &[V]) -> V {
        let mut found: Option<V> = None;
        let mut names: Vec<&V> = Vec::new();
        fn flat<'v>(v: &'v V, out: &mut Vec<&'v V>) {
            match v {
                V::List(items) | V::Alt(items) => items.iter().for_each(|i| flat(i, out)),
                V::Maybe(i) => flat(i, out),
                v => out.push(v),
            }
        }
        pos.iter().for_each(|v| flat(v, &mut names));
        for v in names {
            let hit = match v {
                V::Str(s) => self.path(s).filter(|p| self.is_file(p)).map(|p| V::File(Rc::from(p))),
                V::File(_) | V::Node(_) => Some(v.clone()),
                V::Unknown => Some(V::Unknown),
                _ => None,
            };
            if let Some(h) = hit {
                found = Some(found.map_or(h.clone(), |f| join_values(&f, &h)));
            }
        }
        found.unwrap_or(V::Node(EXTERNAL))
    }

    fn test(&mut self, pos: &[V], kw: &Kw) {
        let names = match pos.first() {
            Some(V::Str(s)) => vec![Some(s.to_string())],
            Some(V::Alt(items)) => items.iter().map(|i| as_str(i).map(String::from)).collect(),
            _ => vec![None],
        };
        let program = pos.get(1).cloned().unwrap_or(V::Unknown);
        let mut n = Node::default();
        self.absorb(&mut n, &program, Strings::Words);
        let mut args = Node::default();
        let known = |v: &V| !matches!(v, V::Unknown);
        for k in ["args", "depends", "env"] {
            let Some(v) = kw.get(k).filter(|v| known(v)) else { continue };
            self.absorb(&mut args, v, Strings::Words);
        }
        // Paths are relative to `workdir` when there is one.
        if let (Some(dir), Some(v)) = (kw.get("workdir").and_then(as_str).and_then(|d| self.path(d)), kw.get("args")) {
            let outer = std::mem::replace(&mut self.dir, dir);
            self.absorb(&mut args, v, Strings::Words);
            self.dir = outer;
        }
        // An argument that is not known is a value at run time (a build directory, an option), not a source.
        args.unknown = false;
        let arg_files = std::mem::take(&mut args.own);
        n.files.extend(args.files);
        n.links.extend(args.links);
        let V::Node(node) = self.node(n) else { return };
        let mut programs: Vec<Program> = Vec::new();
        let options: &[V] = if let V::Alt(items) = &program { items } else { std::slice::from_ref(&program) };
        for p in options {
            programs.push(match p {
                V::Node(i) if *i != EXTERNAL => Program::Built(*i),
                V::File(f) => Program::Script(f.to_string()),
                _ => Program::Other,
            });
        }
        let declared_in = join(&self.dir, "meson.build");
        for name in names {
            for program in &programs {
                self.model.tests.push(Test { name: name.clone(), program: program.clone(), node, args: arg_files.clone(), declared_in: declared_in.clone() });
            }
        }
    }

    // ---- functions

    fn call(&mut self, name: &str, pos: Vec<V>, kw: Kw) -> V {
        let first = pos.first().cloned().unwrap_or(V::Unknown);
        match name {
            "project" => {
                if self.model.project.is_none() {
                    self.model.project = as_str(&first).map(String::from);
                }
                V::Object("none")
            }
            "files" => {
                let mut n = Node::default();
                pos.iter().for_each(|v| self.absorb(&mut n, v, Strings::Files));
                let mut out: Vec<V> = n.own.iter().map(|f| V::File(Rc::from(f.as_str()))).collect();
                if n.unknown {
                    out.push(V::Unknown);
                }
                list(out)
            }
            "include_directories" => {
                let mut out = Vec::new();
                fn walk(e: &Eval, v: &V, out: &mut Vec<V>) {
                    match v {
                        V::List(items) | V::Alt(items) => items.iter().for_each(|i| walk(e, i, out)),
                        V::Maybe(i) => walk(e, i, out),
                        V::Str(s) => out.push(e.path(s).map_or(V::Object("outside"), |p| V::Dir(Rc::from(p)))),
                        v => out.push(v.clone()),
                    }
                }
                pos.iter().for_each(|v| walk(self, v, &mut out));
                list(out)
            }
            "executable" | "library" | "static_library" | "shared_library" | "both_libraries" | "shared_module" | "build_target" | "jar" => self.target(pos.get(1..).unwrap_or(&[]), &kw),
            "declare_dependency" => self.target(&[], &kw),
            "custom_target" => {
                let inputs: Vec<&V> = kw.get("input").into_iter().collect();
                let command: Vec<&V> = ["command", "depends", "depend_files"].iter().filter_map(|k| kw.get(*k)).collect();
                self.generated(&inputs, &command)
            }
            "vcs_tag" => self.generated(&kw.get("input").into_iter().collect::<Vec<_>>(), &kw.get("command").into_iter().collect::<Vec<_>>()),
            "generator" => self.generated(&[], &[&first]),
            "configure_file" => {
                let inputs: Vec<&V> = kw.get("input").into_iter().collect();
                let command: Vec<&V> = ["command", "depfile"].iter().filter_map(|k| kw.get(*k)).collect();
                self.configured_from(&inputs, Strings::Files);
                self.configured_from(&command, Strings::Words);
                V::Node(EXTERNAL)
            }
            "run_command" => {
                self.configured_from(&pos.iter().collect::<Vec<_>>(), Strings::Words);
                V::Unknown
            }
            "find_program" => self.program(&pos),
            "test" => {
                self.test(&pos, &kw);
                V::Object("none")
            }
            "subdir" => {
                match &first {
                    V::Str(s) => {
                        if let Some(d) = self.path(s) {
                            self.enter(&d);
                        }
                    }
                    V::Alt(items) if items.iter().all(|i| matches!(i, V::Str(_))) => {
                        for d in items.iter().filter_map(as_str).filter_map(|s| self.path(s)).collect::<Vec<_>>() {
                            self.enter(&d);
                        }
                    }
                    _ => self.give_up(format!("{}, a computed `subdir()`", join(&self.dir, "meson.build"))),
                }
                V::Object("none")
            }
            // `subprojects/` is a full-run trigger, so what a subproject builds counts as outside.
            "subproject" => V::Object("subproject"),
            "dependency" => {
                let mut found = V::Node(EXTERNAL);
                for n in pos.iter().filter_map(as_str) {
                    if let Some(v) = self.overrides.get(n) {
                        found = join_values(&found, v);
                    }
                }
                found
            }
            "import" => match as_str(&first) {
                Some("fs") => V::Object("fs"),
                Some("python" | "python3") => V::Object("python"),
                Some("rust" | "unstable-rust") => V::Object("rust"),
                Some("pkgconfig") => V::Object("pkgconfig"),
                Some("i18n") => V::Object("i18n"),
                Some("windows") => V::Object("windows"),
                _ => V::Object("module"),
            },
            "add_project_arguments" | "add_global_arguments" | "add_project_dependencies" => {
                pos.iter().for_each(|v| self.compiler_args(v));
                V::Object("none")
            }
            "join_paths" => {
                let mut parts = Vec::new();
                for p in pos.iter().flat_map(|v| if let V::List(items) = v { items.to_vec() } else { vec![v.clone()] }) {
                    parts.push(p);
                }
                let mut it = parts.into_iter();
                let Some(start) = it.next() else { return V::Unknown };
                it.fold(start, |a, b| self.binary(Op::Div, &a, &b))
            }
            "get_variable" => match as_str(&first) {
                Some(n) => self.vars.get(n).cloned().or_else(|| pos.get(1).cloned()).unwrap_or(V::Unknown),
                None => V::Unknown,
            },
            "set_variable" => {
                match (as_str(&first).map(String::from), pos.get(1)) {
                    (Some(n), Some(v)) => self.set(&n, v.clone()),
                    // Any variable may hold it from here on.
                    _ => self.give_up(format!("{}, a computed `set_variable()`", join(&self.dir, "meson.build"))),
                }
                V::Object("none")
            }
            "is_variable" => match as_str(&first) {
                // One that a branch set may be missing in another configuration.
                Some(n) if !self.vars.contains_key(n) => V::Bool(false),
                _ => V::Unknown,
            },
            "range" => match (&first, pos.get(1), pos.get(2)) {
                (V::Int(n), None, _) if (0..=1000).contains(n) => list((0..*n).map(V::Int).collect()),
                (V::Int(a), Some(V::Int(b)), None) if (0..=1000).contains(&b.saturating_sub(*a)) => list((*a..*b).map(V::Int).collect()),
                _ => V::Unknown,
            },
            "disabler" => V::Node(EXTERNAL),
            "environment" => V::Object("environment"),
            "configuration_data" => V::Object("configuration"),
            _ => V::Unknown,
        }
    }

    // ---- methods

    fn method(&mut self, on: &V, name: &str, pos: &[V], kw: &Kw) -> V {
        let first = pos.first().cloned().unwrap_or(V::Unknown);
        match on {
            V::Maybe(v) => self.method(&v.clone(), name, pos, kw),
            V::Object("meson") => self.meson_method(name, pos),
            V::Object("fs") => self.fs_method(name, &first),
            V::Object("subproject") => match name {
                "get_variable" => V::Node(EXTERNAL),
                _ => V::Unknown,
            },
            V::Object("python") => V::Object("python-installation"),
            V::Object("python-installation") => match name {
                "extension_module" => self.target(pos.get(1..).unwrap_or(&[]), kw),
                "dependency" | "full_path" | "path" => V::Node(EXTERNAL),
                _ => V::Unknown,
            },
            V::Object("rust") => {
                if name == "test" {
                    self.test(pos, kw);
                }
                V::Unknown
            }
            V::Object("windows") => self.generated(&pos.iter().collect::<Vec<_>>(), &kw.values().collect::<Vec<_>>()),
            V::Object("i18n") if name == "merge_file" => self.generated(&kw.get("input").into_iter().collect::<Vec<_>>(), &[]),
            V::Object("module") => {
                // Other modules generate files from their arguments, and may read more than those name.
                let args: Vec<&V> = pos.iter().chain(kw.values()).collect();
                let V::Node(n) = self.generated(&[], &args) else { return V::Unknown };
                self.model.nodes[n].unknown = true;
                V::Node(n)
            }
            V::Object("compiler") => match name {
                "find_library" | "find_framework" => V::Node(EXTERNAL),
                "preprocess" => self.target(pos, kw),
                "cmd_array" => V::Node(EXTERNAL),
                _ => V::Object("compiler-answer"),
            },
            V::Object("compiler-answer") => V::Object("compiler-answer"),
            V::Object("machine") => V::Unknown,
            // `conf.set()` and `env.set()` change the object, and what a project reads back is not tracked.
            V::Object(_) => V::Unknown,
            V::Node(n) => match name {
                "process" => {
                    let mut inputs: Vec<&V> = vec![on];
                    inputs.extend(pos);
                    self.generated(&inputs, &[])
                }
                // A program, library or dependency in another form, or the path it is built at.
                "extract_all_objects"
                | "extract_objects"
                | "full_path"
                | "path"
                | "to_list"
                | "get_shared_lib"
                | "get_static_lib"
                | "partial_dependency"
                | "as_system"
                | "as_link_whole"
                | "as_static"
                | "as_shared" => on.clone(),
                "include_type" | "name" | "version" | "type_name" => V::Unknown,
                "found" => V::Unknown,
                // A variable of an installed dependency names nothing here; one declared by the project may.
                "get_variable" | "get_pkgconfig_variable" | "get_configtool_variable" if *n == EXTERNAL => V::Object("text"),
                _ => V::Unknown,
            },
            V::File(p) => match name {
                "full_path" | "path" => on.clone(),
                "found" => V::Bool(true),
                "name" => str_v(p.rsplit('/').next().unwrap_or(p)),
                _ => V::Unknown,
            },
            V::Str(s) => string_method(s, name, pos),
            V::Int(n) => match name {
                "to_string" => str_v(n.to_string()),
                "is_even" => V::Bool(n % 2 == 0),
                "is_odd" => V::Bool(n % 2 != 0),
                _ => V::Unknown,
            },
            V::Bool(b) => match (name, as_str(&first), pos.get(1).and_then(as_str)) {
                ("to_string", Some(yes), Some(no)) => str_v(if *b { yes } else { no }),
                ("to_string", ..) => str_v(b.to_string()),
                ("to_int", ..) => V::Int(i64::from(*b)),
                _ => V::Unknown,
            },
            V::List(items) => match name {
                "length" if !items.iter().any(|i| matches!(i, V::Maybe(_))) => V::Int(items.len() as i64),
                "get" => index(on, &first, pos.get(1)),
                "contains" => contains(on, &first).map_or(V::Unknown, V::Bool),
                "flatten" => {
                    fn flat(v: &V, out: &mut Vec<V>) {
                        match v {
                            V::List(items) => items.iter().for_each(|i| flat(i, out)),
                            v => out.push(v.clone()),
                        }
                    }
                    let mut out = Vec::new();
                    flat(on, &mut out);
                    list(out)
                }
                "slice" => list(items.iter().map(|i| if matches!(i, V::Maybe(_)) { i.clone() } else { V::Maybe(Rc::new(i.clone())) }).collect()),
                _ => V::Unknown,
            },
            V::Dict(items) => match name {
                "get" => index(on, &first, pos.get(1)),
                "has_key" => contains(on, &first).map_or(V::Unknown, V::Bool),
                "keys" => list(items.iter().map(|(k, v)| if matches!(v, V::Maybe(_)) { V::Maybe(Rc::new(V::Str(k.clone()))) } else { V::Str(k.clone()) }).collect()),
                "values" => list(items.iter().map(|(_, v)| v.clone()).collect()),
                _ => V::Unknown,
            },
            V::Unknown | V::Dir(_) | V::Alt(_) => V::Unknown,
        }
    }

    fn meson_method(&mut self, name: &str, pos: &[V]) -> V {
        let at = |mark: &str, dir: &str| str_v(format!("{mark}{dir}"));
        match name {
            "current_source_dir" => at(SRC, &self.dir),
            "source_root" | "project_source_root" | "global_source_root" => at(SRC, &self.root),
            "current_build_dir" | "build_root" | "project_build_root" | "global_build_root" => at(BUILD, ""),
            "get_compiler" => V::Object("compiler"),
            "project_name" => self.model.project.as_ref().map_or(V::Unknown, str_v),
            "is_subproject" => V::Bool(false),
            "override_dependency" => {
                if let (Some(n), Some(v)) = (pos.first().and_then(as_str), pos.get(1)) {
                    let v = self.overrides.get(n).map_or(v.clone(), |old| join_values(old, v));
                    self.overrides.insert(n.to_string(), v);
                }
                V::Object("none")
            }
            "add_postconf_script" | "add_dist_script" | "add_install_script" => V::Object("none"),
            _ => V::Unknown,
        }
    }

    fn fs_method(&mut self, name: &str, arg: &V) -> V {
        if let V::Alt(items) = arg {
            return items.iter().map(|a| self.fs_method(name, a)).collect::<Vec<_>>().into_iter().reduce(|a, b| join_values(&a, &b)).unwrap_or(V::Unknown);
        }
        match name {
            "read" => {
                self.configured_from(&[arg], Strings::Files);
                return V::Unknown;
            }
            "copyfile" => return self.generated(&[arg], &[]),
            _ => {}
        }
        let s = match arg {
            V::Str(s) => s.to_string(),
            V::File(p) => format!("{SRC}{p}"),
            _ => return V::Unknown,
        };
        let base = s.rsplit('/').next().unwrap_or(&s).to_string();
        let on_disk = |f: fn(&Path) -> bool| self.path(&s).map_or(V::Unknown, |p| V::Bool(f(&self.repo.join(p))));
        match name {
            "name" => str_v(base),
            "stem" => str_v(base.rsplit_once('.').map_or(base.as_str(), |(a, _)| a)),
            "suffix" => str_v(base.rsplit_once('.').map_or(String::new(), |(_, e)| format!(".{e}"))),
            "parent" => str_v(if s.contains('/') { parent(&s) } else { "." }),
            "exists" => on_disk(Path::exists),
            "is_file" => on_disk(Path::is_file),
            "is_dir" => on_disk(Path::is_dir),
            _ => V::Unknown,
        }
    }
}

fn add_file(n: &mut Node, p: String) {
    if n.files.insert(p.clone()) {
        n.own.push(p);
    }
}

/// `of[i]`, or `default` when there is no such element.
fn index(of: &V, i: &V, default: Option<&V>) -> V {
    let missing = || default.cloned().unwrap_or(V::Unknown);
    let any = |values: &mut dyn Iterator<Item = &V>| {
        let start = default.cloned();
        let all = values.map(|v| if let V::Maybe(v) = v { &**v } else { v }).fold(start, |a, v| Some(a.map_or(v.clone(), |a| join_values(&a, v))));
        all.unwrap_or(V::Unknown)
    };
    match (of, i) {
        (V::List(items), V::Int(n)) => {
            let sure = items.iter().take_while(|v| !matches!(v, V::Maybe(_))).count();
            let at = if *n < 0 && sure == items.len() { items.len() as i64 + n } else { *n };
            match usize::try_from(at) {
                Ok(at) if at < sure => items[at].clone(),
                _ if sure == items.len() => missing(),
                _ => any(&mut items.iter()),
            }
        }
        (V::List(items), _) => any(&mut items.iter()),
        (V::Dict(items), V::Str(k)) => match items.iter().find(|(n, _)| n == k) {
            Some((_, V::Maybe(v))) => default.map_or((**v).clone(), |d| join_values(v, d)),
            Some((_, v)) => v.clone(),
            None => missing(),
        },
        (V::Dict(items), _) => any(&mut items.iter().map(|(_, v)| v)),
        (V::Str(s), V::Int(n)) => usize::try_from(*n).ok().and_then(|n| s.chars().nth(n)).map_or(V::Unknown, |c| str_v(c.to_string())),
        // An output of a custom target is made from the same files.
        (V::Node(_), _) => of.clone(),
        _ => V::Unknown,
    }
}

/// Are they equal? `None` when it is not known.
fn same(a: &V, b: &V) -> Option<bool> {
    match (a, b) {
        (V::Str(x), V::Str(y)) if !x.contains('\u{1}') && !y.contains('\u{1}') => Some(x == y),
        (V::Int(x), V::Int(y)) => Some(x == y),
        (V::Bool(x), V::Bool(y)) => Some(x == y),
        (V::List(x), V::List(y)) if x.is_empty() || y.is_empty() => {
            let longer = if x.is_empty() { y } else { x };
            match longer.iter().any(|v| !matches!(v, V::Maybe(_))) {
                true => Some(false),
                false if longer.is_empty() => Some(true),
                false => None,
            }
        }
        _ => None,
    }
}

/// Is `v` in `of`? `None` when it is not known.
fn contains(of: &V, v: &V) -> Option<bool> {
    match (of, v) {
        (V::List(items), v) => {
            let mut sure = true;
            for i in items.iter() {
                match i {
                    V::Maybe(i) => sure &= same(i, v) == Some(false),
                    i => match same(i, v) {
                        Some(true) => return Some(true),
                        Some(false) => {}
                        None => sure = false,
                    },
                }
            }
            sure.then_some(false)
        }
        (V::Dict(items), V::Str(k)) => match items.iter().find(|(n, _)| n == k) {
            Some((_, V::Maybe(_))) => None,
            found => Some(found.is_some()),
        },
        (V::Str(s), V::Str(x)) => Some(s.contains(&**x)),
        _ => None,
    }
}

fn string_method(s: &str, name: &str, pos: &[V]) -> V {
    let arg = |i: usize| pos.get(i).and_then(as_str);
    match name {
        "format" => {
            // Each argument may be one of several: one result for each combination, within reason.
            let mut results = vec![Vec::<Option<String>>::new()];
            for a in pos {
                let options: Vec<Option<String>> = if let V::Alt(items) = a { items.iter().map(text).collect() } else { vec![text(a)] };
                results = results.iter().flat_map(|r| options.iter().map(move |o| r.iter().cloned().chain([o.clone()]).collect())).collect();
                if results.len() > MAX_ALT {
                    return V::Unknown;
                }
            }
            results
                .iter()
                .map(|args| format(s, &mut |n| n.parse::<usize>().ok().and_then(|i| args.get(i).cloned().flatten())).map_or(V::Unknown, str_v))
                .reduce(|a, b| join_values(&a, &b))
                .unwrap_or(V::Unknown)
        }
        "join" => {
            let mut out: Vec<&str> = Vec::new();
            let mut len = 0;
            for v in pos {
                let items: &[V] = if let V::List(items) = v { items } else { std::slice::from_ref(v) };
                for i in items {
                    let Some(i) = as_str(i) else { return V::Unknown };
                    out.push(i);
                    len += i.len() + s.len();
                    if len > MAX_TEXT {
                        return V::Unknown;
                    }
                }
            }
            str_v(out.join(s))
        }
        "split" => match arg(0) {
            Some(sep) if !sep.is_empty() => list(s.split(sep).map(str_v).collect()),
            _ if pos.is_empty() => list(s.split_whitespace().map(str_v).collect()),
            _ => V::Unknown,
        },
        "splitlines" => list(s.lines().map(str_v).collect()),
        "strip" => match arg(0) {
            Some(set) => str_v(s.trim_matches(|c| set.contains(c))),
            None => str_v(s.trim()),
        },
        "to_upper" => str_v(s.to_ascii_uppercase()),
        "to_lower" => str_v(s.to_ascii_lowercase()),
        "underscorify" => str_v(s.replace(|c: char| !c.is_ascii_alphanumeric(), "_")),
        "startswith" => arg(0).map_or(V::Unknown, |x| V::Bool(s.starts_with(x))),
        "endswith" => arg(0).map_or(V::Unknown, |x| V::Bool(s.ends_with(x))),
        "contains" => arg(0).map_or(V::Unknown, |x| V::Bool(s.contains(x))),
        "replace" => match (arg(0), arg(1)) {
            (Some(a), Some(b)) if s.matches(a).count().saturating_mul(b.len()) > MAX_TEXT => V::Unknown,
            (Some(a), Some(b)) => str_v(s.replace(a, b)),
            _ => V::Unknown,
        },
        "substring" => {
            let chars: Vec<char> = s.chars().collect();
            let at = |v: Option<&V>, default: i64| match v {
                None => Some(default),
                Some(V::Int(n)) => Some(if *n < 0 { chars.len() as i64 + n } else { *n }),
                Some(_) => None,
            };
            match (at(pos.first(), 0), at(pos.get(1), chars.len() as i64)) {
                (Some(a), Some(b)) => {
                    let (a, b) = (a.clamp(0, chars.len() as i64) as usize, b.clamp(0, chars.len() as i64) as usize);
                    str_v(chars.get(a..b).map_or(String::new(), |c| c.iter().collect()))
                }
                _ => V::Unknown,
            }
        }
        "to_int" => s.parse().map_or(V::Unknown, V::Int),
        "length" => V::Int(s.chars().count() as i64),
        _ => V::Unknown,
    }
}
