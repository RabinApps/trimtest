//! Which code can hold a value of a Swift type.
//!
//! A member is spelled by its name alone, and names repeat: `best` is a member of one enum and a local variable of a
//! hundred functions. Following the name to all of them reaches most of a large package from any edit (issue 106).
//!
//! Code that uses a member of `T` has an expression of type `T`, and Swift states the types of what a declaration
//! exposes: a function spells what it takes and returns, a stored property spells its type or is initialized by an
//! expression that names where the value comes from. So the types an expression can have follow from the names around
//! it: the types it spells, the types in the interface of the declarations it names (a member counts only if its owner
//! is one of the types held already), the types those carry in turn (what they inherit, their subscripts), and so on.
//! Code whose names never lead to `T` cannot use a member of `T`.
//!
//! A call through a protocol or a superclass runs the member without a trace of `T`; those count as receivers too.
//! Where this cannot see a type in full (an unknown protocol of a library, a macro, a file that does not split, an
//! extension of a library type), everyone who spells the name counts.

use super::reach::{declared, has, operator_like, Node, IMPLICIT};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use trimtest_core::map::CacheEntry;
use trimtest_core::{Unit, UnitKind};
use trimtest_graph::{SWIFT_META_ASSOC, SWIFT_META_EXT, SWIFT_META_HAS, SWIFT_META_INH, SWIFT_META_MACRO, SWIFT_META_MEM, SWIFT_META_PROTOCOL, SWIFT_META_SEALED, SWIFT_META_SIG};

/// Protocols, raw types and classes of the system libraries, with every member they call on a conforming type. A library
/// type that is not here may call any member.
const KNOWN: &[(&str, &[&str])] = &[
    ("Sendable", &[]),
    ("AnyObject", &[]),
    ("Copyable", &[]),
    ("Equatable", &[]),
    ("Hashable", &["hash", "hashValue"]),
    ("Comparable", &[]),
    ("Error", &["localizedDescription"]),
    ("LocalizedError", &["errorDescription", "failureReason", "recoverySuggestion", "helpAnchor", "localizedDescription"]),
    ("Codable", &["encode", "init"]),
    ("Encodable", &["encode"]),
    ("Decodable", &["init"]),
    ("CodingKey", &["stringValue", "intValue", "description", "debugDescription", "init"]),
    ("CustomStringConvertible", &["description"]),
    ("CustomDebugStringConvertible", &["debugDescription"]),
    ("CaseIterable", &["allCases"]),
    ("Identifiable", &["id"]),
    ("String", &["rawValue", "hash", "hashValue", "init"]),
    ("Int", &["rawValue", "hash", "hashValue", "init"]),
    ("Int32", &["rawValue", "hash", "hashValue", "init"]),
    ("UInt8", &["rawValue", "hash", "hashValue", "init"]),
    ("UInt32", &["rawValue", "hash", "hashValue", "init"]),
];

/// The ones of `KNOWN` with an associated type that the compiler infers from a member.
const KNOWN_ASSOCIATED: &[&str] = &["Identifiable"];

/// A name or the path of a type, interned.
type Id = u32;

/// A declaration, as code that names it sees it.
struct Decl {
    name: Id,
    /// The type it is a member of; `None` when any code that spells the name can use it.
    owner: Option<Id>,
    /// The names its interface mentions, or the type it declares.
    exposes: Rc<[Id]>,
}

/// What is known about a type, over all its headers.
#[derive(Default)]
struct TypeFacts {
    /// Declared here, not only extended.
    declared: bool,
    sealed: bool,
    /// A macro may add members or conformances to it.
    macros: bool,
    protocol: bool,
    /// Declared in a file that does not split, so its members are not known.
    unsplit: bool,
    /// A library type conforms to it, so any value may be one.
    open: bool,
    associated: bool,
    /// Types of the project, or names of library ones.
    inherits: HashSet<Id>,
    derived: HashSet<Id>,
    /// The names of its stored properties, cases, requirements and functions.
    members: HashSet<Id>,
    /// What holding a value of it gives without spelling a member: what it inherits, its subscripts, what generic code
    /// gets at through an inferred associated type.
    carries: Vec<Rc<[Id]>>,
    /// Its members, as positions in `Holders::decls`.
    decls: Vec<usize>,
}

