//! Declaration-level reach for Swift.
//!
//! The file graph (`named`) links a file to every file that declares a name it mentions, so one edit to a hub type
//! reaches whatever mentions the type anywhere, and through them nearly every test (issue 106). Here the nodes are the
//! declarations of a file (`swift_units`): a function, an initializer, a computed property, a type header, a top-level
//! statement. A declaration is *used* by every declaration that mentions a name it declares, so a change reaches the
//! declarations that mention what changed, and through them the ones that mention those, up to the tests.
//!
//! Why that is sound: whatever a test runs is a chain of calls, and in Swift each call spells the name of what it calls.
//! The member name `matches` in `x.matches()` is enough, with no need to know the type of `x`; so a change to any
//! declaration called `matches` reaches the unit that spells it. What this cannot follow is code that runs without its
//! name appearing: a witness the standard library calls (`description`, `hash(into:)`, `body`), a subscript or
//! operator, a property wrapper, a deinitializer, an attribute-marked entry point (`@objc`, `@main`), top-level
//! statements, imports. A change to one of those is not traced here (`None`): the file-level walk decides.

use super::holders::{outer_path, type_path, Callers};
use super::*;
use trimtest_core::map::CacheEntry;
use trimtest_core::UnitKind;
use trimtest_graph::{
    SWIFT_META_ATTR, SWIFT_META_EXT, SWIFT_META_HAS, SWIFT_META_IN, SWIFT_META_INIT_OF, SWIFT_META_PRIVATE, SWIFT_META_PROTOCOL, SWIFT_META_RISKY, SWIFT_META_STATED, SWIFT_META_TYPE, SWIFT_META_WEAK,
};

/// Extension members that run without being named (see `swift_declare_extension`).
pub(super) const IMPLICIT: &[&str] = &[
    "subscript",
    "callAsFunction",
    "dynamicallyCall",
    "appendInterpolation",
    "makeIterator",
    "next",
    "buildBlock",
    "buildExpression",
    "buildOptional",
    "buildEither",
    "buildArray",
    "buildPartialBlock",
    "buildFinalResult",
    "wrappedValue",
    "projectedValue",
    "dynamicallyCall",
    "deinit",
];

/// The names a unit declares (the metadata the graph adds to `names` is not one).
pub(super) fn declared(u: &Unit) -> Vec<&str> {
    u.names.iter().map(String::as_str).filter(|n| !n.starts_with('\u{1}')).collect()
}

pub(super) fn meta<'a>(u: &'a Unit, tag: &str) -> Option<&'a str> {
    u.names.iter().find_map(|n| n.strip_prefix(tag))
}

pub(super) fn has(u: &Unit, tag: &str) -> bool {
    u.names.iter().any(|n| n == tag)
}

/// `Type.member`'s owner and name, or `None` for a free function or a header.
pub(super) fn member_of(u: &Unit) -> Option<&str> {
    meta(u, SWIFT_META_IN)
}

/// The path of the type `name` is a member of, when code can only use it through a value (or the name) of that type.
/// `None` for what is used some other way: a free declaration, a top-level type, a subscript.
fn member_owner(u: &Unit, name: &str) -> Option<String> {
    if IMPLICIT.contains(&name) || operator_like(name) {
        return None;
    }
    match u.kind {
        UnitKind::Func => type_path(u),
        UnitKind::Class if meta(u, SWIFT_META_TYPE) == Some(name) => outer_path(&type_path(u)?),
        UnitKind::Class => type_path(u).filter(|_| u.refs.iter().any(|r| r.strip_prefix(SWIFT_META_HAS) == Some(name))),
        UnitKind::Stmt | UnitKind::Type => None,
    }
}

pub(super) fn operator_like(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '`')
}

/// One declaration of one file, or the whole of a file that does not split into declarations.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Node {
    pub(super) file: usize,
    /// `usize::MAX` for a file that is a single node.
    unit: usize,
}

