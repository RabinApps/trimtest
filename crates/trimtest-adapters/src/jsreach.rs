//! What a JavaScript project uses beyond its own imports: code of another directory in the repository that it
//! imports by relative path, and source files that its tests read as text.
use crate::js::{other_imports, tracked, EXTS, OTHER_EXTS};
use crate::util::ext;
use ignore::WalkBuilder;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use trimtest_graph::{js_imports, Lang};

/// What [`Reach::outside_files`] has read so far. The projects of a workspace share its members, so reading them again
/// for each project would take (projects x files) reads.
pub struct Reach<'a> {
    root: &'a Path,
    /// Per directory: the relative imports of its files that lead out of it.
    leaving: HashMap<String, Rc<Vec<String>>>,
    /// Per file: the paths that its relative imports name.
    targets: HashMap<String, Rc<Vec<String>>>,
    /// Per imported path: the files that it may load.
    files: HashMap<String, Rc<Vec<String>>>,
}

impl<'a> Reach<'a> {
    pub fn new(root: &'a Path) -> Reach<'a> {
        Reach { root, leaving: HashMap::new(), targets: HashMap::new(), files: HashMap::new() }
    }

    /// Files outside `dir`, and outside the `known` directories, that the project imports by relative path without a
    /// workspace that says so (`import { Result } from "../../web/src/result.tsx"`), with all that those files import by
    /// relative path. They are part of its graph, as the files of a workspace member are, but only these: the rest of
    /// the other project says nothing about this one. An import with nothing on disk gives every name that it could have
    /// had, because the file may have been deleted.
    pub fn outside_files(&mut self, dir: &str, known: &[String]) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        // Nothing lies outside a project at the root.
        if dir.is_empty() {
            return out;
        }
        let places: HashSet<&str> = known.iter().map(String::as_str).chain([dir]).collect();
        let inside = |rel: &str| places.contains("") || std::iter::successors(Some(rel), |p| Some(parent(p)).filter(|d| !d.is_empty())).any(|p| places.contains(p));
        // An import that stays in its own directory is inside, whatever the project.
        let mut queue: Vec<String> = places.iter().flat_map(|place| self.leaving(place).to_vec()).filter(|t| !inside(t)).collect();
        while let Some(target) = queue.pop() {
            for file in self.files_of(&target).iter() {
                if out.insert(file.clone()) {
                    queue.extend(self.targets(file).iter().filter(|t| !inside(t)).cloned());
                }
            }
        }
        out
    }

    fn leaving(&mut self, place: &str) -> Rc<Vec<String>> {
        if let Some(found) = self.leaving.get(place) {
            return found.clone();
        }
        let walker = WalkBuilder::new(self.root.join(place)).hidden(false).require_git(false).follow_links(true).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
        let files = walker.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file()));
        let files: Vec<String> = files.filter_map(|e| trimtest_core::adapter::to_key(self.root, e.path())).filter(|rel| tracked(rel)).collect();
        let leaves = |t: &str| !under_root(place, t);
        let mut out = BTreeSet::new();
        // A file of a nested place has been read with that one.
        let (old, new): (Vec<String>, Vec<String>) = files.into_iter().partition(|rel| self.targets.contains_key(rel));
        for rel in old {
            out.extend(self.targets[&rel].iter().filter(|t| leaves(t)).cloned());
        }
        let root = self.root;
        let read = trimtest_core::select::in_parallel(&new, |rel| relative_imports(root, rel, leaves));
        for (rel, targets) in new.into_iter().zip(read) {
            if let Some(targets) = targets {
                out.extend(targets.iter().filter(|t| leaves(t)).cloned());
                self.targets.insert(rel, Rc::new(targets));
            }
        }
        let out = Rc::new(out.into_iter().collect::<Vec<_>>());
        self.leaving.insert(place.to_string(), out.clone());
        out
    }

    fn targets(&mut self, rel: &str) -> Rc<Vec<String>> {
        let root = self.root;
        self.targets.entry(rel.to_string()).or_insert_with(|| Rc::new(relative_imports(root, rel, |_| true).unwrap_or_default())).clone()
    }

    fn files_of(&mut self, path: &str) -> Rc<Vec<String>> {
        self.files.entry(path.to_string()).or_insert_with(|| Rc::new(files_of(self.root, path))).clone()
    }
}