/// Who can use a member of a type.
#[derive(Clone)]
pub(super) enum Callers {
    /// Everyone who spells its name.
    All,
    /// These of them. With `true`, a library may also call it on any value of the type, so whoever makes one counts.
    Only(Rc<Vec<Node>>, bool),
}

#[derive(Default)]
pub(super) struct Holders {
    ids: HashMap<String, Id>,
    types: HashMap<Id, TypeFacts>,
    /// Simple name -> the types declared under it.
    named_types: HashMap<Id, Vec<Id>>,
    decls: Vec<Decl>,
    by_name: HashMap<Id, Vec<usize>>,
    /// Names every expression may lead to: what operators and the subscripts of library types return.
    always: HashSet<Id>,
    held: RefCell<HashMap<Node, Rc<HashSet<Id>>>>,
    callers: RefCell<HashMap<(Id, Id), Callers>>,
}

/// The path of a type (`Outer.Inner`) as a key spells it: no `ext`, no conditional branch (`if#1.b0`), no generics.
fn path_of(key: &str) -> String {
    let mut depth = 0;
    let plain: String = key
        .chars()
        .filter(|c| {
            depth += (*c == '<') as i32;
            let keep = depth == 0;
            depth -= (*c == '>') as i32;
            keep
        })
        .collect();
    let is_branch = |p: &str| p.starts_with("if#") || p.strip_prefix('b').is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
    let parts: Vec<&str> = plain.split('.').map(|p| p.strip_prefix("ext ").unwrap_or(p).trim()).filter(|p| !is_branch(p)).collect();
    parts.join(".")
}