struct World<'a> {
    files: Vec<&'a str>,
    entries: Vec<&'a CacheEntry>,
    /// Name -> the nodes that mention it.
    users: HashMap<&'a str, Vec<Node>>,
    /// Type name -> the member units of it (any file, extensions included).
    members: HashMap<&'a str, Vec<Node>>,
    /// Files the others reach by something other than a name: a module, a runtime lookup.
    coarse: HashMap<usize, Vec<usize>>,
    /// Name -> how many declarations introduce it (members of different types, free functions).
    declarations: HashMap<&'a str, usize>,
    /// Whether the files of one index can name the declarations of another (`Swift::visible`), computed once per pair:
    /// it reads the manifest's targets, and a wide change asks it for the same pairs over and over.
    visibility: std::cell::RefCell<HashMap<(usize, usize), bool>>,
    /// Which code can hold a value of a type, so that a member is only followed to code that can call it.
    holders: super::holders::Holders,
    /// Path of a type -> the nodes that may make a value of it, once asked.
    makers: std::cell::RefCell<HashMap<String, Option<std::rc::Rc<Vec<Node>>>>>,
}

use std::collections::HashMap;

impl<'a> World<'a> {
    fn units_of(&self, file: usize) -> Option<&'a [Unit]> {
        self.entries[file].units.as_deref()
    }

    fn unit(&self, n: Node) -> Option<&'a Unit> {
        self.units_of(n.file).and_then(|u| u.get(n.unit))
    }

    fn nodes_of(&self, file: usize) -> Vec<Node> {
        match self.units_of(file) {
            Some(units) => (0..units.len()).map(|unit| Node { file, unit }).collect(),
            None => vec![Node { file, unit: usize::MAX }],
        }
    }
}

/// What a file that does not split declares, read off its provided keys.
fn provided_names(ex: &trimtest_core::Extracted) -> Vec<String> {
    let mut out = Vec::new();
    for k in &ex.provides {
        let parts: Vec<&str> = k.split(':').collect();
        match parts.as_slice() {
            ["n" | "type" | "own" | "ext" | "xref", x] => out.push(x.to_string()),
            ["member" | "conf" | "xconf", a, b] => out.extend([a.to_string(), b.to_string()]),
            _ => {}
        }
    }
    out
}

/// The provided keys of a file whose changes can be followed declaration by declaration.
fn plain_provides(ex: &trimtest_core::Extracted) -> bool {
    ex.provides.iter().all(|k| ["n:", "type:", "own:", "ext:", "member:", "xref:", "conf:", "xconf:"].iter().any(|p| k.starts_with(p)))
}

impl Swift {
    pub(super) fn reach_units_of(&self, seeds: &[(&str, Option<&CacheEntry>)], graph: &BTreeMap<String, CacheEntry>) -> BTreeMap<String, Vec<(String, String)>> {
        let mut out = BTreeMap::new();
        if seeds.is_empty() || !seeds.iter().any(|(s, _)| ext(s) == "swift") {
            return out;
        }
        let (w, at) = self.build(graph);
        for (seed, old) in seeds {
            let r = self.reach_seed(&w, &at, seed, *old, graph);
            if let Some(r) = r {
                out.insert(seed.to_string(), r);
            }
        }
        out
    }

