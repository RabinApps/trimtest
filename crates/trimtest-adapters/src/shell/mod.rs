//! Shell scripts: bats, shunit2, and plain sh, bash and zsh test scripts.
//!
//! One project covers the whole repository, as scripts call each other across folders. A script depends on the scripts
//! it sources, runs or names, found by the end of their path (see [`reach`]), and it *reads* every other file it names,
//! so a change to a template or a fixture selects the tests that use it. Whatever cannot be followed (a program in
//! another language, a compiled one, a computed path) makes the script depend on every file. The recorded tier sees
//! those, too (see [`trace`]).
mod find;
mod learned;
mod lex;
mod names;
mod paths;
mod reach;
mod start;
mod trace;

use crate::util::*;
use find::Files;
use reach::{ends_in, is_below, uses, Uses};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::Path;
use trimtest_core::adapter::{join, normalize, parent};
use trimtest_core::{glob, hash_str, Adapter, Command, CoverageRun, Covered, Extracted, Index};

/// Prefix of an import: the end of the path of a script, which may hold `*`.
const PATH: &str = "path:";
/// Prefix of an import: every script below a folder.
const TREE: &str = "tree:";
/// Every file of the repository.
const ALL: &str = "**";

pub struct Shell {
    files: Files,
    /// Command prefix for plain scripts (`[runner] shell = "docker compose exec -T app"`).
    prefix: Vec<String>,
    /// The command that runs bats files.
    bats: Vec<String>,
    /// The command that runs the tests of bashunit.
    bashunit: Vec<String>,
    /// The copy of it that is used.
    bashunit_copy: Option<String>,
    /// Tests of a Bazel `sh_test`. They need the folder that Bazel makes for them, so they are not run from here.
    run_by_bazel: BTreeSet<String>,
}

/// Read a script without a repository around it, for the fuzz targets.
#[cfg(fuzzing)]
pub fn read(text: &str) {
    std::hint::black_box(uses(&lex::parse(text), &reach::Known::default()));
}

/// Could the repository have shell tests? Cheap, so that other repositories are not read a second time.
pub fn possible(repo: &Path, markers: &std::collections::BTreeMap<String, Vec<String>>) -> bool {
    let named = |n: &String| matches!(ext(n), "sh" | "bash" | "zsh" | "ksh" | "bats" | "test") || !n.contains('.') && n.contains("test");
    // A bats file without an extension says what it is in its first line.
    markers.values().flatten().any(named) || markers.iter().any(|(d, names)| names.iter().any(|n| !n.contains('.') && find::is_shell_line(&find::first_line(&repo.join(d).join(n)))))
}

impl Shell {
    /// The shell tests of `repo`, if it has any or `forced` says so.
    pub fn load(repo: &Path, forced: bool, globs: &[String], prefix: Vec<String>, bats: Vec<String>, bashunit: Vec<String>, run_by_bazel: BTreeSet<String>) -> Option<Shell> {
        let files = Files::load(repo);
        let source = |f: &String| String::from_utf8_lossy(&std::fs::read(repo.join(f)).unwrap_or_default()).into_owned();
        let is_test = |f: &String| globs.iter().any(|g| glob::matches(g, f)) || files.is_test(f, &source(f));
        if !forced && !files.known.shell.iter().filter(|f| !run_by_bazel.contains(*f)).any(is_test) {
            return None;
        }
        // A copy of bats in the repository is the version the tests were written for.
        let own = files.bats.iter().map(|d| join(d, "bin/bats")).filter(|b| repo.join(b).is_file()).min_by_key(|b| b.len());
        let bats = match own {
            Some(b) if bats.is_empty() => vec!["bash".to_string(), b],
            _ => bats.into_iter().chain(["bats".to_string()]).collect(),
        };
        // `lib/bashunit` is where its installer puts it, often ignored by git.
        let own = files.known.by_name.get("bashunit").into_iter().flatten().min_by_key(|f| f.len()).cloned().or_else(|| Some("lib/bashunit".to_string()).filter(|f| repo.join(f).is_file()));
        let own = own.filter(|_| bashunit.first().is_none_or(|p| p != "npx"));
        let bashunit: Vec<String> = match &own {
            Some(b) => bashunit.into_iter().chain(["bash".to_string(), b.clone()]).collect(),
            _ => bashunit.into_iter().chain(["bashunit".to_string()]).collect(),
        };
        let bashunit: Vec<String> = bashunit.into_iter().chain(files.named.bootstraps.iter().filter(|(_, told)| *told).take(1).flat_map(|(f, _)| ["--env".to_string(), f.clone()])).collect();
        Some(Shell { files, prefix, bats, bashunit, bashunit_copy: own, run_by_bazel })
    }