/// The paths that the relative imports of `rel` name, or `None` when it names paths but none that is `wanted`: few files
/// import from outside their project, and parsing is the slow part.
fn relative_imports(root: &Path, rel: &str, wanted: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    if ext(rel) == "json" {
        return Some(vec![]);
    }
    let Ok(src) = std::fs::read_to_string(root.join(rel)) else { return Some(vec![]) };
    let path = |spec: &str| normalize(&join(parent(rel), spec)).filter(|_| spec.starts_with('.'));
    let named: Vec<String> = relative_strings(&src).filter_map(path).collect();
    if named.is_empty() {
        return Some(named);
    }
    if !named.iter().any(|p| wanted(p)) {
        return None;
    }
    let imports = match Lang::from_path(rel) {
        Some(l) => js_imports(l, &src),
        None => other_imports(rel, &src),
    };
    Some(imports.iter().filter_map(|s| path(s.split('?').next().unwrap_or(s))).collect())
}

fn relative_strings(src: &str) -> impl Iterator<Item = &str> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"['"`](\.\.?/?[^'"`\n]*)"#).unwrap()).captures_iter(src).map(|c| c.get(1).map_or("", |m| m.as_str()))
}

/// The files that an import of `path` may load, all of them when none is there.
fn files_of(root: &Path, path: &str) -> Vec<String> {
    let is_file = |p: &String| root.join(p).is_file();
    // TypeScript spells the compiled extension.
    let compiled = [(".js", "ts"), (".js", "tsx"), (".jsx", "tsx"), (".mjs", "mts"), (".cjs", "cts")];
    let swapped = compiled.iter().filter_map(|(from, to)| path.strip_suffix(from).map(|stem| format!("{stem}.{to}")));
    let with_ext = EXTS.iter().flat_map(|e| [format!("{path}.{e}"), join(path, &format!("index.{e}"))]);
    let names: Vec<String> = std::iter::once(path.to_string()).chain(swapped).chain(with_ext).collect();
    let there: Vec<String> = names.iter().filter(|p| is_file(p)).cloned().collect();
    if !there.is_empty() {
        return there;
    }
    // A package without an index file: its entry is not known here, so any of its files may be the one.
    if is_file(&join(path, "package.json")) {
        let walker = WalkBuilder::new(root.join(path)).hidden(false).require_git(false).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
        let files = walker.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file()));
        return files.filter_map(|e| trimtest_core::adapter::to_key(root, e.path())).filter(|rel| tracked(rel)).collect();
    }
    names
}