    fn reach_seed(&self, w: &World, at: &HashMap<&str, usize>, seed: &str, old: Option<&CacheEntry>, graph: &BTreeMap<String, CacheEntry>) -> Option<Vec<(String, String)>> {
        let old = old?;
        let entry = graph.get(seed)?;
        if ext(seed) != "swift" || !plain_provides(&entry.ex) || !plain_provides(&old.ex) {
            return None;
        }
        let basename = seed.rsplit('/').next().unwrap_or(seed);
        if basename == "main.swift" {
            return None;
        }
        let (Some(new), Some(old_units)) = (entry.units.as_deref(), old.units.as_deref()) else {
            // A file that does not split (a parse the grammar rejects) is one declaration: it changes whatever it
            // declares, by what it declared before and what it declares now.
            return self.reach_whole_file(w, at, seed, old, graph);
        };
        let old = old_units;
        // The change, declaration by declaration: what is new or different, and what is gone.
        let old_by_key: HashMap<&str, &Unit> = old.iter().map(|u| (u.key.as_str(), u)).collect();
        let new_by_key: HashMap<&str, &Unit> = new.iter().map(|u| (u.key.as_str(), u)).collect();
        let changed_new: Vec<&Unit> = new.iter().filter(|u| old_by_key.get(u.key.as_str()).is_none_or(|o| o.hash != u.hash)).collect();
        let gone: Vec<&Unit> = old.iter().filter(|u| !new_by_key.contains_key(u.key.as_str())).collect();
        if changed_new.is_empty() && gone.is_empty() {
            return None;
        }
        // A declaration that changed in place also counts as what it was (a renamed parameter, a changed signature).
        let changed_old: Vec<&Unit> = new.iter().filter_map(|u| old_by_key.get(u.key.as_str()).filter(|o| o.hash != u.hash).copied()).collect();

        // Something that runs without its name appearing cannot be followed by name.
        let mentioned_elsewhere = |name: &str, own: Option<Node>| w.users.get(name).is_some_and(|v| v.iter().any(|n| Some(*n) != own));
        let seed_at = at[seed];
        for u in changed_new.iter().chain(changed_old.iter()).chain(gone.iter()) {
            let own = new.iter().position(|x| std::ptr::eq(x, *u)).map(|unit| Node { file: seed_at, unit });
            if self.unfollowable(u, own, &mentioned_elsewhere) {
                return None;
            }
        }

        // Each changed declaration on its own: what it reaches is who mentions what it declares, and so on outward.
        let seeds: Vec<(&Unit, Option<Node>)> = changed_new
            .iter()
            .filter_map(|u| new.iter().position(|x| std::ptr::eq(x, *u)).map(|unit| (*u, Some(Node { file: seed_at, unit }))))
            .chain(changed_old.iter().chain(gone.iter()).map(|u| (*u, None)))
            .collect();
        let mut out: Vec<(usize, usize)> = Vec::new();
        let mut in_out: std::collections::HashSet<usize> = [seed_at].into_iter().collect();
        let mut held: HashMap<&str, std::collections::HashSet<usize, IdBuild>> = HashMap::new();
        for (u, node) in seeds {
            let mut walk = Walk::new(seed_at);
            match node {
                Some(n) => {
                    walk.changed = Some(n);
                    walk.reach(n, seed_at)
                }
                None => self.spread(w, &mut walk, u, seed_at, true),
            }
            self.structural(w, &mut walk, u, seed_at, node);
            self.close(w, &mut walk);
            // `run` is declared by many types: of the tests that reach some `run`, only those that can also hold a value
            // of this type do (they reach a unit that names the type).
            let ambiguous = declared(u).iter().any(|n| w.declarations.get(n).is_some_and(|c| *c > 1) || matches!(*n, "init" | "deinit"));
            let holder_type = match u.kind {
                UnitKind::Func if ambiguous => member_of(u),
                UnitKind::Class => meta(u, SWIFT_META_TYPE),
                _ => None,
            };
            // A value of a library type (`5`, `"a"`) is held without spelling the type.
            let holder_type = holder_type.filter(|_| type_path(u).is_some_and(|p| w.holders.is_declared(&p)));
            // Every member of a type asks the same question of the same file: the files that can hold one.
            let holders = holder_type.map(|owner| {
                held.entry(owner).or_insert_with(|| {
                    let mut holders = Walk::new(usize::MAX);
                    self.users_of(w, &mut holders, owner, seed_at);
                    self.close(w, &mut holders);
                    holders.seen_files
                })
            });
            for (f, p) in walk.order {
                let test = w.entries[f].ex.is_test;
                if f != seed_at && (!test || holders.as_ref().is_none_or(|h| h.contains(&f)) || walk.tainted_files.contains(&f)) && in_out.insert(f) {
                    out.push((f, p));
                }
            }
        }
        Some(out.into_iter().map(|(f, p)| (w.files[f].to_string(), w.files[p].to_string())).collect())
    }