fn without_counter(key: &str) -> &str {
    match key.rsplit_once('#') {
        Some((k, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => k,
        _ => key,
    }
}

/// The path of the type a unit is the header of, or a member of.
pub(super) fn type_path(u: &Unit) -> Option<String> {
    let key = without_counter(&u.key);
    match u.kind {
        UnitKind::Class => key.strip_prefix("class:").map(path_of),
        UnitKind::Func => {
            let owner = key.strip_suffix(*declared(u).first()?)?;
            let owner = path_of(owner.strip_suffix("var:").unwrap_or(owner).strip_suffix('.')?);
            (!owner.is_empty()).then_some(owner)
        }
        UnitKind::Stmt | UnitKind::Type => None,
    }
}

/// The path of the type around the one at `path`.
pub(super) fn outer_path(path: &str) -> Option<String> {
    path.rsplit_once('.').map(|(outer, _)| outer.to_string())
}

fn with<'a>(u: &'a Unit, prefix: &'static str) -> impl Iterator<Item = &'a str> {
    u.refs.iter().filter_map(move |r| r.strip_prefix(prefix))
}

fn flag(u: &Unit, tag: &str) -> bool {
    u.refs.iter().any(|r| r == tag)
}

impl Holders {
    pub(super) fn new(entries: &[&CacheEntry]) -> Holders {
        let mut h = Holders::default();
        let units = || entries.iter().filter_map(|e| e.units.as_ref()).flatten();
        // The types, then who inherits from whom, then what each declaration exposes: each needs the one before.
        units().for_each(|u| h.add_type(u));
        entries.iter().filter(|e| e.units.is_none()).for_each(|e| h.add_unsplit_types(e));
        units().for_each(|u| h.add_facts(u));
        entries.iter().filter(|e| e.units.is_none()).for_each(|e| h.add_unsplit_facts(e));
        h.mark_aliased_extensions(units());
        let bases: Vec<(Id, Id)> = h.types.iter().flat_map(|(t, f)| f.inherits.iter().map(|i| (*i, *t))).collect();
        for (base, t) in bases {
            if let Some(f) = h.types.get_mut(&base) {
                f.derived.insert(t);
            }
        }
        // A library type that conforms to a protocol of the project makes a value of it out of anything.
        let library: Vec<Id> = h.types.values().filter(|f| !f.declared).flat_map(|f| f.inherits.iter().copied()).collect();
        for t in h.closed_over(library, |f| &f.inherits) {
            if let Some(f) = h.types.get_mut(&t) {
                f.open = true;
            }
        }
        units().for_each(|u| h.add_interface(u));
        entries.iter().filter(|e| e.units.is_none()).for_each(|e| h.add_unsplit_interface(e));
        h
    }

    fn id(&mut self, name: &str) -> Id {
        if let Some(i) = self.ids.get(name) {
            return *i;
        }
        let next = self.ids.len() as Id;
        self.ids.insert(name.to_string(), next);
        next
    }

    /// Paths and names are told apart: a top-level type `T` has the path `/T`.
    fn path_id(&mut self, path: &str) -> Id {
        self.id(&format!("/{path}"))
    }

    fn known_path(&self, path: &str) -> Option<Id> {
        self.ids.get(&format!("/{path}")).copied()
    }

    fn ids<'a>(&mut self, names: impl Iterator<Item = &'a str>) -> Rc<[Id]> {
        names.map(|n| self.id(n)).collect::<Vec<Id>>().into()
    }

    /// The types `name` can stand for: the project's, or the library's when there are none.
    fn resolve(&mut self, name: &str) -> Vec<Id> {
        let id = self.id(name);
        self.named_types.get(&id).cloned().unwrap_or_else(|| vec![id])
    }

    fn declare_type(&mut self, path: &str) -> Id {
        let t = self.path_id(path);
        let f = self.types.entry(t).or_default();
        if !std::mem::replace(&mut f.declared, true) {
            let name = self.id(path.rsplit('.').next().unwrap_or(path));
            self.named_types.entry(name).or_default().push(t);
        }
        t
    }

    fn add_type(&mut self, u: &Unit) {
        if u.kind == UnitKind::Class && !flag(u, SWIFT_META_EXT) {
            if let Some(path) = type_path(u) {
                self.declare_type(&path);
            }
        }
    }

    fn add_facts(&mut self, u: &Unit) {
        let Some(path) = type_path(u) else { return };
        let t = self.path_id(&path);
        let inherits: Vec<Id> = with(u, SWIFT_META_INH).flat_map(|n| self.resolve(n)).collect();
        let members = if u.kind == UnitKind::Func { self.ids(declared(u).into_iter()) } else { self.ids(with(u, SWIFT_META_HAS)) };
        let f = self.types.entry(t).or_default();
        f.members.extend(members.iter().copied());
        f.inherits.extend(inherits.into_iter().filter(|i| *i != t));
        if u.kind == UnitKind::Class {
            f.sealed |= flag(u, SWIFT_META_SEALED);
            f.macros |= flag(u, SWIFT_META_MACRO);
            f.associated |= flag(u, SWIFT_META_ASSOC);
            f.protocol |= has(u, SWIFT_META_PROTOCOL);
        }
        // `struct Outer.Inner` is a member of `Outer`.
        if let (UnitKind::Class, Some(outer)) = (u.kind, outer_path(&path)) {
            let (outer, name) = (self.path_id(&outer), self.id(path.rsplit('.').next().unwrap_or_default()));
            self.types.entry(outer).or_default().members.insert(name);
        }
    }

    fn unsplit_types(e: &CacheEntry) -> impl Iterator<Item = &str> {
        e.ex.provides.iter().filter_map(|k| k.strip_prefix("type:"))
    }

    fn named_by(e: &CacheEntry) -> impl Iterator<Item = &str> {
        e.ex.imports.iter().filter_map(|i| i.strip_prefix("sym:"))
    }

    fn add_unsplit_types(&mut self, e: &CacheEntry) {
        for name in Self::unsplit_types(e) {
            let t = self.declare_type(name);
            self.types.entry(t).or_default().unsplit = true;
        }
    }

    /// A type declared in a file that does not split may derive from anything the file names.
    fn add_unsplit_facts(&mut self, e: &CacheEntry) {
        let named: Vec<Id> = Self::named_by(e).flat_map(|n| self.resolve(n)).collect();
        let bases: Vec<Id> = named.into_iter().filter(|t| self.types.get(t).is_some_and(|f| f.declared && !f.sealed)).collect();
        for name in Self::unsplit_types(e) {
            for t in self.resolve(name) {
                self.types.entry(t).or_default().inherits.extend(bases.iter().copied().filter(|b| *b != t));
            }
        }
        for key in &e.ex.provides {
            match key.split(':').collect::<Vec<_>>().as_slice() {
                ["conf", p, t] => {
                    let bases = self.resolve(p);
                    for t in self.resolve(t) {
                        self.types.entry(t).or_default().inherits.extend(bases.iter().copied().filter(|b| *b != t));
                    }
                }
                ["member", m, t] => {
                    let m = self.id(m);
                    for t in self.resolve(t) {
                        self.types.entry(t).or_default().members.insert(m);
                    }
                }
                _ => {}
            }
        }
    }

    /// `extension Alias: P` extends what the alias stands for: whatever the alias mentions may conform to anything.
    fn mark_aliased_extensions<'u>(&mut self, units: impl Iterator<Item = &'u Unit>) {
        let unknown: HashSet<Id> = {
            let paths: Vec<Id> = self.types.iter().filter(|(_, f)| !f.declared).map(|(t, _)| *t).collect();
            let of: HashSet<&str> = self.ids.iter().filter(|(_, i)| paths.contains(i)).flat_map(|(p, _)| p.trim_start_matches('/').split('.')).collect();
            let of: Vec<String> = of.into_iter().map(String::from).collect();
            of.iter().map(|n| self.id(n)).collect()
        };
        for u in units.filter(|u| u.kind != UnitKind::Func) {
            let aliased: Vec<&str> = if u.kind == UnitKind::Stmt {
                let names = declared(u);
                if names.iter().any(|n| self.ids.get(*n).is_some_and(|i| unknown.contains(i))) {
                    u.refs.iter().map(String::as_str).filter(|r| !r.starts_with('\u{1}')).collect()
                } else {
                    Vec::new()
                }
            } else {
                with(u, SWIFT_META_MEM).filter_map(|r| r.split_once(':')).filter(|(n, _)| self.ids.get(*n).is_some_and(|i| unknown.contains(i))).map(|(_, x)| x).collect()
            };
            let aliased: Vec<Id> = aliased.into_iter().flat_map(|x| self.resolve(x)).collect();
            for t in aliased {
                if let Some(f) = self.types.get_mut(&t) {
                    f.macros = true;
                }
            }
        }
    }

    fn add_decl(&mut self, d: Decl) {
        let at = self.decls.len();
        self.by_name.entry(d.name).or_default().push(at);
        if let Some(f) = d.owner.and_then(|o| self.types.get_mut(&o)) {
            f.decls.push(at);
        }
        self.decls.push(d);
    }

    /// `t` when a use of its members needs a value of it: not for a library type, nor for one any value may be.
    fn owner(&self, t: Id) -> Option<Id> {
        self.types.get(&t).is_some_and(|f| f.declared && !f.open).then_some(t)
    }

    /// What code that names a declaration of `u` can get hold of.
    fn add_interface(&mut self, u: &Unit) {
        let signature = self.ids(with(u, SWIFT_META_SIG));
        let path = type_path(u);
        let of = path.as_ref().map(|p| self.path_id(p));
        match u.kind {
            UnitKind::Stmt | UnitKind::Type => {
                let exposes = self.ids(u.refs.iter().map(String::as_str).filter(|r| !r.starts_with('\u{1}')));
                for name in declared(u) {
                    let name = self.id(name);
                    self.add_decl(Decl { name, owner: None, exposes: exposes.clone() });
                }
            }
            UnitKind::Func => {
                let names = declared(u);
                let owner = of.and_then(|t| self.owner(t));
                // `x[0]` names only `x`, and `T(...)` only `T`.
                let implicit = names.iter().any(|n| IMPLICIT.contains(n) || *n == "init");
                if names.iter().any(|n| operator_like(n)) {
                    // `a + b` names neither the operator nor what it returns.
                    let own = path.as_ref().and_then(|p| p.rsplit('.').next()).map(|n| self.id(n));
                    self.always.extend(signature.iter().copied().filter(|x| Some(*x) != own));
                } else if let Some(t) = of.filter(|t| implicit || self.infers_associated_types(*t)) {
                    self.carry(t, signature.clone());
                }
                for name in names {
                    let name = self.id(name);
                    self.add_decl(Decl { name, owner, exposes: signature.clone() });
                }
            }
            UnitKind::Class => {
                let (Some(t), Some(path)) = (of, path) else { return };
                let (owner, infers) = (self.owner(t), self.infers_associated_types(t));
                let mut members: HashMap<&str, Vec<&str>> = HashMap::new();
                for (name, x) in with(u, SWIFT_META_MEM).filter_map(|r| r.split_once(':')) {
                    members.entry(name).or_default().push(x);
                }
                for (name, uses) in members {
                    let exposes = self.ids(uses.into_iter());
                    if infers || IMPLICIT.contains(&name) || name == "init" {
                        self.carry(t, exposes.clone());
                    }
                    let name = self.id(name);
                    self.add_decl(Decl { name, owner, exposes });
                }
                if !self.types[&t].declared {
                    return;
                }
                self.carry(t, signature);
                // Its name stands for it: anywhere, or where the type around it is known. Its members are written inside
                // that one and use what it declares.
                let outer = outer_path(&path).map(|o| self.path_id(&o));
                if let Some(o) = outer {
                    self.carry(t, [o].into());
                }
                if !flag(u, SWIFT_META_EXT) {
                    let name = self.id(path.rsplit('.').next().unwrap_or(&path));
                    let owner = outer.and_then(|o| self.owner(o));
                    self.add_decl(Decl { name, owner, exposes: [t].into() });
                }
            }
        }
    }

    /// What a file that does not split declares may come from anything it names.
    fn add_unsplit_interface(&mut self, e: &CacheEntry) {
        let own: Vec<Id> = Self::unsplit_types(e).flat_map(|n| self.resolve(n)).collect();
        let exposes: Rc<[Id]> = Self::named_by(e).map(|n| self.id(n)).chain(own.iter().copied()).collect::<Vec<Id>>().into();
        for t in own {
            self.carry(t, exposes.clone());
        }
        // A nested type is reached through the one around it, which exposes it with the rest.
        let provided: HashSet<&str> = e.ex.provides.iter().filter(|k| !k.starts_with("type:")).flat_map(|k| k.split(':').skip(1)).collect();
        for name in provided {
            let name = self.id(name);
            self.add_decl(Decl { name, owner: None, exposes: exposes.clone() });
        }
    }

    /// Holding a value of `t` also gives `names`. Nobody has to spell a library type to hold one.
    fn carry(&mut self, t: Id, names: Rc<[Id]>) {
        match self.types.get_mut(&t) {
            Some(f) if f.declared && !f.open => f.carries.push(names),
            _ => self.always.extend(names.iter().copied()),
        }
    }

    fn closed_over<'s>(&'s self, start: impl IntoIterator<Item = Id>, next: impl Fn(&'s TypeFacts) -> &'s HashSet<Id>) -> HashSet<Id> {
        let mut queue: Vec<Id> = start.into_iter().collect();
        let mut seen: HashSet<Id> = queue.iter().copied().collect();
        while let Some(n) = queue.pop() {
            queue.extend(self.types.get(&n).map(&next).into_iter().flatten().copied().filter(|x| seen.insert(*x)));
        }
        seen
    }

    /// The members a library type calls, `None` for one this does not know.
    fn known(&self, t: Id) -> Option<&'static [&'static str]> {
        KNOWN.iter().find(|(k, _)| self.ids.get(*k) == Some(&t)).map(|(_, req)| *req)
    }

    /// Can generic code reach the members of `t` through an associated type nobody spells?
    fn infers_associated_types(&self, t: Id) -> bool {
        self.closed_over([t], |f| &f.inherits).into_iter().any(|x| match self.types.get(&x) {
            Some(f) if f.declared => f.associated || f.macros || f.unsplit,
            _ => x != t && (self.known(x).is_none() || KNOWN_ASSOCIATED.iter().any(|k| self.ids.get(*k) == Some(&x))),
        })
    }

    /// The types whose value a use of `owner.name` can go through, and whether a library can call it too. `None` when it
    /// can go through anything.
    fn receivers(&self, name: &str, name_id: Id, owner: Id) -> Option<(Vec<Id>, bool)> {
        let (mut out, mut library) = (vec![self.owner(owner)?], false);
        // The types that derive from it, and everything any of them inherits from.
        for x in self.closed_over(self.closed_over([owner], |f| &f.derived), |f| &f.inherits) {
            match self.types.get(&x) {
                Some(f) if f.declared => {
                    library |= f.macros || f.unsplit;
                    if x != owner && f.members.contains(&name_id) {
                        out.push(self.owner(x)?);
                    }
                }
                _ => library |= self.known(x).is_none_or(|req| req.contains(&name)),
            }
        }
        Some((out, library))
    }

    pub(super) fn is_declared(&self, path: &str) -> bool {
        self.known_path(path).and_then(|t| self.types.get(&t)).is_some_and(|f| f.declared)
    }

    /// Can a value of the type at `path` only be made by code that spells the type (or `.init`) to make it? Not when a
    /// library decodes it or builds it from a literal, or generic code calls an initializer a protocol requires.
    pub(super) fn made_by_name(&self, path: &str) -> bool {
        let (Some(t), Some(&init)) = (self.known_path(path), self.ids.get("init")) else { return false };
        let required = self.closed_over([t], |f| &f.inherits).into_iter().any(|x| self.types.get(&x).is_some_and(|f| f.protocol && f.members.contains(&init)));
        !required && matches!(self.receivers("init", init, t), Some((_, false)))
    }

    /// Every name the expressions of a unit can lead to, and the types they can have.
    fn held(&self, n: Node, u: &Unit) -> Rc<HashSet<Id>> {
        if let Some(h) = self.held.borrow().get(&n) {
            return h.clone();
        }
        let mut queue: Vec<Id> = u.refs.iter().filter(|r| !r.starts_with('\u{1}')).filter_map(|r| self.ids.get(r).copied()).chain(self.always.iter().copied()).collect();
        // The types it is written inside, whose members it uses unqualified.
        let mut around = type_path(u);
        while let Some(path) = around {
            queue.extend(self.known_path(&path));
            around = outer_path(&path);
        }
        let mut seen: HashSet<Id> = queue.iter().copied().collect();
        while let Some(x) = queue.pop() {
            for d in self.by_name.get(&x).into_iter().flatten().map(|at| &self.decls[*at]) {
                if d.owner.is_none_or(|o| seen.contains(&o)) {
                    queue.extend(d.exposes.iter().copied().filter(|e| seen.insert(*e)));
                }
            }
            let Some(f) = self.types.get(&x) else { continue };
            for names in &f.carries {
                queue.extend(names.iter().copied().filter(|e| seen.insert(*e)));
            }
            // Members spelled before their owner turned up.
            for d in f.decls.iter().map(|at| &self.decls[*at]) {
                if d.owner.is_some() && seen.contains(&d.name) {
                    queue.extend(d.exposes.iter().copied().filter(|e| seen.insert(*e)));
                }
            }
        }
        let h = Rc::new(seen);
        self.held.borrow_mut().insert(n, h.clone());
        h
    }

    /// Of `users`, which spell `name`, the ones that can use the member of the type at `owner`.
    pub(super) fn callers<'u>(&self, name: &str, owner: &str, users: &[Node], unit: impl Fn(Node) -> Option<&'u Unit>) -> Callers {
        let (Some(&name_id), Some(owner)) = (self.ids.get(name), self.known_path(owner)) else { return Callers::All };
        if let Some(c) = self.callers.borrow().get(&(name_id, owner)) {
            return c.clone();
        }
        let found = match self.receivers(name, name_id, owner) {
            None => Callers::All,
            Some((receivers, library)) => {
                let can_call = |n: &&Node| {
                    unit(**n).is_none_or(|u| {
                        let held = self.held(**n, u);
                        receivers.iter().any(|r| held.contains(r))
                    })
                };
                Callers::Only(Rc::new(users.iter().filter(can_call).copied().collect::<Vec<Node>>()), library)
            }
        };
        self.callers.borrow_mut().insert((name_id, owner), found.clone());
        found
    }
}