    fn uses(&self, src: &str) -> Cow<'_, Uses> {
        match self.files.read.get(&hash_str(src)) {
            Some(u) => Cow::Borrowed(u),
            None => Cow::Owned(uses(&lex::parse(src), &self.files.known)),
        }
    }

    /// Why this script can use any file. A test starts in the folder of the repository.
    fn any(&self, u: &Uses, is_test: bool) -> Option<String> {
        let f = &self.files;
        // What it starts in a folder of the repository works on that folder.
        let there = || find::from_here(&u.there, &f.known, &f.anywhere, &f.anywhere_in);
        let unsettled = || (!f.settled).then(|| "in a repository whose functions call each other too deep to follow".to_string());
        u.any.clone().or_else(unsettled).or_else(there).or_else(|| is_test.then(|| find::from_here(&u.here, &f.known, &f.anywhere, &f.anywhere_in)).flatten())
    }

    /// The shell named in the first line, with its options.
    fn interpreter(&self, rel: &str) -> Vec<String> {
        let line = self.files.shebang.get(rel).map(String::as_str).unwrap_or("");
        let words: Vec<&str> = line.trim_start_matches("#!").split_whitespace().skip_while(|w| file_name(w) == "env" || w.starts_with("-S")).collect();
        match words.split_first() {
            Some((sh, options)) => std::iter::once(file_name(sh)).chain(options.iter().copied()).map(String::from).collect(),
            None => vec![if matches!(ext(rel), "zsh" | "ksh") { ext(rel) } else { "bash" }.to_string()],
        }
    }
}

/// A path ending as globs: everything but `*` is literal, and a `*` can hold folders too.
fn to_globs(p: &str) -> Vec<String> {
    let mut out = vec![String::from("**/")];
    for (i, text) in p.split('*').enumerate() {
        // Each star doubles the globs, so from the fourth on it is always both.
        let stars: &[&str] = match i {
            0 => &[""],
            1..=3 => &["*", "*/**/*"],
            _ => &["*"],
        };
        out = out.iter().flat_map(|o| stars.iter().map(move |s| format!("{o}{s}{}", glob::escape(text)))).collect();
    }
    out
}