    /// Every file with its declarations, who mentions what, and which files reach which by module or runtime lookup.
    fn build<'a>(&self, graph: &'a BTreeMap<String, CacheEntry>) -> (World<'a>, HashMap<&'a str, usize>) {
        let mut w = World {
            files: Vec::new(),
            entries: Vec::new(),
            users: HashMap::new(),
            members: HashMap::new(),
            coarse: HashMap::new(),
            declarations: HashMap::new(),
            visibility: Default::default(),
            holders: Default::default(),
            makers: Default::default(),
        };
        let mut at: HashMap<&str, usize> = HashMap::new();
        for (f, e) in graph {
            at.insert(f.as_str(), w.files.len());
            w.files.push(f.as_str());
            w.entries.push(e);
        }
        let own_types: std::collections::HashSet<&str> = w
            .entries
            .iter()
            .filter_map(|e| e.units.as_ref())
            .flatten()
            .filter(|u| u.kind == UnitKind::Class && !u.refs.iter().any(|r| r == SWIFT_META_EXT))
            .filter_map(|u| meta(u, SWIFT_META_TYPE))
            .collect();
        for (fi, e) in w.entries.iter().enumerate() {
            if ext(w.files[fi]) != "swift" {
                continue;
            }
            match &e.units {
                Some(units) => {
                    for (ui, u) in units.iter().enumerate() {
                        let n = Node { file: fi, unit: ui };
                        for d in declared(u) {
                            *w.declarations.entry(d).or_default() += 1;
                        }
                        let weak: std::collections::HashSet<&str> = u.refs.iter().filter_map(|r| r.strip_prefix(SWIFT_META_WEAK)).collect();
                        for r in u.refs.iter().filter(|r| !r.starts_with('\u{1}') && !weak.contains(r.as_str())) {
                            w.users.entry(r.as_str()).or_default().push(n);
                        }
                        // `X.init` uses the initializers of `X` by its name, unless `X` stands for another type.
                        let stands_in = |x: &str| x != "self" && x != "super" && !own_types.contains(x);
                        if weak.contains("init") && u.refs.iter().filter_map(|r| r.strip_prefix(SWIFT_META_INIT_OF)).any(stands_in) {
                            w.users.entry("init").or_default().push(n);
                        }
                        if u.kind == UnitKind::Func {
                            if let Some(owner) = member_of(u) {
                                w.members.entry(owner).or_default().push(n);
                            }
                        }
                    }
                }
                None => {
                    let n = Node { file: fi, unit: usize::MAX };
                    for i in e.ex.imports.iter().filter_map(|i| i.strip_prefix("sym:")) {
                        w.users.entry(i).or_default().push(n);
                    }
                }
            }
        }

        w.holders = super::holders::Holders::new(&w.entries);

        // Files reached by a module or a runtime lookup rather than a name.
        let mut idx = Index::default();
        for (f, e) in graph {
            idx.files.insert(f.clone());
            for sym in &e.ex.provides {
                idx.provides.entry(sym.clone()).or_default().push(f.clone());
            }
        }
        for (fi, e) in w.entries.iter().enumerate() {
            for spec in e.ex.imports.iter().filter(|s| !s.starts_with("sym:") && s.as_str() != trimtest_core::adapter::ANY_SPEC && s.as_str() != trimtest_core::adapter::ANY_UNBUILT_SPEC) {
                for target in self.resolve(w.files[fi], spec, &idx) {
                    if let Some(&t) = at.get(target.as_str()) {
                        if t != fi {
                            w.coarse.entry(t).or_default().push(fi);
                        }
                    }
                }
            }
        }

        (w, at)
    }

    /// A file that does not split into declarations changes whatever it declares: what it declared before and what it
    /// declares now, as names.
    fn reach_whole_file(&self, w: &World, at: &HashMap<&str, usize>, seed: &str, old: &CacheEntry, graph: &BTreeMap<String, CacheEntry>) -> Option<Vec<(String, String)>> {
        let seed_at = *at.get(seed)?;
        let (mut top, mut members, mut types): (std::collections::BTreeSet<String>, std::collections::BTreeSet<String>, std::collections::BTreeSet<String>) = Default::default();
        for ex in [&graph[seed].ex, &old.ex] {
            for k in &ex.provides {
                if let Some(("type" | "ext", n)) = k.split_once(':') {
                    types.insert(n.to_string());
                    top.insert(n.to_string());
                }
            }
            top.extend(provided_names(ex));
        }
        for u in graph[seed].units.iter().flatten().chain(old.units.iter().flatten()) {
            for n in declared(u).into_iter().map(String::from) {
                match (member_of(u), u.kind) {
                    (Some(owner), UnitKind::Func) => {
                        types.insert(owner.to_string());
                        members.insert(n.clone());
                        if matches!(n.as_str(), "init" | "deinit") {
                            top.insert(owner.to_string());
                        }
                    }
                    _ => {
                        top.insert(n);
                    }
                }
            }
        }
        let (top, members, types): (Vec<&str>, Vec<&str>, Vec<&str>) =
            (top.iter().map(String::as_str).collect(), members.iter().map(String::as_str).collect(), types.iter().map(String::as_str).collect());
        let own = w.nodes_of(seed_at);
        Some(self.names_reach(w, seed_at, &top, &members, &types, &own).into_iter().map(|(f, p)| (w.files[f].to_string(), w.files[p].to_string())).collect())
    }

    /// What changing the declarations named `top` (and the members named `members`, of `types`) reaches. A member name is
    /// spelled by whoever calls any member of that name: of the tests that do, only those that can hold a value of one of
    /// the types do. `own` are nodes that are changed already.
    fn names_reach(&self, w: &World, seed_at: usize, top: &[&str], members: &[&str], types: &[&str], own: &[Node]) -> Vec<(usize, usize)> {
        let fresh = |seed_file: usize| {
            let mut walk = Walk::new(seed_file);
            walk.seen_nodes.extend(own.iter().map(|n| (*n, true)));
            walk
        };
        let mut walk = fresh(seed_at);
        for name in top.iter().chain(types) {
            self.users_of(w, &mut walk, name, seed_at);
        }
        self.coarse_importers(w, &mut walk, seed_at);
        self.close(w, &mut walk);
        let mut by_member = fresh(seed_at);
        for name in members {
            self.users_of(w, &mut by_member, name, seed_at);
        }
        self.close(w, &mut by_member);
        let mut holders = fresh(usize::MAX);
        for t in types {
            self.users_of(w, &mut holders, t, seed_at);
        }
        self.close(w, &mut holders);
        let mut out = walk.order;
        let seen: std::collections::HashSet<usize> = out.iter().map(|(f, _)| *f).chain([seed_at]).collect();
        out.extend(by_member.order.into_iter().filter(|(f, _)| !seen.contains(f) && (!w.entries[*f].ex.is_test || holders.seen_files.contains(f) || by_member.tainted_files.contains(f))));
        out.retain(|(f, _)| *f != seed_at);
        out
    }

    /// Spread the reached declarations outward until nothing new is reached.
    fn close(&self, w: &World, state: &mut Walk) {
        while let Some((n, taint)) = state.queue.pop() {
            state.taint = taint;
            let from = n.file;
            match w.unit(n) {
                Some(u) => self.spread(w, state, u, from, state.changed == Some(n)),
                None => {
                    // A nested type is used through the one around it, which is a name of its own.
                    let ex = &w.entries[n.file].ex;
                    let nested = |name: &str| ex.provides.iter().any(|k| k.strip_prefix("type:") == Some(name)) && !ex.provides.iter().any(|k| k.strip_prefix("n:") == Some(name));
                    for name in provided_names(ex).into_iter().filter(|n| !nested(n)) {
                        self.users_of(w, state, &name, from);
                    }
                }
            }
            self.coarse_importers(w, state, from);
        }
        state.taint = false;
    }

    /// Does this changed declaration run without anyone naming it, so that the walk by name would miss a user?
    fn unfollowable(&self, u: &Unit, own: Option<Node>, mentioned: &dyn Fn(&str, Option<Node>) -> bool) -> bool {
        let names = declared(u);
        if has(u, SWIFT_META_ATTR) || has(u, SWIFT_META_PROTOCOL) {
            return true;
        }
        match u.kind {
            UnitKind::Stmt | UnitKind::Type => names.is_empty(),
            UnitKind::Class => names.is_empty(),
            UnitKind::Func => {
                let Some(name) = names.first().copied() else { return true };
                if IMPLICIT.contains(&name) || operator_like(name) {
                    return true;
                }
                // A member nothing mentions, of a type that conforms to something, extends something, or is marked:
                // a framework may call it (`description`, `body`, `run`, `hash(into:)`).
                has(u, SWIFT_META_RISKY) && !mentioned(name, own)
            }
        }
    }

    /// The nodes that mention `name` become reached (those that can see a declaration of `from`).
    fn users_of(&self, w: &World, state: &mut Walk, name: &str, from: usize) {
        // Whoever mentions `name` and can see `from` is reached once; asking again from the same file (as every
        // declaration of that name does) reaches nobody new, and the users of a common name are many.
        self.reach_users(w, state, w.users.get(name).map(Vec::as_slice).unwrap_or_default(), from);
    }

    /// The nodes that mention the member `name` of the type at `owner` and can hold a value of that type become reached.
    fn callers_of(&self, w: &World, state: &mut Walk, name: &str, owner: &str, from: usize) {
        let all = w.users.get(name).map(Vec::as_slice).unwrap_or_default();
        match w.holders.callers(name, owner, all, |n| w.unit(n)) {
            Callers::All => self.reach_users(w, state, all, from),
            Callers::Only(some, library) => {
                self.reach_users(w, state, &some, from);
                // Whatever runs it had to make the value first, and that spells the type.
                if library {
                    self.type_users(w, state, owner, from);
                }
            }
        }
    }

    /// Who may make a value of the type at `path`: that runs its initializers and what its stored properties start as.
    /// Code that only states the type, or names a static member, does not.
    fn makers(&self, w: &World, state: &mut Walk, path: &str, from: usize) {
        if !w.holders.made_by_name(path) {
            return self.type_users(w, state, path, from);
        }
        let name = path.rsplit('.').next().unwrap_or(path);
        let some = w.makers.borrow_mut().entry(path.to_string()).or_default().clone();
        let some = some.unwrap_or_else(|| {
            let all = w.users.get(name).map(Vec::as_slice).unwrap_or_default();
            let spelled = match path.rsplit_once('.').map(|(outer, _)| w.holders.callers(name, outer, all, |n| w.unit(n))) {
                Some(Callers::Only(some, false)) => some.to_vec(),
                _ => all.to_vec(),
            };
            let states = |n: &Node| w.unit(*n).is_some_and(|u| u.refs.iter().any(|r| r.strip_prefix(SWIFT_META_STATED) == Some(name)));
            std::rc::Rc::new(spelled.into_iter().filter(|n| !states(n)).collect::<Vec<Node>>())
        });
        w.makers.borrow_mut().insert(path.to_string(), Some(some.clone()));
        self.reach_users(w, state, &some, from);
    }

    /// Who uses the type at `path` by its name. A nested type is spelled through the one around it, or inside it.
    fn type_users(&self, w: &World, state: &mut Walk, path: &str, from: usize) {
        match path.rsplit_once('.') {
            Some((outer, name)) => self.callers_of(w, state, name, outer, from),
            None => self.users_of(w, state, path, from),
        }
    }

    fn reach_users(&self, w: &World, state: &mut Walk, users: &[Node], from: usize) {
        if users.is_empty() || !state.asked.insert((users.as_ptr() as usize, from, state.taint)) {
            return;
        }
        // Each ask reaches the users that can see `from` and drops them from what is left to reach: a user that is
        // reached stays reached (at this taint), so a later ask from another file only has the rest to look at.
        let key = (users.as_ptr() as usize, state.taint);
        let mut pending = state.pending.remove(&key).unwrap_or_else(|| users.to_vec());
        pending.retain(|&n| {
            if n.file == from || self.visible_cached(w, n.file, from) {
                state.reach(n, from);
                false
            } else {
                true
            }
        });
        state.pending.insert(key, pending);
    }

    fn visible_cached(&self, w: &World, to: usize, from: usize) -> bool {
        if let Some(v) = w.visibility.borrow().get(&(to, from)) {
            return *v;
        }
        let v = self.visible(w.files[to], w.files[from]);
        w.visibility.borrow_mut().insert((to, from), v);
        v
    }

    /// A declaration is used by whoever mentions a name it declares; an initializer or deinitializer is also used by
    /// whoever names its type.
    fn spread(&self, w: &World, state: &mut Walk, u: &Unit, from: usize, changed: bool) {
        // What is `private` or `fileprivate` can only be named in its own file.
        let own_file_only = has(u, SWIFT_META_PRIVATE);
        let header = if u.kind == UnitKind::Class { meta(u, SWIFT_META_TYPE) } else { None };
        for name in declared(u) {
            // The protocols an extension adds are declared by it only when the extension itself changed.
            if !changed && header.is_some_and(|t| t != name) && member_owner(u, name).is_none() && !IMPLICIT.contains(&name) {
                continue;
            }
            // A type that is only reached is as it was: what differs is what making a value of it runs.
            if let Some(path) = type_path(u).filter(|_| !changed && header == Some(name) && !own_file_only) {
                self.makers(w, state, &path, from);
                continue;
            }
            if own_file_only {
                for &n in w.users.get(name).map(Vec::as_slice).unwrap_or_default() {
                    if n.file == from {
                        state.reach(n, from);
                    }
                }
            } else {
                match member_owner(u, name) {
                    Some(owner) => self.callers_of(w, state, name, &owner, from),
                    None => self.users_of(w, state, name, from),
                }
            }
        }
        // `.init(...)` constructs the type without its name.
        if let Some(t) = type_path(u).filter(|_| header.is_some() && !own_file_only) {
            self.callers_of(w, state, "init", &t, from);
        }
        if u.kind == UnitKind::Func && declared(u).iter().any(|n| matches!(*n, "init" | "deinit")) {
            if let Some(owner) = type_path(u) {
                self.makers(w, state, &owner, from);
            }
        }
    }

    /// What a changed declaration also changes in the type around it: a changed header (a superclass, a conformance, a
    /// stored property) or initializer is what every member runs in. Nodes only reached through a mention do not do
    /// this: what they mention is named where the members use it.
    fn structural(&self, w: &World, state: &mut Walk, u: &Unit, from: usize, node: Option<Node>) {
        match u.kind {
            UnitKind::Func => {
                if let Some(owner) = member_of(u).filter(|_| declared(u).iter().any(|n| matches!(*n, "init" | "deinit"))) {
                    for &m in w.members.get(owner).into_iter().flatten() {
                        state.reach(m, from);
                    }
                }
            }
            UnitKind::Class => {
                if let Some(t) = meta(u, SWIFT_META_TYPE) {
                    for &m in w.members.get(t).into_iter().flatten() {
                        state.reach(m, from);
                    }
                    // Types and members nested in this one, in the same file.
                    if let (Some(n), Some(units)) = (node, w.units_of(from)) {
                        let key = u.key.trim_start_matches("class:");
                        for (ui, o) in units.iter().enumerate() {
                            if o.key.trim_start_matches("class:").starts_with(&format!("{key}.")) {
                                state.reach(Node { file: n.file, unit: ui }, from);
                            }
                        }
                    }
                }
            }
            UnitKind::Stmt | UnitKind::Type => {}
        }
    }

    /// Files that reach `file` by a module or a runtime lookup depend on all of it.
    fn coarse_importers(&self, w: &World, state: &mut Walk, file: usize) {
        let before = std::mem::replace(&mut state.taint, true);
        for &g in w.coarse.get(&file).into_iter().flatten() {
            if state.seen_files.insert(g) {
                state.order.push((g, file));
            }
            for n in w.nodes_of(g) {
                state.reach(n, file);
            }
        }
        state.taint = before;
    }
}