/// The Worker that a Cloudflare project's tests load when they import `cloudflare:test`: `main` in the Wrangler config.
pub fn worker_main(root: &Path, dir: &str, names: &[String]) -> Option<String> {
    let config = ["wrangler.jsonc", "wrangler.json", "wrangler.toml"].into_iter().find(|c| names.iter().any(|n| n == c))?;
    let text = std::fs::read_to_string(root.join(dir).join(config)).ok()?;
    let main = if config.ends_with("toml") {
        static MAIN: OnceLock<regex::Regex> = OnceLock::new();
        let re = MAIN.get_or_init(|| regex::Regex::new(r#"(?m)^\s*main\s*=\s*["']([^"']+)["']"#).unwrap());
        re.captures(&text)?[1].to_string()
    } else {
        serde_json::from_str::<serde_json::Value>(&crate::jsconfig::strip_jsonc(&text)).ok()?["main"].as_str()?.to_string()
    };
    normalize(&join(dir, &main))
}

/// Globs of the source files that `src` reads as text rather than importing them: a check that every message in
/// `src/**/*.tsx` is translated, or that two copies of a file are equal. A path counts only in a file that reads
/// files. A glob counts anywhere, because the reading is often in a helper that gets it as an argument.
pub fn source_reads(root: &str, rel: &str, src: &str, imports: &[String]) -> Vec<String> {
    static READS: OnceLock<regex::Regex> = OnceLock::new();
    static STRING: OnceLock<regex::Regex> = OnceLock::new();
    static VALUE: OnceLock<regex::Regex> = OnceLock::new();
    static ENDING: OnceLock<regex::Regex> = OnceLock::new();
    let string = STRING.get_or_init(|| regex::Regex::new(r#""([^"\n]+)"|'([^'\n]+)'|`([^`\n]+)`"#).unwrap());
    let value = VALUE.get_or_init(|| regex::Regex::new(r"\{?\$\{[^{}]*\}\}?").unwrap());
    let ending = ENDING.get_or_init(|| regex::Regex::new(r"\.(?:\{([\w,]+)\}|(\w+))$").unwrap());
    let reads_files = READS.get_or_init(|| regex::Regex::new(r"\b(?:readFile|readFileSync|createReadStream|openAsBlob)\b").unwrap()).is_match(src);

    let mut out = BTreeSet::new();
    for c in string.captures_iter(src) {
        let text = c.iter().skip(1).flatten().next().map_or("", |m| m.as_str());
        if imports.iter().any(|i| i == text) || text.starts_with(['/', '!']) || text.contains("://") || text.contains(char::is_whitespace) {
            continue;
        }
        // A value in a template can be anything, also a list inside braces.
        let path = value.replace_all(text, "*");
        let is_source = ending.captures(&path).is_some_and(|c| {
            let endings = c.get(1).or(c.get(2)).map_or("", |m| m.as_str());
            endings.split(',').any(|e| OTHER_EXTS.contains(&e) || Lang::from_path(&format!("x.{e}")).is_some())
        });
        let is_glob = path.contains(['*', '{']);
        if !is_source || !(is_glob || reads_files) {
            continue;
        }
        if path.starts_with('.') || (is_glob && !path.contains('/')) {
            // Relative to the file, or to the project, which is where the runner starts. A glob without a slash would
            // match at any depth of the repository.
            for base in [parent(rel), root] {
                out.extend(normalize(&join(base, &path)).filter(|p| p.contains('/') || !is_glob));
            }
        } else if path.contains('/') {
            // `globSync("core/src/*.rs", { cwd })`: the folder it starts in is not known here.
            out.insert(format!("**/{path}"));
        } else {
            out.insert(path.into_owned());
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (rel, text) in files {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        d
    }

    fn outside(files: &[(&str, &str)], dir: &str) -> Vec<String> {
        Reach::new(tree(files).path()).outside_files(dir, &[]).into_iter().collect()
    }

    #[test]
    fn what_one_project_read_does_not_change_the_answer_for_the_next() {
        let files = [("a/x.ts", "import '../b/y';"), ("b/y.ts", "import '../c/z';\nimport './n/in';"), ("b/n/in.ts", "import '../y';"), ("c/z.ts", "export {}")];
        let t = tree(&files);
        let mut shared = Reach::new(t.path());
        for dir in ["a", "b/n", "b", "c", "a"] {
            for known in [vec![], vec!["b".to_string()], vec!["c".to_string(), "b/n".to_string()]] {
                assert_eq!(shared.outside_files(dir, &known), Reach::new(t.path()).outside_files(dir, &known), "{dir} {known:?}");
            }
        }
        assert!(shared.outside_files("a", &[]).contains("c/z.ts"));
    }

    #[test]
    fn a_relative_import_adds_its_file_and_what_that_one_imports() {
        let files = [
            ("a/x.ts", "import { y } from '../b/src/y';"),
            ("b/src/y.ts", "import './near'; export * from '../../c/z.js';"),
            ("b/src/near.ts", "import '../../a/x';"),
            ("b/src/unused.ts", "import '../../d/d.ts';"),
            ("c/z.ts", ""),
            ("d/d.ts", ""),
        ];
        assert_eq!(outside(&files, "a"), ["b/src/near.ts", "b/src/y.ts", "c/z.ts"]);
        assert_eq!(outside(&files, "c"), Vec::<String>::new());
        assert_eq!(outside(&files, ""), Vec::<String>::new());
    }

    #[test]
    fn a_directory_leads_to_its_index_or_to_all_of_a_package() {
        let files = [("a/x.ts", "import '../b'; import '../c';"), ("b/index.ts", ""), ("b/other.ts", ""), ("c/package.json", "{}"), ("c/main.js", "")];
        assert_eq!(outside(&files, "a"), ["b/index.ts", "c/main.js", "c/package.json"]);
    }

    #[test]
    fn an_import_of_a_file_that_is_gone_names_it() {
        assert!(outside(&[("a/x.ts", "import '../b/y';")], "a").contains(&"b/y.ts".to_string()));
    }

    #[test]
    fn a_path_that_is_not_an_import_adds_nothing() {
        let files = [("a/x.ts", "// import '../b/y'\nconst p = '../b/y.ts'; import '../a/z';"), ("a/z.ts", ""), ("b/y.ts", "")];
        assert_eq!(outside(&files, "a"), Vec::<String>::new());
    }

    #[test]
    fn the_worker_is_main_in_the_wrangler_config() {
        for (name, text) in [("wrangler.jsonc", "{\n// a\n\"main\": \"./src/index.ts\",\n}"), ("wrangler.toml", "name = 'x'\nmain = \"src/index.ts\"\n")] {
            let d = tree(&[(&format!("api/{name}"), text)]);
            assert_eq!(worker_main(d.path(), "api", &[name.to_string()]).as_deref(), Some("api/src/index.ts"), "{name}");
        }
        assert_eq!(worker_main(tree(&[]).path(), "api", &[]), None);
    }

    fn reads(src: &str) -> Vec<String> {
        let imports = js_imports(Lang::from_path("x.ts").unwrap(), src);
        source_reads("apps/web", "apps/web/test/a.test.ts", src, &imports)
    }

    #[test]
    fn a_relative_glob_counts_from_the_file_and_from_the_project() {
        assert_eq!(reads("textsIn('./*.{ts,tsx}')"), ["apps/web/*.{ts,tsx}", "apps/web/test/*.{ts,tsx}"]);
        assert_eq!(reads("textsIn('*.ts')"), ["apps/web/*.ts", "apps/web/test/*.ts"]);
        assert_eq!(reads("textsIn(`../../api/src/{${names}}.ts`)"), ["api/src/*.ts", "apps/api/src/*.ts"]);
    }

    #[test]
    fn a_path_from_a_folder_that_is_not_known_counts_anywhere() {
        assert_eq!(reads("sentencesIn('core/src/**/*.rs')"), ["**/core/src/**/*.rs"]);
        assert_eq!(reads("const read = (p) => readFileSync(`${root}/${p}`); read('api/src/mcp.ts');"), ["**/api/src/mcp.ts"]);
    }

    #[test]
    fn a_path_counts_only_where_files_are_read_and_not_as_an_import() {
        let read = "import { b } from '../src/b.ts';\nreadFileSync(join(import.meta.dirname, '../src/a.ts'));";
        assert_eq!(reads(read), ["apps/src/a.ts", "apps/web/src/a.ts"]);
        assert_eq!(reads("readFileSync(join(folder, 'caller.tsx'))"), ["caller.tsx"]);
        for src in ["expect(p).toBe('../src/a.ts')", "readFileSync('notes.txt')", "readFileSync('https://a.test/b.js')", "readFileSync(x); say('look at a.ts')"] {
            assert_eq!(reads(src), Vec::<String>::new(), "{src}");
        }
    }
}