impl Adapter for Shell {
    fn name(&self) -> String {
        "shell".into()
    }
    fn root(&self) -> &str {
        ""
    }
    fn holds_projects(&self) -> bool {
        false
    }
    fn owns(&self, rel: &str) -> bool {
        self.files.known.shell.contains(rel) || matches!(ext(rel), "sh" | "bash" | "zsh" | "ksh" | "bats") && !self.files.is_framework(rel)
    }
    fn shares_data(&self, rel: &str) -> bool {
        self.owns(rel)
    }
    /// The whole text: scripts print their own comments as help, and here-documents hold any text.
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        hash_str(src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let u = self.uses(src);
        let is_test = !self.run_by_bazel.contains(rel) && self.files.is_test(rel, src);
        let mut imports: BTreeSet<String> = u.paths.iter().map(|p| format!("{PATH}{p}")).collect();
        if self.files.bashunit.contains(rel) {
            // It loads this file by itself, and in its own repository the functions under test, too.
            imports.insert(format!("{PATH}tests/bootstrap.sh"));
            imports.extend(self.files.named.bootstraps.iter().map(|(b, _)| format!("{PATH}{b}")));
            imports.extend(self.bashunit_copy.iter().filter(|b| self.files.known.shell.contains(*b)).map(|b| format!("{PATH}{b}")));
        }
        imports.extend(u.trees.iter().map(|t| format!("{TREE}{t}")));
        // `tests/check.sh cases/one`
        let given: BTreeSet<String> = self.files.named.args.get(rel).into_iter().flatten().flatten().filter_map(|a| normalize(a.rsplit('=').next().unwrap_or(a))).filter(|a| !a.is_empty()).collect();
        imports.extend(given.iter().filter(|g| self.files.known.shell.contains(*g)).map(|g| format!("{PATH}{g}")));
        let reads = if self.any(&u, is_test).is_some() {
            vec![ALL.to_string()]
        } else {
            // The edges to scripts are enough for a name that only scripts have.
            let scripts = |p: &&String| p.contains('*') || !self.files.only_scripts(p);
            u.paths
                .iter()
                .filter(scripts)
                .flat_map(|p| to_globs(p))
                .chain(u.trees.iter().flat_map(|t| to_globs(t)).map(|t| format!("{t}/**")))
                .chain(given.iter().map(|g| glob::escape(g)).flat_map(|g| [format!("{g}/**"), g]))
                .collect()
        };
        Extracted { imports: imports.into_iter().collect(), provides: vec![format!("{PATH}{}", file_name(rel))], is_test, reads }
    }
    /// A change to documentation reaches a script only when the script names it, here as everywhere else.
    fn reads_skip(&self, glob: &str, changed: &str) -> bool {
        glob == ALL && trimtest_core::select::is_doc_noise(changed)
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let comps = |p: &str| p.split('/').map(String::from).collect::<Vec<_>>();
        if let Some(p) = spec.strip_prefix(PATH) {
            let p = comps(p);
            return match p.last() {
                Some(name) if !name.contains('*') => idx.provided(&format!("{PATH}{name}")).into_iter().filter(|f| ends_in(f, &p)).collect(),
                _ => idx.files.iter().filter(|f| ends_in(f, &p)).cloned().collect(),
            };
        }
        let Some(t) = spec.strip_prefix(TREE).map(comps) else { return vec![] };
        idx.files.iter().filter(|f| is_below(f, &t)).cloned().collect()
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let copies = self.files.bats.iter().map(|d| if file_name(d) == "bashunit" { glob::escape(d) } else { format!("{}/**", glob::escape(d)) });
        [".gitmodules", ".bats", ".bashunitrc"].iter().map(|s| s.to_string()).chain(copies).collect()
    }
    /// bats runs `setup_suite.bash` around the files beside it, which do not name it.
    fn scope_dir(&self, rel: &str) -> Option<String> {
        (file_name(rel) == "setup_suite.bash").then(|| parent(rel).to_string())
    }
    fn every_file_cause(&self, _rel: &str, src: &str, is_test: bool) -> Option<String> {
        self.any(&self.uses(src), is_test)
    }
    fn discovery_key(&self) -> String {
        let (k, n) = (&self.files.known, &self.files.named);
        let mut all: Vec<&String> = k.by_name.values().flatten().collect();
        all.sort();
        let mut programs: Vec<&String> = k.programs.iter().collect();
        programs.sort();
        format!(
            "{all:?}{programs:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}",
            self.run_by_bazel,
            k.shell,
            k.funcs,
            k.vars,
            k.built,
            k.declared,
            (&k.learned, &k.defined),
            self.files.anywhere,
            self.files.anywhere_in,
            n.by_build,
            n.by_ci,
            (&self.files.runners, &self.files.remote, &self.files.bashunit, &n.args, &n.bootstraps),
            self.files.shebang
        )
    }
    fn run_commands(&self, tests: &[String], _all: bool) -> Vec<Command> {
        let (bats, plain): (Vec<&String>, Vec<&String>) = tests.iter().partition(|t| self.files.is_bats(t));
        let mut out = Vec::new();
        if !bats.is_empty() {
            out.push(Command { cwd: String::new(), argv: self.bats.iter().cloned().chain(bats.iter().map(|t| safe_arg(t))).collect() });
        }
        for t in plain {
            if self.files.bashunit.contains(t) {
                out.push(Command { cwd: String::new(), argv: self.bashunit.iter().cloned().chain([safe_arg(t)]).collect() });
                continue;
            }
            let once = BTreeSet::from([Vec::new()]);
            for args in self.files.named.args.get(t).unwrap_or(&once) {
                out.push(Command { cwd: String::new(), argv: self.prefix.iter().cloned().chain(self.interpreter(t)).chain([safe_arg(t)]).chain(args.iter().cloned()).collect() });
            }
        }
        out
    }
    /// One test a command, so that a failure says which one failed.
    fn batch_size(&self) -> Option<usize> {
        Some(1)
    }
    fn full_run_needs_files(&self) -> bool {
        true
    }
    fn tool_version(&self, _abs_root: &Path) -> String {
        // What a prefix sets (`env MODE=a`) decides what a test opens.
        let [prefix, bats, bashunit] = [&self.prefix, &self.bats, &self.bashunit].map(|c| c.join(" "));
        format!("{}, {prefix}; {bats}; {bashunit}; {:?}", trace::version(), self.files.named.args)
    }
    fn measures_side_by_side(&self) -> bool {
        true
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        // With a prefix, the test may run in a container or on another machine, where nothing is seen from here.
        let mut commands = self.run_commands(&[test.to_string()], false);
        let first = commands.first().and_then(|c| c.argv.first()).map(|p| file_name(p).to_string()).unwrap_or_default();
        let runs_here = matches!(first.as_str(), "env" | "bats" | "bashunit" | "npx" | "timeout" | "nice") || self.interpreter(test).first().is_some_and(|s| *s == first) || first == "bash";
        if commands.len() != 1 || !runs_here || !trace::available() {
            return None;
        }
        let root = std::fs::canonicalize(abs_root).ok()?;
        let file = scratch.join("trace");
        let git = |what: &str| {
            let out = std::process::Command::new("git").args(["rev-parse", what]).current_dir(&root).output().ok().filter(|o| o.status.success())?;
            std::fs::canonicalize(root.join(String::from_utf8_lossy(&out.stdout).trim())).ok()
        };
        let top = git("--show-toplevel").filter(|t| *t != root && root.starts_with(t));
        let git: Vec<_> = ["--git-dir", "--git-common-dir"].into_iter().filter_map(git).collect();
        let own = root.join(".trimtest");
        // Installed by a script and ignored by git: as little a part of the repository as an installed bats.
        let framework = self.bashunit_copy.as_ref().filter(|b| !self.files.known.by_name.get("bashunit").is_some_and(|f| f.contains(b))).map(|b| root.join(b));
        let builds = self.files.known.declared.clone();
        static BEGAN: std::sync::OnceLock<std::time::SystemTime> = std::sync::OnceLock::new();
        let began = *BEGAN.get_or_init(std::time::SystemTime::now);
        let started = std::sync::Arc::new(std::sync::Mutex::new(std::time::SystemTime::now()));
        let (begin, old) = (started.clone(), file.clone());
        let step = trace::traced(commands.remove(0), &file);
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_file(&old);
                if let Ok(mut b) = begin.lock() {
                    *b = std::time::SystemTime::now();
                }
            }),
            steps: vec![step],
            parse: Box::new(move || {
                let started = started.lock().map_or(std::time::UNIX_EPOCH, |s| *s);
                let repo = trace::Repo { root: root.clone(), git: git.clone(), top: top.clone(), framework: framework.clone(), own: own.clone(), builds: builds.clone(), began, started };
                let seen = trace::read(&file, &repo).map_err(crate::NotMeasured)?;
                Ok(Covered { accesses: Some(seen), ..Covered::default() })
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(files: &[(&str, &str)]) -> (tempfile::TempDir, Shell) {
        let d = tempfile::tempdir().unwrap();
        for (p, src) in files {
            std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(p), src).unwrap();
        }
        let s = Shell::load(d.path(), true, &[], vec![], vec![], vec![], BTreeSet::new()).unwrap();
        (d, s)
    }

    fn reads(s: &Shell, src: &str, file: &str) -> bool {
        s.extract("tests/test-a.sh", src).reads.iter().any(|g| glob::matches(g, file) && !s.reads_skip(g, file))
    }

    #[test]
    fn each_script_runs_with_its_own_shell() {
        let (_d, s) = shell(&[("tests/a.bats", "@test x {\n}\n"), ("-t.test", "#!/bin/zsh -f\n"), ("tests/c_test.sh", "#!/usr/bin/env -S bash -e\n"), ("tests/d_test.zsh", "")]);
        let argv: Vec<String> = s.run_commands(&["tests/a.bats".into(), "-t.test".into(), "tests/c_test.sh".into(), "tests/d_test.zsh".into()], false).into_iter().map(|c| c.argv.join(" ")).collect();
        assert_eq!(argv, ["bats tests/a.bats", "zsh -f ./-t.test", "bash -e tests/c_test.sh", "zsh tests/d_test.zsh"]);
    }

    #[test]
    fn a_copy_of_bats_runs_the_tests_and_its_changes_run_all_of_them() {
        let (_d, s) =
            shell(&[("a.bats", "@test x {\n}\n"), ("test/bats/bin/bats", "#!/bin/bash\n"), ("test/bats/libexec/bats-core/bats-exec-test", "#!/bin/bash\n"), ("test/bats/lib/x.bash", "make\n")]);
        assert_eq!(s.run_commands(&["a.bats".into()], true)[0].argv, ["bash", "test/bats/bin/bats", "a.bats"]);
        assert!(!s.owns("test/bats/lib/x.bash") && s.full_run_triggers().iter().any(|g| glob::matches(g, "test/bats/lib/x.bash")));
    }

    #[test]
    fn other_files_are_read_by_name_and_docs_only_when_named() {
        let (_d, s) = shell(&[("tests/test-a.sh", ""), ("conf/app.toml", ""), ("README.md", "")]);
        assert!(reads(&s, "cat conf/app.toml", "conf/app.toml") && !reads(&s, "cat conf/app.toml", "conf/other.toml"));
        assert!(reads(&s, "cat \"conf/$1\"", "conf/deep/other.toml"));
        assert!(reads(&s, "make", "src/x.c") && !reads(&s, "make", "README.md") && reads(&s, "cat README.md", "README.md"));
        // A file that is gone is still followed by the name it had.
        assert!(reads(&s, "cat conf/gone.toml", "conf/gone.toml"));
    }

    #[test]
    fn bashunit_runs_the_files_that_only_define_tests() {
        let test = "#!/bin/bash\nsource src/a.sh\nfunction set_up() {\n  X=1\n}\nfunction test_a() {\n  assert_same 1 \"$(a)\"\n}\n";
        let files = [("tests/a_test.sh", test), ("tests/b_test.sh", "#!/bin/bash\ntest_b() { true; }\ntest_b\n"), ("src/a.sh", "a() { echo 1; }\n"), ("tests/bootstrap.sh", "")];
        let (_d, s) = shell(&[&files[..], &[("Makefile", "test:\n\tbashunit tests\n")]].concat());
        let argv = |s: &Shell| s.run_commands(&["tests/a_test.sh".into(), "tests/b_test.sh".into()], false).into_iter().map(|c| c.argv.join(" ")).collect::<Vec<_>>();
        assert_eq!(argv(&s), ["bashunit tests/a_test.sh", "bash tests/b_test.sh"]);
        assert!(s.extract("tests/a_test.sh", test).imports.contains(&"path:tests/bootstrap.sh".to_string()));
        // A release in the repository is one file. A change to it runs everything.
        let (_d, s) = shell(&[&files[..], &[("lib/bashunit", "#!/bin/bash\nfunction assert_same() {\n  :\n}\n")]].concat());
        assert_eq!(argv(&s)[0], "bash lib/bashunit tests/a_test.sh");
        assert!(s.full_run_triggers().contains(&"lib/bashunit".to_string()) && !s.owns("lib/bashunit"));
        // Without a sign of bashunit nothing is assumed.
        let (_d, s) = shell(&files);
        assert_eq!(argv(&s)[0], "bash tests/a_test.sh");
    }

    #[test]
    fn a_test_gets_the_arguments_that_the_makefile_gives_it() {
        let make = "test:\n\t@env -i A=b $(SH) -f tests/test-args.sh one \"two\" 2>&1\n\tbash tests/test-args.sh three; \\\n\tfor t in a b; do sh tests/test-loop.sh \"$$t\"; done\n\tshellcheck tests/test-plain.sh tests/test-args.sh\n\t./tests/test-plain.sh && ./tests/test-both.sh -v || ./tests/test-both.sh\n";
        let (_d, s) = shell(&[
            ("Makefile", make),
            ("tests/test-args.sh", ""),
            ("tests/test-loop.sh", ""),
            ("tests/test-plain.sh", ""),
            ("tests/test-both.sh", ""),
            ("tests/test-ci.sh", ""),
            (".github/workflows/ci.yml", "      - run: bash tests/test-ci.sh ${{ github.ref == 'x' && '--all' || '' }}\n"),
        ]);
        let argv = |t: &str| s.run_commands(&[t.to_string()], false).into_iter().map(|c| c.argv.join(" ")).collect::<Vec<_>>();
        assert_eq!(argv("tests/test-args.sh"), ["bash tests/test-args.sh", "bash tests/test-args.sh one two", "bash tests/test-args.sh three"]);
        assert_eq!(argv("tests/test-plain.sh"), ["bash tests/test-plain.sh"]);
        assert_eq!(argv("tests/test-both.sh"), ["bash tests/test-both.sh", "bash tests/test-both.sh -v"]);
        assert_eq!(argv("tests/test-ci.sh"), ["bash tests/test-ci.sh"]);
        // What the loop gives it is not known. It may do without, and if not, that is seen.
        assert_eq!(argv("tests/test-loop.sh"), ["bash tests/test-loop.sh"]);
        assert!(s.files.is_test("tests/test-plain.sh", ""));
    }

    #[test]
    fn a_test_is_not_run_as_another_target_starts_it() {
        let loops = "test:\n\tfor t in tests/test-*.sh; do bash $$t || exit 1; done\n";
        let argv = |make: &str| {
            let (_d, s) = shell(&[("tests/test-a.sh", "diff a b\n"), ("Makefile", make)]);
            s.run_commands(&["tests/test-a.sh".to_string()], false).into_iter().map(|c| c.argv.join(" ")).collect::<Vec<_>>()
        };
        for other in ["golden:\n\t./tests/test-a.sh --all\n", "# see `./tests/test-a.sh --all`\n", "\t./tests/test-a.sh --update\n"] {
            assert_eq!(argv(&format!("{loops}{other}")), ["bash tests/test-a.sh"], "{other}");
        }
        // Through the targets that `test` needs or calls. Here `update` is what is tested.
        assert_eq!(argv("test: unit\nunit:\n\t$(MAKE) -C . one\none:\n\t./tests/test-a.sh install update\n"), ["bash tests/test-a.sh", "bash tests/test-a.sh install update"]);
        // Computed in one place: that start is not forgotten.
        assert_eq!(argv("MODE = $(shell ls)\ntest:\n\t./tests/test-a.sh $(MODE)\n\t./tests/test-a.sh b\n"), ["bash tests/test-a.sh", "bash tests/test-a.sh b"]);
        // `test` leaves it to a script, and the other target is no reason to test less.
        let all = "test:\n\t./tests/run-all.sh\n";
        assert_eq!(argv(&format!("{all}test-update:\n\t./tests/test-a.sh update\n")), ["bash tests/test-a.sh"]);
        assert_eq!(argv(&format!("{all}test-list:\n\t./tests/test-a.sh --list\n")), ["bash tests/test-a.sh", "bash tests/test-a.sh --list"]);
        assert_eq!(argv(&format!("{all}check:\n\t./tests/test-a.sh quick\n")), ["bash tests/test-a.sh", "bash tests/test-a.sh quick"]);
    }

    #[test]
    fn a_file_in_the_arguments_is_used() {
        let (_d, s) = shell(&[("tests/test-a.sh", "grep -q ok \"$1\"\n"), ("cases/one", "ok"), ("Makefile", "test:\n\t./tests/test-a.sh ./cases/one\n")]);
        assert!(s.extract("tests/test-a.sh", "grep -q ok \"$1\"\n").reads.contains(&"cases/one".to_string()));
    }

    #[test]
    fn a_script_that_works_on_tests_is_no_test() {
        let (_d, s) = shell(&[("tests/edit-failed-tests", "#!/bin/sh\n"), ("tests/add_test.sh", ""), ("tests/list_tests.sh", ""), ("tests/git-update-test.sh", "")]);
        assert!(
            !s.files.is_test("tests/edit-failed-tests", "")
                && s.files.is_test("tests/add_test.sh", "")
                && s.files.is_test("tests/list_tests.sh", "")
                && s.files.is_test("tests/git-update-test.sh", "")
        );
    }
}