/// A multiplicative hasher for the small integer keys of a walk, which hashes every node it reaches: the default
/// SipHash is the larger part of the time once the walk itself does no repeated work.
#[derive(Default, Clone, Copy)]
struct IdHasher(u64);

impl std::hash::Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(*b as u64);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
    fn write_u8(&mut self, n: u8) {
        self.write_u64(n as u64);
    }
}

type IdBuild = std::hash::BuildHasherDefault<IdHasher>;

struct Walk {
    /// The declaration that changed.
    changed: Option<Node>,
    /// Reached nodes, and whether each was reached through a module or a runtime lookup rather than by a name.
    seen_nodes: HashMap<Node, bool, IdBuild>,
    seen_files: std::collections::HashSet<usize, IdBuild>,
    /// Files with a node that was.
    tainted_files: std::collections::HashSet<usize, IdBuild>,
    order: Vec<(usize, usize)>,
    queue: Vec<(Node, bool)>,
    /// Whether what is reached now comes through such a hop.
    taint: bool,
    /// The `(users of a name, from file, taint)` asks already answered.
    asked: std::collections::HashSet<(usize, usize, bool), IdBuild>,
    /// The users of a name (by its list, and the taint) not reached yet.
    pending: HashMap<(usize, bool), Vec<Node>, IdBuild>,
}

impl Walk {
    fn new(seed_file: usize) -> Walk {
        Walk {
            changed: None,
            seen_nodes: Default::default(),
            seen_files: std::iter::once(seed_file).collect(),
            tainted_files: Default::default(),
            order: Vec::new(),
            queue: Vec::new(),
            taint: false,
            asked: Default::default(),
            pending: Default::default(),
        }
    }

    fn reach(&mut self, n: Node, from: usize) {
        let taint = self.taint;
        if self.seen_nodes.get(&n).is_some_and(|t| *t || !taint) {
            return;
        }
        self.seen_nodes.insert(n, taint);
        if taint {
            self.tainted_files.insert(n.file);
        }
        if self.seen_files.insert(n.file) {
            self.order.push((n.file, from));
        }
        self.queue.push((n, taint));
    }
}
