//! What the scripts of a repository show about each other, and who asked about it.
//!
//! How a script is read depends on what other scripts do, so all are read again until nothing new shows up. A script has to
//! be read again only when something it asked about has changed. That is why the fields are private: every question of a
//! reader goes through [`Asked`], and one that did not would leave an old answer standing.
use super::reach::{Place, Uses};
use crate::util::ext;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Default, PartialEq)]
pub struct Learned {
    /// See [`Uses::ends`]: by function, for each script that defines it.
    ends: BTreeMap<String, BTreeMap<String, Place>>,
    /// See [`Uses::sweeping`]. Scripts that do it as soon as they are sourced are there by their path.
    sweeping: BTreeSet<String>,
    /// The scripts that a script sources.
    loads: BTreeMap<String, BTreeSet<String>>,
    /// See [`Uses::running`].
    running: BTreeMap<String, BTreeSet<Place>>,
    /// Scripts that are not [`Uses::widens`], by path, and functions that only such scripts define.
    modest: BTreeSet<String>,
    modest_funcs: BTreeSet<String>,
}

/// One thing a script can ask about: the function or file with this name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum About {
    Ends,
    Sweeping,
    Loads,
    Running,
    Modest,
    ModestFunc,
}

/// Everything that was asked while a script was read.
#[derive(Debug, Default)]
pub struct Asked(RefCell<HashSet<(About, String)>>);

impl Asked {
    fn note(&self, about: About, name: &str) {
        self.0.borrow_mut().insert((about, name.to_string()));
    }

    /// Would any answer be another one now?
    pub fn is_stale(&self, changed: &Changed) -> bool {
        !self.0.borrow().is_disjoint(&changed.0)
    }
}

/// What differs between two rounds.
pub struct Changed(HashSet<(About, String)>);

impl Learned {
    /// What the reading of every script has shown: its path, its functions and what it uses. `sourced` finds the files for
    /// a path ending.
    pub fn new<'a>(scripts: &[(&'a String, &'a BTreeSet<String>, &'a Uses)], sourced: impl Fn(&str) -> Vec<String>) -> Learned {
        let mut out = Learned::default();
        for (f, _, u) in scripts {
            // Nothing loads a bats file.
            if ext(f) != "bats" {
                for (n, at) in &u.ends {
                    out.ends.entry(n.clone()).or_default().insert(f.to_string(), *at);
                }
                for (n, at) in &u.running {
                    out.running.entry(n.clone()).or_default().extend(at);
                }
                out.sweeping.extend(u.sweeping.iter().cloned());
            }
            if u.sweeps {
                out.sweeping.insert(f.to_string());
            }
            if !u.loads.is_empty() {
                out.loads.insert(f.to_string(), u.loads.iter().flat_map(|p| sourced(p)).collect());
            }
            if !u.widens {
                out.modest.insert(f.to_string());
            }
        }
        let wide: BTreeSet<&String> = scripts.iter().filter(|(_, _, u)| u.widens).flat_map(|(_, funcs, _)| *funcs).collect();
        out.modest_funcs = scripts.iter().flat_map(|(_, funcs, _)| *funcs).filter(|f| !wide.contains(f)).cloned().collect();
        out
    }

    pub fn changed(&self, new: &Learned) -> Changed {
        let mut out = HashSet::new();
        let mut note = |about: About, names: Vec<&String>| out.extend(names.into_iter().map(|n| (about, n.clone())));
        note(About::Sweeping, self.sweeping.symmetric_difference(&new.sweeping).collect());
        note(About::Modest, self.modest.symmetric_difference(&new.modest).collect());
        note(About::ModestFunc, self.modest_funcs.symmetric_difference(&new.modest_funcs).collect());
        note(About::Loads, differing(&self.loads, &new.loads));
        note(About::Running, differing(&self.running, &new.running));
        note(About::Ends, differing(&self.ends, &new.ends));
        Changed(out)
    }

    /// Where the function `name` leaves the current folder, by the script that defines it.
    pub fn ends(&self, name: &str, asked: &Asked) -> Option<&BTreeMap<String, Place>> {
        asked.note(About::Ends, name);
        self.ends.get(name)
    }

    pub fn is_sweeping(&self, name: &str, asked: &Asked) -> bool {
        asked.note(About::Sweeping, name);
        self.sweeping.contains(name)
    }

    pub fn running(&self, name: &str, asked: &Asked) -> Option<&BTreeSet<Place>> {
        asked.note(About::Running, name);
        self.running.get(name)
    }

    pub fn is_modest(&self, file: &str, asked: &Asked) -> bool {
        asked.note(About::Modest, file);
        self.modest.contains(file)
    }

    pub fn is_modest_func(&self, name: &str, asked: &Asked) -> bool {
        asked.note(About::ModestFunc, name);
        self.modest_funcs.contains(name)
    }

    /// `from` and every script those source.
    pub fn loaded(&self, from: Vec<String>, asked: &Asked) -> BTreeSet<String> {
        let (mut out, mut next) = (BTreeSet::new(), from);
        while let Some(f) = next.pop() {
            if out.contains(&f) {
                continue;
            }
            asked.note(About::Loads, &f);
            next.extend(self.loads.get(&f).into_iter().flatten().filter(|l| !out.contains(*l)).cloned());
            out.insert(f);
        }
        out
    }

    /// The scripts that source `file`.
    pub fn loaders<'a>(&'a self, file: &'a str) -> impl Iterator<Item = &'a String> {
        self.loads.iter().filter(move |(_, l)| l.contains(file)).map(|(f, _)| f)
    }
}

/// The keys with another value, or one on one side only.
fn differing<'a, V: PartialEq>(a: &'a BTreeMap<String, V>, b: &'a BTreeMap<String, V>) -> Vec<&'a String> {
    a.iter().filter(|(k, v)| b.get(*k) != Some(v)).chain(b.iter().filter(|(k, _)| !a.contains_key(*k))).map(|(k, _)| k).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `find.rs` tests the other questions, with scripts that it reads again.
    #[test]
    fn a_script_on_the_way_that_sources_another_one_makes_the_answer_stale() {
        let name = |s: &str| s.to_string();
        let sources = |all: &[(&str, &str)]| {
            let mut l = Learned::default();
            all.iter().for_each(|(f, g)| l.loads.entry(name(f)).or_default().extend([name(g)]));
            l
        };
        let before = sources(&[("a", "b"), ("x", "y")]);
        let asked = Asked::default();
        assert_eq!(before.loaded(vec![name("a")], &asked), BTreeSet::from([name("a"), name("b")]));
        assert!(!asked.is_stale(&before.changed(&before)));
        assert!(asked.is_stale(&before.changed(&sources(&[("a", "b"), ("x", "y"), ("b", "c")]))));
        assert!(asked.is_stale(&before.changed(&sources(&[("x", "y")]))));
        assert!(!asked.is_stale(&before.changed(&sources(&[("a", "b"), ("x", "z")]))), "nobody asked about x");
    }
}
