//! .NET (xUnit, NUnit, MSTest) through `dotnet test`. Static tier only: there is no recording.
//!
//! The graph has three kinds of edge:
//! - namespace edges inside one project: a file depends on every file declaring a namespace it can see (its own
//!   namespace and parents, `using`s, any dotted name it writes out);
//! - project edges: every `.csproj` is a hub file. Each source file points at the hubs of the projects its project
//!   references, and a hub points at every `.cs` file of its project (and at the hubs of its own references), so a
//!   change anywhere in a referenced project reaches every dependent file without storing one edge per pair;
//! - opaque edges: reflection, assembly scanning and dynamic loading make a file depend on every file of the adapter.
//!
//! Project files, solutions, props/targets, `global.json` and lock files are full-run triggers. `bin/` and `obj/`
//! next to a project file are build output and are not tracked.
use crate::util::re;
use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::{hash_str, Adapter, Command, CoverageRun, Covered, Extracted, Index};

const CS_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: false,
    backtick_strings: false,
    triple_quotes: true,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::CSharp,
    keep_comment: keep_nothing,
};

/// One project file, as far as test selection cares.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proj {
    /// Directory of the project file (repo-relative, "" = repo root).
    pub dir: String,
    /// Referenced project files (repo-relative). One that is not among the parsed project files is opaque to us.
    pub refs: Vec<String>,
    /// Looks like a test project (a test SDK or framework package).
    pub test: bool,
    /// Pulls in source we cannot enumerate (shared projects, property-built paths): depends on everything.
    pub opaque: bool,
    /// `<Compile Include>` globs outside the project directory (repo-relative).
    pub linked: Vec<String>,
    /// `<Using Include>` namespaces: global usings for the whole project.
    pub usings: Vec<String>,
}

/// The items of an MSBuild `Include=` value: `;`-separated, whitespace around an item ignored.
fn include_list(v: &str) -> impl Iterator<Item = &str> {
    v.split(';').map(str::trim).filter(|x| !x.is_empty())
}

/// Parse a project file at repo-relative `rel`.
pub fn parse_proj(rel: &str, text: &str) -> Proj {
    static REF: OnceLock<Regex> = OnceLock::new();
    static COMPILE: OnceLock<Regex> = OnceLock::new();
    static USING: OnceLock<Regex> = OnceLock::new();
    static TEST: OnceLock<Regex> = OnceLock::new();
    let dir = parent(rel).to_string();
    let mut p = Proj { dir: dir.clone(), ..Default::default() };
    for c in re(&REF, r#"(?is)<ProjectReference\b[^>]*?\bInclude\s*=\s*["']([^"']+)["']"#).captures_iter(text) {
        for inc in include_list(&c[1]) {
            match normalize(&join(&dir, inc)) {
                Some(t) if !inc.contains("$(") => p.refs.push(t),
                _ => p.opaque = true,
            }
        }
    }
    for c in re(&COMPILE, r#"(?is)<Compile\b[^>]*?\bInclude\s*=\s*["']([^"']+)["']"#).captures_iter(text) {
        for inc in include_list(&c[1]) {
            if inc.contains("$(") {
                p.opaque = true;
                continue;
            }
            match normalize(&join(&dir, inc)) {
                Some(t) if !under_root(&dir, &t) => p.linked.push(t),
                Some(_) => {}
                None => p.opaque = true,
            }
        }
    }
    for c in re(&USING, r#"(?is)<Using\b[^>]*?\bInclude\s*=\s*["']([^"']+)["']"#).captures_iter(text) {
        p.usings.extend(include_list(&c[1]).map(String::from));
    }
    let low = text.to_ascii_lowercase();
    if low.contains(".projitems") || low.contains(".shproj") {
        p.opaque = true;
    }
    p.test = re(&TEST, r"(?i)Microsoft\.NET\.Test\.Sdk|xunit|nunit|mstest|tunit|expecto|<IsTestProject>\s*true|Microsoft\.Testing\.Platform").is_match(text);
    p.refs.sort();
    p.refs.dedup();
    p
}

/// Project files listed by a solution (`.sln` or `.slnx`), repo-relative.
fn solution_members(rel: &str, text: &str) -> Vec<String> {
    static SLN: OnceLock<Regex> = OnceLock::new();
    static SLNX: OnceLock<Regex> = OnceLock::new();
    let dir = parent(rel);
    let mut out = Vec::new();
    let re1 = re(&SLN, r#"(?i)"([^"]+\.(?:cs|fs|vb)proj)""#);
    let re2 = re(&SLNX, r#"(?i)<Project\b[^>]*\bPath\s*=\s*"([^"]+)""#);
    for c in re1.captures_iter(text).chain(re2.captures_iter(text)) {
        if let Some(p) = normalize(&join(dir, &c[1])) {
            out.push(p);
        }
    }
    out
}

fn is_proj_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".csproj") || n.ends_with(".fsproj") || n.ends_with(".vbproj")
}

fn is_sln(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".sln") || n.ends_with(".slnx")
}

fn common_ancestor(dirs: &BTreeSet<String>) -> String {
    let mut it = dirs.iter();
    let Some(first) = it.next() else { return String::new() };
    let mut common: Vec<&str> = if first.is_empty() { vec![] } else { first.split('/').collect() };
    for d in it {
        let parts: Vec<&str> = if d.is_empty() { vec![] } else { d.split('/').collect() };
        let n = common.iter().zip(parts.iter()).take_while(|(a, b)| a == b).count();
        common.truncate(n);
    }
    common.join("/")
}

/// Adapter roots: directories holding project or solution files, grouped so that every project reference and every
/// solution member stays inside one adapter (an edge to a file another adapter owns could never be followed).
/// `markers` maps a directory to the file names in it; `read` returns a repo-relative file's text.
pub fn roots(markers: &BTreeMap<String, Vec<String>>, read: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut parent_of: BTreeMap<String, String> = BTreeMap::new();
    fn find(m: &mut BTreeMap<String, String>, x: &str) -> String {
        let p = m.entry(x.to_string()).or_insert_with(|| x.to_string()).clone();
        if p == x {
            return p;
        }
        let r = find(m, &p);
        m.insert(x.to_string(), r.clone());
        r
    }
    let mut any = false;
    for (dir, names) in markers {
        for n in names.iter().filter(|n| is_proj_file(n) || is_sln(n)) {
            any = true;
            find(&mut parent_of, dir);
            let rel = join(dir, n);
            let text = read(&rel);
            let targets: Vec<String> = if is_sln(n) { solution_members(&rel, &text) } else { parse_proj(&rel, &text).refs };
            for t in targets {
                let td = parent(&t).to_string();
                let (a, b) = (find(&mut parent_of, dir), find(&mut parent_of, &td));
                if a != b {
                    parent_of.insert(a, b);
                }
            }
        }
    }
    if !any {
        return vec![];
    }
    let keys: Vec<String> = parent_of.keys().cloned().collect();
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for k in keys {
        let r = find(&mut parent_of, &k);
        groups.entry(r).or_default().insert(k);
    }
    let mut out: Vec<String> = groups.values().map(common_ancestor).collect();
    out.sort();
    out.dedup();
    out
}

pub struct Dotnet {
    pub root: String,
    pub abs: PathBuf,
    /// Project file path (repo-relative) -> project.
    pub projects: BTreeMap<String, Proj>,
    /// Solution files directly in the root (repo-relative).
    pub solutions: Vec<String>,
}

impl Dotnet {
    /// Read every project file under `root`. `markers` maps a directory to the file names in it.
    pub fn load(repo: &Path, root: &str, markers: &BTreeMap<String, Vec<String>>) -> Dotnet {
        let mut files: Vec<(String, String)> = Vec::new();
        let mut solutions = Vec::new();
        for (dir, names) in markers {
            if !under_root(root, dir) {
                continue;
            }
            for n in names {
                let rel = join(dir, n);
                if is_proj_file(n) {
                    if let Ok(t) = std::fs::read_to_string(repo.join(&rel)) {
                        files.push((rel, t));
                    }
                } else if is_sln(n) && dir == root {
                    solutions.push(rel);
                }
            }
        }
        // `Directory.Build.props/targets` of every directory above a project (even above the adapter root) feed it.
        let mut props: Vec<(String, String)> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (rel, _) in &files {
            let mut d = parent(rel).to_string();
            loop {
                for n in ["Directory.Build.props", "Directory.Build.targets"] {
                    let f = join(&d, n);
                    if seen.insert(f.clone()) {
                        if let Ok(t) = std::fs::read_to_string(repo.join(&f)) {
                            props.push((f, t));
                        }
                    }
                }
                if d.is_empty() {
                    break;
                }
                d = parent(&d).to_string();
            }
        }
        let mut d = Dotnet::from_texts_and_props(root, &files, &props);
        d.abs = repo.join(root);
        d.solutions = solutions;
        d
    }

    #[cfg(test)]
    pub fn from_texts(root: &str, files: &[(String, String)]) -> Dotnet {
        Dotnet::from_texts_and_props(root, files, &[])
    }

    /// Like `from_texts`, with the `Directory.Build.props/targets` files (repo-relative path, text) that apply to the
    /// projects at or below their directory.
    pub fn from_texts_and_props(root: &str, files: &[(String, String)], props: &[(String, String)]) -> Dotnet {
        let projects = files
            .iter()
            .map(|(r, t)| {
                let mut p = parse_proj(r, t);
                for (pr, pt) in props.iter().filter(|(pr, _)| under_root(parent(pr), r)) {
                    let q = parse_proj(pr, pt);
                    p.refs.extend(q.refs);
                    p.usings.extend(q.usings);
                    p.opaque |= q.opaque;
                    p.test |= q.test;
                    // Paths in the props file are relative to it; those outside this project are linked sources.
                    p.linked.extend(q.linked.into_iter().filter(|l| !under_root(&p.dir, l)));
                    for c in re_compile().captures_iter(pt) {
                        for inc in include_list(&c[1]).filter(|i| !i.contains("$(")) {
                            if let Some(t) = normalize(&join(parent(pr), inc)) {
                                if !under_root(&p.dir, &t) {
                                    p.linked.push(t);
                                }
                            }
                        }
                    }
                }
                p.refs.sort();
                p.refs.dedup();
                p.linked.sort();
                p.linked.dedup();
                (r.clone(), p)
            })
            .collect();
        Dotnet { root: root.to_string(), abs: PathBuf::new(), projects, solutions: vec![] }
    }

    /// Is `rel` build output (`bin/`, `obj/`) of a project?
    fn is_build_output(&self, rel: &str) -> bool {
        self.projects.values().any(|p| ["bin", "obj"].iter().any(|b| under_root(&join(&p.dir, b), rel)))
    }

    /// The project a file belongs to: the deepest project directory above it.
    fn project_of(&self, rel: &str) -> Option<&str> {
        self.projects.iter().filter(|(_, p)| under_root(&p.dir, rel)).max_by_key(|(_, p)| p.dir.len()).map(|(k, _)| k.as_str())
    }

    /// Every project a file is compiled into: its own plus those that link it in.
    fn projects_of(&self, rel: &str) -> Vec<&str> {
        let mut v: Vec<&str> = self.project_of(rel).into_iter().collect();
        for (k, p) in &self.projects {
            if p.linked.iter().any(|g| trimtest_core::glob::matches(g, rel)) && !v.contains(&k.as_str()) {
                v.push(k.as_str());
            }
        }
        v
    }

    fn same_project(&self, a: &str, b: &str) -> bool {
        let (pa, pb) = (self.projects_of(a), self.projects_of(b));
        if pa.is_empty() && pb.is_empty() {
            return true;
        }
        pa.iter().any(|x| pb.contains(x))
    }

    /// Source files compiled into project `key`.
    fn files_of(&self, key: &str, idx: &Index) -> Vec<String> {
        let Some(p) = self.projects.get(key) else { return vec![] };
        let prefix = if p.dir.is_empty() { String::new() } else { format!("{}/", p.dir) };
        let mut out: Vec<String> = idx.files.range(prefix.clone()..).take_while(|f| f.starts_with(&prefix)).filter(|f| !is_proj_file(f) && self.project_of(f) == Some(key)).cloned().collect();
        if !p.linked.is_empty() {
            out.extend(idx.files.iter().filter(|f| p.linked.iter().any(|g| trimtest_core::glob::matches(g, f))).cloned());
        }
        out
    }

    fn ancestors_dirs_contain_tests(rel: &str) -> bool {
        rel.split('/').any(|c| {
            let l = c.to_ascii_lowercase();
            l.contains("test") || l.contains("spec")
        })
    }

    fn class_names(&self, rel: &str) -> Option<(Vec<String>, bool)> {
        static CLS: OnceLock<Regex> = OnceLock::new();
        static NS: OnceLock<Regex> = OnceLock::new();
        static ABS: OnceLock<Regex> = OnceLock::new();
        if ext(rel) != "cs" {
            return None;
        }
        let text = std::fs::read_to_string(self.abs.join(strip_root(&self.root, rel))).ok()?;
        let cls: Vec<String> = re(&CLS, r"\bclass\s+([A-Za-z_]\w*)").captures_iter(&text).map(|c| c[1].to_string()).collect();
        if cls.is_empty() {
            return None;
        }
        let nss: BTreeSet<String> = re(&NS, r"(?m)^\s*namespace\s+([\w.]+)").captures_iter(&text).map(|c| c[1].to_string()).collect();
        let abstract_base = re(&ABS, r"\babstract\s+class\b").is_match(&text);
        let prefix = if nss.len() == 1 { format!("{}.", nss.iter().next().unwrap()) } else { String::new() };
        let mut v: Vec<String> = cls.into_iter().map(|c| format!("{prefix}{c}")).collect();
        v.sort();
        v.dedup();
        Some((v, abstract_base))
    }
}

fn re_compile() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"(?is)<Compile\b[^>]*?\bInclude\s*=\s*["']([^"']+)["']"#)
}

/// Code a coverage report may leave out or never show lines for: records, attribute and exception types, assembly
/// attributes, abstract bases, source generators and analyzers (they run at compile time, not in the test).
fn inert_cs(src: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(
        &RE,
        r"\bconst\b|\benum\b|\binterface\b|\bstruct\b|\bdelegate\b|\brecord\b|\babstract\b|\[\s*assembly\s*:|:\s*(?:[\w.]+\.)?(?:\w*Attribute|\w*Exception)\b|ISourceGenerator|IIncrementalGenerator|DiagnosticAnalyzer|\[\s*Generator\b|ExcludeFromCodeCoverage|GeneratedCode|auto-generated",
    )
    .is_match(src)
}

fn test_attr() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"[\[,]\s*(?:global::)?(?:\w+\.)*(?:\w*(?:Fact|Theory)|\w*Test(?:Method|Case|CaseSource|Fixture|Class)?|Property)(?:Attribute)?\s*[\](,]")
}

fn opaque_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        // `System.Type.GetType(name)` loads a type by a computed name. The receiver can be any alias of
        // `System.Type` (`using RT = System.Type;`) or a `using static System.Type`, so match any
        // `GetType` call that takes an argument: `Object.GetType()` takes none and loads nothing.
        // A comment may sit between the name and the argument list.
        r"Assembly\.(?:Load|LoadFrom|LoadFile|GetExecutingAssembly|GetCallingAssembly|GetEntryAssembly)|\.GetTypes\s*\(|GetExportedTypes|(?:[\w.]+\.)?GetType(?:\s|/\*[\s\S]*?\*/|//[^\n]*\n)*\(\s*[^)\s]|\bType\.GetType\b|Activator\.Create\w*|\.Assembly\b|\bAppDomain\b|AssemblyLoadContext|DependencyContext|\.AddAssembly|ModuleInitializer|CSharpScript|MetadataReference",
    )
}

fn io_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        r"\bFile\.|\bDirectory\.|GetManifestResource|ConfigurationBuilder|AddJsonFile|WebApplicationFactory|WebApplication\.Create|Host\.CreateDefault|ResourceManager|AppContext\.BaseDirectory|TestContext\.|Assembly\.Location|EmbeddedResource",
    )
}

const DATA_EXT: &[&str] = &["json", "xml", "yaml", "yml", "txt", "csv", "sql", "config", "xsd", "html", "bin", "dat", "pem", "cer", "pfx", "md", "resx", "snap", "approved"];

impl Adapter for Dotnet {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "dotnet".into()
        } else {
            format!("dotnet@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        if !under_root(&self.root, rel) {
            return false;
        }
        match ext(rel).to_ascii_lowercase().as_str() {
            "csproj" | "fsproj" | "vbproj" => true,
            // F# and VB sources are only hashed and traced per project (see `extract`).
            "cs" | "fs" | "fsi" | "fsx" | "vb" | "razor" | "cshtml" | "xaml" | "axaml" | "resx" => !self.is_build_output(rel),
            _ => false,
        }
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        match ext(rel).to_ascii_lowercase().as_str() {
            "cs" => fp_clike(src, &CS_STYLE),
            _ => hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static NS: OnceLock<Regex> = OnceLock::new();
        static CHAIN: OnceLock<Regex> = OnceLock::new();
        static GLOBAL: OnceLock<Regex> = OnceLock::new();
        static DERIVED: OnceLock<Regex> = OnceLock::new();
        static CLASS: OnceLock<Regex> = OnceLock::new();
        static IDENT: OnceLock<Regex> = OnceLock::new();
        let e = ext(rel).to_ascii_lowercase();
        if is_proj_file(rel) {
            return Extracted { imports: vec!["@files".into(), "@refs".into()], ..Default::default() };
        }
        // Limit: F# and VB sources are not parsed (no namespaces, no test attributes). Such a file depends on every
        // file of its own project and on the projects that project references; every file of a test project counts
        // as a test and runs the whole project. A C# project depends on a referenced `.fsproj`/`.vbproj` through its
        // hub, which points at all of that project's files. This over-selects on purpose.
        if matches!(e.as_str(), "fs" | "fsi" | "fsx" | "vb") {
            let is_test = self.project_of(rel).and_then(|k| self.projects.get(k)).map(|p| p.test).unwrap_or(false);
            return Extracted { imports: vec!["@files".into(), "@proj".into(), "@linked".into()], provides: vec![], is_test, reads: vec![] };
        }
        let mut imports: BTreeSet<String> = BTreeSet::new();
        let mut provides: Vec<String> = Vec::new();
        imports.insert("@proj".into());
        imports.insert("@linked".into());
        imports.insert("@global".into());
        imports.insert("ns:".into());
        let mut declared: BTreeSet<String> = BTreeSet::new();
        for c in re(&NS, r"(?m)^\s*(?:@)?namespace\s+([\w.]+)").captures_iter(src) {
            declared.insert(c[1].to_string());
        }
        for n in &declared {
            // A namespace sees its own types and those of every parent namespace.
            let mut acc = String::new();
            for part in n.split('.') {
                if !acc.is_empty() {
                    acc.push('.');
                }
                acc.push_str(part);
                imports.insert(format!("ns:{acc}"));
            }
            provides.push(format!("ns:{n}"));
            // Inside `namespace A.B`, `C.X` names `A.B.C.X`: a dotted name is written relative to its parents.
            let parts: Vec<&str> = n.split('.').collect();
            for i in 1..parts.len() {
                provides.push(format!("ns:{}", parts[i..].join(".")));
            }
        }
        for c in re(&CHAIN, r"[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)+").find_iter(src) {
            let mut acc = String::new();
            for part in c.as_str().split('.') {
                if !acc.is_empty() {
                    acc.push('.');
                }
                acc.push_str(part);
                imports.insert(format!("ns:{acc}"));
            }
        }
        let non_code = e != "cs";
        if non_code {
            provides.push("res".into());
        } else {
            if declared.is_empty() {
                provides.push("ns:".into());
            }
            if re(&GLOBAL, r"(?m)^\s*global\s+using\b").is_match(src) {
                provides.push("global".into());
            } else {
                imports.insert("@res".into());
            }
            if opaque_re().is_match(src) {
                imports.insert("@all".into());
            }
        }
        let is_test =
            e == "cs" && (test_attr().is_match(src) || (Self::ancestors_dirs_contain_tests(rel) && re(&DERIVED, r"(?m)\bclass\s+\w+(?:<[^>]*>)?\s*:\s*(?:[A-HJ-Z]\w*|I[a-z]\w*)").is_match(src)));
        if is_test {
            // A test file is not visible to its namespace neighbours (every test file of a project often shares one
            // namespace): other files reach it only by naming one of its classes.
            provides.retain(|p| !p.starts_with("ns:"));
            for c in re(&CLASS, r"\bclass\s+([A-Za-z_]\w*)").captures_iter(src) {
                provides.push(format!("tc:{}", &c[1]));
            }
        }
        for t in re(&IDENT, r"\b[A-Z][A-Za-z0-9_]*\b").find_iter(src) {
            imports.insert(format!("tc:{}", t.as_str()));
        }
        let reads = if io_re().is_match(src) {
            let base = if self.root.is_empty() { String::new() } else { format!("{}/", self.root.trim_end_matches('/')) };
            DATA_EXT.iter().map(|x| format!("{base}**/*.{x}")).collect()
        } else {
            vec![]
        };
        Extracted { imports: imports.into_iter().collect(), provides, is_test, reads }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let all = || idx.files.iter().cloned().collect::<Vec<_>>();
        let proj = self.project_of(from);
        match spec {
            "@all" => all(),
            "@files" => match proj {
                Some(k) if self.projects[k].opaque => all(),
                Some(k) => self.files_of(k, idx),
                None => vec![],
            },
            "@refs" => self.ref_hubs(from, idx, true),
            "@proj" if is_proj_file(from) => vec![],
            "@proj" => self.ref_hubs(from, idx, false),
            "@linked" => proj.map(|_| self.projects_of(from).iter().filter(|k| Some(**k) != proj).flat_map(|k| self.files_of(k, idx)).collect()).unwrap_or_default(),
            "@global" | "@res" => {
                let key = if spec == "@global" { "global" } else { "res" };
                let mut out: Vec<String> = idx.provided(key).into_iter().filter(|f| self.same_project(from, f)).collect();
                if spec == "@global" {
                    // `<Using Include>` items in the project file apply to every file of the project.
                    for k in self.projects_of(from) {
                        for n in &self.projects[k].usings {
                            out.extend(idx.provided(&format!("ns:{n}")));
                        }
                    }
                }
                out
            }
            s if s.starts_with("ns:") || s.starts_with("tc:") => idx.provided(s).into_iter().filter(|f| self.same_project(from, f)).collect(),
            _ => vec![],
        }
    }
    fn full_run_triggers(&self) -> Vec<String> {
        [
            "*.csproj",
            "*.fsproj",
            "*.vbproj",
            "*.sln",
            "*.slnx",
            "*.props",
            "*.targets",
            "*.projitems",
            "*.shproj",
            "global.json",
            "nuget.config",
            "NuGet.Config",
            "packages.lock.json",
            "dotnet-tools.json",
            "*.runsettings",
            "xunit.runner.json",
            "*.ruleset",
            ".editorconfig",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let dotnet = |extra: &[String]| Command { cwd: self.root.clone(), argv: ["dotnet".to_string(), "test".to_string()].into_iter().chain(extra.iter().cloned()).collect() };
        if all {
            // Explicit test projects first: `dotnet test X.sln` exits 0 with only a warning when the solution file
            // lists nothing it can restore, which would read as a green run of zero tests.
            // A project that no package marks as a test project still runs when its path says it is one.
            let mut flagged: Vec<&String> = self.projects.iter().filter(|(_, p)| p.test).map(|(k, _)| k).collect();
            if !flagged.is_empty() {
                flagged.extend(self.projects.iter().filter(|(k, p)| !p.test && Self::ancestors_dirs_contain_tests(strip_root(&self.root, k))).map(|(k, _)| k));
            }
            if !flagged.is_empty() {
                return flagged.into_iter().map(|k| dotnet(&[safe_arg(strip_root(&self.root, k))])).collect();
            }
            if self.solutions.len() == 1 {
                return vec![dotnet(&[safe_arg(strip_root(&self.root, &self.solutions[0]))])];
            }
            return vec![dotnet(&[])];
        }
        // Group the tests by project; a test with no usable class name runs its whole project.
        let mut groups: BTreeMap<Option<String>, (BTreeSet<String>, bool)> = BTreeMap::new();
        for t in tests {
            let key = self.project_of(t).map(String::from);
            let g = groups.entry(key).or_default();
            match self.class_names(t) {
                Some((names, false)) => g.0.extend(names),
                _ => g.1 = true,
            }
        }
        let mut out = Vec::new();
        for (key, (names, whole)) in groups {
            let mut base: Vec<String> = key.iter().map(|k| safe_arg(strip_root(&self.root, k))).collect();
            if whole || names.is_empty() {
                out.push(dotnet(&base));
                continue;
            }
            base.push("--filter".into());
            let mut chunk: Vec<String> = Vec::new();
            let mut len = 0;
            let flush = |chunk: &mut Vec<String>, out: &mut Vec<Command>| {
                if !chunk.is_empty() {
                    let mut argv = base.clone();
                    argv.push(chunk.iter().map(|n| format!("FullyQualifiedName~{n}")).collect::<Vec<_>>().join("|"));
                    out.push(dotnet(&argv));
                    chunk.clear();
                }
            };
            for n in names {
                if len + n.len() > 6000 {
                    flush(&mut chunk, &mut out);
                    len = 0;
                }
                len += n.len() + 20;
                chunk.push(n);
            }
            flush(&mut chunk, &mut out);
        }
        out
    }

    fn spawns_processes(&self, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        re(&RE, r"\bProcess\.Start\b|\bnew\s+Process\b|\bProcessStartInfo\b|\bCliWrap\b|\bCli\.Wrap\b|\bAppDomain\.CreateDomain\b").is_match(src)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        crate::util::tool_output(&["dotnet", "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        if !test.ends_with(".cs") {
            return None;
        }
        // The collector is a package of the test project: without it `dotnet test` would silently measure nothing,
        // and adding it would edit the user's project. A project with its own coverlet settings is theirs to keep.
        let proj_file = self.project_of(test)?.to_string();
        let proj_dir = self.projects.get(&proj_file)?.dir.clone();
        let read = |rel: &str| std::fs::read_to_string(abs_root.join(rel)).unwrap_or_default();
        let mut manifests = vec![proj_file.clone()];
        let mut d = proj_dir.clone();
        loop {
            for n in ["Directory.Build.props", "Directory.Build.targets", "Directory.Packages.props"] {
                manifests.push(join(&d, n));
            }
            if d.is_empty() {
                break;
            }
            d = parent(&d).to_string();
        }
        let text: String = manifests.iter().map(|m| read(m)).collect::<Vec<_>>().join("\n");
        if !text.contains("coverlet.collector") || text.contains("coverlet.msbuild") || text.contains("RunSettingsFilePath") {
            return None;
        }
        let all = crate::cov::project_files(abs_root);
        if all.iter().any(|f| f.ends_with(".runsettings") && under_root(&proj_dir, f)) {
            return None;
        }
        let dir = scratch.join("dotnet");
        let mut steps = Vec::new();
        for mut c in self.run_commands(&[test.to_string()], false) {
            c.argv.extend(["--collect:XPlat Code Coverage".to_string(), "--results-directory".to_string(), dir.display().to_string()]);
            steps.push((c, vec![]));
        }
        let (d1, d2, root, test, proj_dir) = (dir.clone(), dir, abs_root.to_path_buf(), test.to_string(), proj_dir);
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&d1);
                let _ = std::fs::create_dir_all(&d1);
            }),
            steps,
            parse: Box::new(move || {
                let mut cov = Covered::default();
                let mut reports = Vec::new();
                let mut stack = vec![d2.clone()];
                while let Some(dir) = stack.pop() {
                    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                        let p = e.path();
                        if p.is_dir() {
                            stack.push(p);
                        } else if p.file_name().map(|n| n.to_string_lossy().contains("coverage.cobertura")).unwrap_or(false) {
                            reports.push(p);
                        }
                    }
                }
                if reports.is_empty() {
                    // No report: the collector did not run (not restored, a runner that bypasses it).
                    cov.unmapped = true;
                    return Ok(cov);
                }
                let mut resolved = false;
                let mut listed = false;
                for r in reports {
                    let (sources, files) = crate::cov::cobertura_files(&std::fs::read_to_string(&r)?)?;
                    for (f, lines, _) in files {
                        if lines.is_empty() {
                            continue;
                        }
                        listed = true;
                        let cands: Vec<String> =
                            if Path::new(&f).is_absolute() || sources.is_empty() { vec![f.clone()] } else { sources.iter().map(|s| format!("{}/{}", s.trim_end_matches(['/', '\\']), f)).collect() };
                        // A relative name is joined to the one `<source>` under which the file exists.
                        let found = cands.iter().find(|c| Path::new(c.as_str()).is_file());
                        resolved |= found.is_some();
                        let rel = found.or(cands.first()).and_then(|c| crate::cov::to_repo_rel(&root, &root, c));
                        if let Some(rel) = rel {
                            cov.files.insert(rel);
                        }
                    }
                }
                if listed && !resolved {
                    // Deterministic builds report `/_/src/...`: no path names a file here, so nothing was measured.
                    cov.files.clear();
                    cov.unmapped = true;
                    return Ok(cov);
                }
                // The test assembly is never instrumented: the test file and its project's helpers always count.
                cov.files.insert(test.clone());
                let mut opaque = (*crate::cov::untraceable_files(&root, "dotnet", &["cs"], &|_, src| {
                    // Constants and enum members are inlined at compile time, interfaces and structs may carry no
                    // executable line, and excluded or generated code is left out of the report on purpose.
                    inert_cs(src)
                }))
                .clone();
                opaque.extend(crate::cov::project_files(&root).iter().filter(|f| f.ends_with(".cs") && under_root(&proj_dir, f)).cloned());
                cov.opaque = opaque;
                Ok(cov)
            }),
        })
    }
}

impl Dotnet {
    /// Hub (project file) of every project `from` references. With `of_project` set, `from` is itself a project file.
    fn ref_hubs(&self, from: &str, idx: &Index, of_project: bool) -> Vec<String> {
        let key = if of_project { Some(from) } else { self.project_of(from) };
        let Some(p) = key.and_then(|k| self.projects.get(k)) else { return vec![] };
        if p.opaque {
            return idx.files.iter().cloned().collect();
        }
        let mut out = Vec::new();
        for r in &p.refs {
            // A reference to a project file we did not parse (a missing file, a shared project) cannot be traced.
            if self.projects.contains_key(r) && idx.has(r) {
                out.push(r.clone());
            } else {
                return idx.files.iter().cloned().collect();
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB: &str = r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>"#;
    const TESTS: &str = r#"<Project Sdk="Microsoft.NET.Sdk">
  <ItemGroup>
    <PackageReference Include="Microsoft.NET.Test.Sdk" Version="17.8.0" />
    <PackageReference Include="xunit" Version="2.6.2" />
    <ProjectReference Include="..\Lib\Lib.csproj" />
  </ItemGroup>
</Project>"#;

    fn adapter() -> Dotnet {
        Dotnet::from_texts("", &[("src/Lib/Lib.csproj".into(), LIB.into()), ("tests/Lib.Tests/Lib.Tests.csproj".into(), TESTS.replace("..\\Lib\\", "..\\..\\src\\Lib\\"))])
    }

    /// Build the index the way `scan` does and return the resolved edges of `from`.
    fn edges(a: &Dotnet, files: &[(&str, &str)], from: &str) -> BTreeSet<String> {
        let mut idx = Index::default();
        let mut ex = BTreeMap::new();
        for (rel, src) in files {
            if !a.owns(rel) {
                continue;
            }
            let e = a.extract(rel, src);
            idx.files.insert(rel.to_string());
            for s in &e.provides {
                idx.provides.entry(s.clone()).or_default().push(rel.to_string());
            }
            ex.insert(rel.to_string(), e);
        }
        ex[from].imports.iter().flat_map(|s| a.resolve(from, s, &idx)).filter(|t| t != from).collect()
    }

    #[test]
    fn project_file_parsing() {
        let p = parse_proj("tests/T/T.csproj", TESTS);
        assert_eq!(p.refs, vec!["tests/Lib/Lib.csproj".to_string()]);
        assert!(p.test && !p.opaque);
        assert!(!parse_proj("a/A.csproj", LIB).test);
        let linked = parse_proj("a/A.csproj", r#"<Project><ItemGroup><Compile Include="..\Shared\*.cs" /><Using Include="Acme.Core" /></ItemGroup></Project>"#);
        assert_eq!(linked.linked, vec!["Shared/*.cs".to_string()]);
        assert_eq!(linked.usings, vec!["Acme.Core".to_string()]);
        assert!(parse_proj("a/A.csproj", r#"<Project><Import Project="..\S\S.projitems" /></Project>"#).opaque);
        assert!(parse_proj("a/A.csproj", r#"<Project><ProjectReference Include="$(Dir)\X.csproj" /></Project>"#).opaque);
    }

    #[test]
    fn extract_marks_test_files() {
        let a = adapter();
        let t = a.extract("tests/Lib.Tests/CalcTests.cs", "using Xunit;\nnamespace Lib.Tests;\npublic class CalcTests { [Fact] public void Adds() {} }\n");
        assert!(t.is_test);
        assert!(a.extract("tests/Lib.Tests/N.cs", "[TestFixture] class N { [Test] public void T() {} }").is_test);
        assert!(a.extract("tests/Lib.Tests/M.cs", "[TestClass] class M { [TestMethod] public void T() {} }").is_test);
        assert!(a.extract("tests/Lib.Tests/P.cs", "class P { [Theory, InlineData(1)] public void T(int i) {} }").is_test);
        assert!(!a.extract("src/Lib/Calc.cs", "namespace Lib; public class Calc { public int Add(int a, int b) => a + b; }").is_test);
        // A subclass of a test base class declares no attribute itself but still runs the inherited tests.
        assert!(a.extract("tests/Lib.Tests/Derived.cs", "namespace Lib.Tests; public class DerivedTests : BaseTests { }").is_test);
        assert!(!a.extract("src/Lib/Other.cs", "namespace Lib; public class Other : Base { }").is_test, "outside a test directory a subclass is no test");
        assert!(!a.extract("tests/Lib.Tests/Fakes.cs", "public class Fake : IService { }").is_test, "interfaces carry no tests");
    }

    #[test]
    fn extract_imports_namespaces_and_qualified_names() {
        let a = adapter();
        let e = a.extract("src/Lib/A.cs", "using System;\nusing Acme.Core;\nnamespace Acme.App.Web { class A { void F() { Other.Deep.Thing.Run(); } } }\n");
        assert!(e.imports.contains(&"ns:Acme.Core".to_string()));
        assert!(e.imports.contains(&"ns:Acme.App".to_string()), "parent namespaces are visible");
        assert!(e.imports.contains(&"ns:Other.Deep".to_string()), "a fully qualified name needs no using");
        assert_eq!(e.provides, vec!["ns:Acme.App.Web".to_string(), "ns:App.Web".to_string(), "ns:Web".to_string()], "a namespace is also known by its dot-suffixes");
    }

    #[test]
    fn namespace_and_project_edges_resolve() {
        let a = adapter();
        let files = [
            ("src/Lib/Calc.cs", "namespace Lib;\npublic class Calc {}\n"),
            ("src/Lib/Other.cs", "namespace Other;\npublic class Other {}\n"),
            ("src/Lib/Unrelated.cs", "namespace Unrelated;\nclass U {}\n"),
            ("src/Lib/Lib.csproj", LIB),
            ("tests/Lib.Tests/CalcTests.cs", "using Lib;\nusing Other;\nnamespace Lib.Tests;\npublic class CalcTests { [Fact] public void T() {} }\n"),
            ("tests/Lib.Tests/Helper.cs", "namespace Lib.Tests;\nclass Helper {}\n"),
            ("tests/Lib.Tests/Lib.Tests.csproj", &TESTS.replace("..\\Lib\\", "..\\..\\src\\Lib\\")),
        ];
        let e = edges(&a, &files, "tests/Lib.Tests/CalcTests.cs");
        // Same project, same namespace.
        assert!(e.contains("tests/Lib.Tests/Helper.cs"));
        // The referenced project is reached through its project file, which points at every .cs of that project.
        assert!(e.contains("src/Lib/Lib.csproj"));
        let hub = edges(&a, &files, "src/Lib/Lib.csproj");
        assert!(hub.contains("src/Lib/Calc.cs") && hub.contains("src/Lib/Unrelated.cs"), "{hub:?}");
        // The hub reaches only its own project.
        assert!(!hub.iter().any(|f| f.starts_with("tests/")));
    }

    #[test]
    fn test_files_sharing_a_namespace_do_not_depend_on_each_other() {
        let a = adapter();
        let files = [
            ("tests/Lib.Tests/ATests.cs", "using Xunit;\nnamespace Lib.Tests;\npublic class ATests { [Fact] public void T() {} }\n"),
            ("tests/Lib.Tests/BTests.cs", "using Xunit;\nnamespace Lib.Tests;\npublic class BTests : ATests { [Fact] public void U() {} }\n"),
            ("tests/Lib.Tests/CTests.cs", "using Xunit;\nnamespace Lib.Tests;\npublic class CTests { [Fact] public void T() {} }\n"),
            ("tests/Lib.Tests/Helper.cs", "namespace Lib.Tests;\nclass Helper {}\n"),
            ("src/Lib/Lib.csproj", LIB),
            ("tests/Lib.Tests/Lib.Tests.csproj", &TESTS.replace("..\\Lib\\", "..\\..\\src\\Lib\\")),
        ];
        let e = edges(&a, &files, "tests/Lib.Tests/BTests.cs");
        assert!(e.contains("tests/Lib.Tests/ATests.cs"), "naming a base test class is a dependency: {e:?}");
        assert!(!e.contains("tests/Lib.Tests/CTests.cs"), "{e:?}");
        assert!(e.contains("tests/Lib.Tests/Helper.cs"), "a helper in the namespace stays visible: {e:?}");
    }

    #[test]
    fn reference_to_an_unparsed_project_depends_on_everything() {
        let a = Dotnet::from_texts("", &[("t/T.csproj".into(), r#"<Project><ProjectReference Include="..\fs\Core.fsproj" /></Project>"#.into())]);
        let files = [("t/T.csproj", "x"), ("t/A.cs", "class A {}"), ("fs/Core.fsproj", "x")];
        let e = edges(&a, &files, "t/A.cs");
        assert!(e.contains("t/T.csproj"), "{e:?}");
        let hub = edges(&a, &files, "t/T.csproj");
        assert!(hub.contains("t/A.cs"), "an unreadable reference makes the hub depend on all files: {hub:?}");
    }

    #[test]
    fn reflection_is_opaque() {
        let a = adapter();
        let files = [
            ("src/Lib/Calc.cs", "namespace Lib; class Calc {}"),
            ("tests/Lib.Tests/DiTests.cs", "class DiTests { [Fact] void T() { var t = typeof(Calc).Assembly.GetTypes(); } }"),
            ("src/Lib/Lib.csproj", LIB),
            ("tests/Lib.Tests/Lib.Tests.csproj", &TESTS.replace("..\\Lib\\", "..\\..\\src\\Lib\\")),
        ];
        let e = edges(&a, &files, "tests/Lib.Tests/DiTests.cs");
        assert!(e.contains("src/Lib/Calc.cs"), "assembly scanning depends on every file: {e:?}");
    }

    /// Dynamic loading by name: each call below can reach any type of the project, so the test file must depend on all of it.
    #[test]
    fn dynamic_loading_by_name_is_opaque() {
        let a = adapter();
        let calls = [
            ("activator", r#"var o = Activator.CreateInstance("Lib", "Lib.Calc");"#),
            ("type_get_type", r#"var t = Type.GetType("Lib.Calc, Lib");"#),
            ("assembly_load", r#"var asm = Assembly.Load("Lib");"#),
        ];
        for (name, call) in calls {
            let body = format!("using System; using System.Reflection; class DiTests {{ [Fact] void T() {{ {call} }} }}");
            let files = [
                ("src/Lib/Calc.cs", "namespace Lib; class Calc {}"),
                ("tests/Lib.Tests/DiTests.cs", body.as_str()),
                ("src/Lib/Lib.csproj", LIB),
                ("tests/Lib.Tests/Lib.Tests.csproj", &TESTS.replace("..\\Lib\\", "..\\..\\src\\Lib\\")),
            ];
            let e = edges(&a, &files, "tests/Lib.Tests/DiTests.cs");
            assert!(e.contains("src/Lib/Calc.cs"), "{name} loads a type by name, so it depends on every file: {e:?}");
        }
    }

    /// An alias of `System.Type` still loads a type by a computed name, so the file must still depend on every file.
    #[test]
    fn aliased_type_get_type_is_opaque() {
        let a = adapter();
        let src = r#"using System; using RuntimeType = System.Type; class DiTests { [Fact] void T() { var n = "Lib.Calc, Lib"; var t = RuntimeType.GetType(n, true); } }"#;
        let e = a.extract("tests/Lib.Tests/DiTests.cs", src);
        assert!(e.imports.iter().any(|i| i == "@all"), "an aliased Type.GetType loads a type by name: {:?}", e.imports);
    }

    /// The alias need not be named after the type: `GetType` is `System.Type`'s only method that takes a name,
    /// and `System.Object.GetType()` takes no argument, so any argument-taking `GetType` loads by name.
    #[test]
    fn any_get_type_call_with_an_argument_is_opaque() {
        let a = adapter();
        let calls = [
            ("arbitrary alias", r#"using System; using RT = System.Type; class DiTests { [Fact] void T() { var n = "Lib.Calc, Lib"; var t = RT.GetType(n, true); } }"#),
            ("static using", r#"using System; using static System.Type; class DiTests { [Fact] void T() { var t = GetType("Lib.Calc, Lib"); } }"#),
            ("qualified", r#"using System; class DiTests { [Fact] void T() { var t = System.Type.GetType("Lib.Calc, Lib"); } }"#),
            ("generic alias", r#"using System; using T2 = System.Type; class DiTests { [Fact] void T<V>() { var t = T2.GetType("Lib.Calc", false); } }"#),
            ("block comment before the argument list", r#"using System; using RT = System.Type; class DiTests { [Fact] void T() { var t = RT.GetType /* load by name */ ("Lib.Calc, Lib"); } }"#),
            ("line comment before the argument list", "using System; using RT = System.Type; class DiTests { [Fact] void T() { var t = RT.GetType // load by name\n (\"Lib.Calc, Lib\"); } }"),
        ];
        for (name, src) in calls {
            let e = a.extract("tests/Lib.Tests/DiTests.cs", src);
            assert!(e.imports.iter().any(|i| i == "@all"), "{name} loads a type by name: {:?}", e.imports);
        }
        // An instance call takes no argument and only reports the runtime type: it loads nothing.
        let plain = "using System; class DiTests { [Fact] void T() { var n = new object().GetType().Name; } }";
        assert!(!a.extract("tests/Lib.Tests/DiTests.cs", plain).imports.iter().any(|i| i == "@all"), "an argument-less GetType is not opaque");
    }

    /// The loader and the plugin can be separate projects with no `ProjectReference` between them, so the
    /// named import cannot find the plugin: only the opaque wildcard reaches it. An aliased `GetType` must
    /// therefore widen, or a plugin change omits the loader test that exercises it.
    #[test]
    fn an_aliased_get_type_reaches_a_plugin_in_another_project() {
        // The projects match the fixture, so the loader and plugin boundaries are real: the loader has no
        // ProjectReference to the plugin, and only the opaque wildcard can reach it.
        let a = Dotnet::from_texts("", &[("src/Plugin/Plugin.csproj".into(), LIB.into()), ("tests/Loader.Tests/Loader.Tests.csproj".into(), LIB.into())]);
        // The type name is computed, so no string literal names the plugin: only GetType can reach it.
        let loader = r#"using System; using RT = System.Type; namespace Loader.Tests; public class LoadTests { [Fact] void T() { var n = Console.ReadLine(); var t = RT.GetType /* load by name */ (n, true); } }"#;
        let files = [
            ("src/Plugin/Thing.cs", "namespace Plugin; public class Thing {}"),
            ("src/Plugin/Plugin.csproj", LIB),
            ("tests/Loader.Tests/LoadTests.cs", loader),
            ("tests/Loader.Tests/Loader.Tests.csproj", LIB),
        ];
        let e = edges(&a, &files, "tests/Loader.Tests/LoadTests.cs");
        assert!(e.contains("src/Plugin/Thing.cs"), "an aliased GetType can load the plugin, so the test depends on it: {e:?}");
    }

    /// A method-group reference (`Func<string, Type?> resolve = Type.GetType;`) loads a type by name through a
    /// delegate: there is no argument list to match. The plugin can be another project with no
    /// `ProjectReference`, so only the opaque wildcard reaches it (CodeRabbit 4847856334).
    #[test]
    fn a_type_get_type_method_group_is_opaque() {
        let a = Dotnet::from_texts("", &[("src/Plugin/Plugin.csproj".into(), LIB.into()), ("tests/Loader.Tests/Loader.Tests.csproj".into(), LIB.into())]);
        // The type name is computed, so no string literal names the plugin: only GetType can reach it.
        let loader =
            r#"using System; namespace Loader.Tests; public class LoadTests { [Fact] void T() { var n = Console.ReadLine(); Func<string, Type?> resolve = Type.GetType; var t = resolve(n); } }"#;
        let files = [
            ("src/Plugin/Thing.cs", "namespace Plugin; public class Thing {}"),
            ("src/Plugin/Plugin.csproj", LIB),
            ("tests/Loader.Tests/LoadTests.cs", loader),
            ("tests/Loader.Tests/Loader.Tests.csproj", LIB),
        ];
        let e = edges(&a, &files, "tests/Loader.Tests/LoadTests.cs");
        assert!(e.contains("src/Plugin/Thing.cs"), "a Type.GetType method group can load the plugin, so the test depends on it: {e:?}");
    }

    #[test]
    fn global_usings_and_project_usings_link_namespaces() {
        let a = Dotnet::from_texts("", &[("p/P.csproj".into(), r#"<Project><ItemGroup><Using Include="Acme.Core" /></ItemGroup></Project>"#.into())]);
        let files = [
            ("p/P.csproj", "x"),
            ("p/Usings.cs", "global using Acme.Util;\n"),
            ("p/Util.cs", "namespace Acme.Util; class U {}"),
            ("p/Core.cs", "namespace Acme.Core; class C {}"),
            ("p/A.cs", "class A { U u; C c; }"),
        ];
        let e = edges(&a, &files, "p/A.cs");
        assert!(e.contains("p/Usings.cs"));
        assert!(e.contains("p/Core.cs"), "<Using Include> is a global using: {e:?}");
        assert!(edges(&a, &files, "p/Usings.cs").contains("p/Util.cs"), "the global using file reaches its namespace");
    }

    #[test]
    fn owns_skips_build_output() {
        let a = adapter();
        assert!(a.owns("src/Lib/Calc.cs"));
        assert!(a.owns("src/Lib/Lib.csproj"));
        assert!(!a.owns("src/Lib/obj/Debug/net8.0/Lib.AssemblyInfo.cs"));
        assert!(!a.owns("src/Lib/bin/Debug/net8.0/Gen.cs"));
        assert!(!a.owns("src/Lib/README.md"));
        let scoped = Dotnet { root: "svc".into(), ..adapter() };
        assert!(!scoped.owns("other/A.cs"));
    }

    #[test]
    fn fingerprint_ignores_comments_and_layout() {
        let a = adapter();
        let src = "namespace A; // c\nclass C { int F() { return 1; } /* x */ }\n";
        assert_eq!(a.fingerprint("a.cs", src), a.fingerprint("a.cs", "namespace A;\nclass C {\n  int F() {\n return 1;\n }\n}\n"));
        assert_ne!(a.fingerprint("a.cs", src), a.fingerprint("a.cs", &src.replace("return 1", "return 2")));
        assert_ne!(a.fingerprint("a.cs", "var s = \"a // b\";"), a.fingerprint("a.cs", "var s = \"a\";"));
    }

    #[test]
    fn full_run_triggers_cover_build_inputs() {
        let t = adapter().full_run_triggers();
        let hit = |p: &str| t.iter().any(|g| trimtest_core::glob::matches(g, p));
        for p in
            ["App.sln", "src/Lib/Lib.csproj", "Directory.Build.props", "Directory.Packages.props", "global.json", "nuget.config", "src/Lib/packages.lock.json", "xunit.runner.json", "build/x.targets"]
        {
            assert!(hit(p), "{p}");
        }
        assert!(!hit("src/Lib/Calc.cs"));
    }

    #[test]
    fn run_commands_filter_by_class_per_project_and_run_all() {
        let d = tempfile::tempdir().unwrap();
        for (rel, body) in [
            ("tests/Lib.Tests/CalcTests.cs", "namespace Lib.Tests;\npublic class CalcTests { [Fact] public void T() {} }\n"),
            ("tests/Lib.Tests/MoreTests.cs", "namespace Lib.Tests { public class MoreTests { [Fact] public void T() {} } }\n"),
            ("tests/Lib.Tests/Base.cs", "namespace Lib.Tests;\npublic abstract class Base { [Fact] public void T() {} }\n"),
        ] {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let mut a = adapter();
        a.abs = d.path().to_path_buf();
        let cmds = a.run_commands(&["tests/Lib.Tests/CalcTests.cs".into(), "tests/Lib.Tests/MoreTests.cs".into()], false);
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].argv, ["dotnet", "test", "tests/Lib.Tests/Lib.Tests.csproj", "--filter", "FullyQualifiedName~Lib.Tests.CalcTests|FullyQualifiedName~Lib.Tests.MoreTests"]);
        // An abstract base class's tests are reported under the derived classes: run the whole project.
        let cmds = a.run_commands(&["tests/Lib.Tests/Base.cs".into(), "tests/Lib.Tests/CalcTests.cs".into()], false);
        assert_eq!(cmds[0].argv, ["dotnet", "test", "tests/Lib.Tests/Lib.Tests.csproj"]);
        // Everything: the flagged test projects.
        let all = a.run_commands(&[], true);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].argv, ["dotnet", "test", "tests/Lib.Tests/Lib.Tests.csproj"]);
        // With no flagged test project, a solution at the root is the fallback.
        a.solutions = vec!["App.sln".into()];
        assert_eq!(a.run_commands(&[], true)[0].argv, ["dotnet", "test", "tests/Lib.Tests/Lib.Tests.csproj"], "flagged test projects are run explicitly");
        for p in a.projects.values_mut() {
            p.test = false;
        }
        assert_eq!(a.run_commands(&[], true)[0].argv, ["dotnet", "test", "App.sln"]);
    }

    #[test]
    fn roots_group_projects_that_reference_each_other() {
        let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
        m.insert("a/src".into(), vec!["Lib.csproj".into()]);
        m.insert("a/tests".into(), vec!["T.csproj".into()]);
        m.insert("b".into(), vec!["B.csproj".into()]);
        let read = |p: &str| if p == "a/tests/T.csproj" { r#"<ProjectReference Include="..\src\Lib.csproj" />"#.to_string() } else { String::new() };
        assert_eq!(roots(&m, &read), vec!["a".to_string(), "b".to_string()]);
        // A solution ties its members together.
        m.insert(String::new(), vec!["All.sln".into()]);
        let read = |p: &str| if p == "All.sln" { r#"Project("{X}") = "B", "b\B.csproj", "{Y}""#.to_string() } else { String::new() };
        let r = roots(&m, &read);
        assert!(r.contains(&String::new()), "{r:?}");
    }

    #[test]
    fn the_recorded_tier_needs_the_coverlet_collector_in_the_test_project() {
        let d = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let csproj = |extra: &str| format!("<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><PackageReference Include=\"xunit\" Version=\"2\" />{extra}</ItemGroup></Project>");
        let adapter = |text: &str| {
            std::fs::create_dir_all(d.path().join("tests")).unwrap();
            std::fs::write(d.path().join("tests/T.csproj"), text).unwrap();
            Dotnet { abs: d.path().to_path_buf(), ..Dotnet::from_texts("", &[("tests/T.csproj".to_string(), text.to_string())]) }
        };
        let measure = |a: &Dotnet| a.coverage("tests/CalcTests.cs", d.path(), scratch.path());
        assert!(measure(&adapter(&csproj(""))).is_none(), "without the collector `dotnet test` measures nothing");
        let with = csproj("<PackageReference Include=\"coverlet.collector\" Version=\"6.0.0\" />");
        let run = measure(&adapter(&with)).expect("measured");
        let argv = &run.steps[0].0.argv;
        assert!(argv.contains(&"--collect:XPlat Code Coverage".to_string()) && argv.contains(&"--results-directory".to_string()), "{argv:?}");
        assert!(measure(&adapter(&format!("{with}<!-- coverlet.msbuild -->"))).is_none(), "msbuild-driven coverage is the project's own");
    }

    #[test]
    fn a_missing_cobertura_report_is_untraceable_and_helpers_of_the_test_project_are_opaque() {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let text = "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><PackageReference Include=\"coverlet.collector\" Version=\"6\" /></ItemGroup></Project>";
        for (p, c) in [("tests/T.csproj", text), ("tests/Helper.cs", "class H {}"), ("src/Lib.cs", "class Lib { void F() {} }"), ("src/K.cs", "class K { const int X = 1; }"), ("src/app.json", "{}")] {
            std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(p), c).unwrap();
        }
        let a = Dotnet { abs: d.path().to_path_buf(), ..Dotnet::from_texts("", &[("tests/T.csproj".to_string(), text.to_string())]) };
        let run = a.coverage("tests/CalcTests.cs", d.path(), scratch.path()).unwrap();
        (run.before)();
        assert!((run.parse)().unwrap().unmapped);
        let report = scratch.path().join("dotnet/g/coverage.cobertura.xml");
        std::fs::create_dir_all(report.parent().unwrap()).unwrap();
        let lib = d.path().join("src/Lib.cs").display().to_string();
        std::fs::write(
            &report,
            format!("<coverage><packages><package><classes><class name=\"Lib\" filename=\"{lib}\"><lines><line number=\"1\" hits=\"3\"/></lines></class></classes></package></packages></coverage>"),
        )
        .unwrap();
        let c = (run.parse)().unwrap();
        assert!(!c.unmapped);
        assert!(c.files.contains("src/Lib.cs") && c.files.contains("tests/CalcTests.cs"), "{:?}", c.files);
        for f in ["src/K.cs", "src/app.json", "tests/Helper.cs"] {
            assert!(c.opaque.contains(f), "{f} cannot be proven by coverage: {:?}", c.opaque);
        }
        assert!(!c.opaque.contains("src/Lib.cs"));
    }

    #[test]
    fn a_namespace_is_reachable_through_its_dot_suffixes() {
        let a = adapter();
        let files = [("src/Lib/A.cs", "namespace Acme.Core;\nclass A { void F() { Util.Help(); } }\n"), ("src/Lib/H.cs", "namespace Acme.Core.Util;\nstatic class Help { }\n")];
        assert!(edges(&a, &files, "src/Lib/A.cs").contains("src/Lib/H.cs"), "`Util.` inside Acme.Core means Acme.Core.Util");
    }

    #[test]
    fn custom_test_attributes_make_a_test_file() {
        let a = adapter();
        for attr in ["LinuxFact", "ConditionalFact", "RetryTheory", "AutoDataTest", "MyTestMethod", "SomeTestCase", "Xunit.ConditionalFactAttribute"] {
            let src = format!("class P {{ [{attr}] public void T() {{}} }}");
            assert!(a.extract("tests/Lib.Tests/P.cs", &src).is_test, "{attr}");
        }
        assert!(!a.extract("src/Lib/P.cs", "class P { [Obsolete] [TestInitialize] void T() {} }").is_test);
    }

    #[test]
    fn types_that_coverage_cannot_see_are_inert() {
        for src in [
            "public record Point(int X, int Y);",
            "class MyAttr : Attribute { }",
            "class MyAttr : System.Attribute { }",
            "class Boom : Exception { public Boom(string m) : base(m) {} }",
            "class Boom : ArgumentException { }",
            "[assembly: InternalsVisibleTo(\"X.Tests\")]",
            "abstract class Base { }",
            "[Generator] class G : ISourceGenerator { }",
            "class G : IIncrementalGenerator { }",
            "class An : DiagnosticAnalyzer { }",
        ] {
            assert!(inert_cs(src), "{src}");
        }
        assert!(!inert_cs("class Lib { void F() { } }"));
    }

    fn cobertura_with(file: &str) -> (tempfile::TempDir, tempfile::TempDir, CoverageRun) {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let text = "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><PackageReference Include=\"coverlet.collector\" Version=\"6\" /></ItemGroup></Project>";
        std::fs::create_dir_all(d.path().join("tests")).unwrap();
        std::fs::write(d.path().join("tests/T.csproj"), text).unwrap();
        let a = Dotnet { abs: d.path().to_path_buf(), ..Dotnet::from_texts("", &[("tests/T.csproj".to_string(), text.to_string())]) };
        let run = a.coverage("tests/CalcTests.cs", d.path(), scratch.path()).unwrap();
        (run.before)();
        let report = scratch.path().join("dotnet/g/coverage.cobertura.xml");
        std::fs::create_dir_all(report.parent().unwrap()).unwrap();
        std::fs::write(&report, format!("<coverage><sources><source>/_/</source></sources><packages><package><classes><class name=\"Lib\" filename=\"{file}\"><lines><line number=\"1\" hits=\"3\"/></lines></class></classes></package></packages></coverage>")).unwrap();
        (d, scratch, run)
    }

    #[test]
    fn a_report_whose_paths_resolve_to_nothing_is_untraceable() {
        // Deterministic builds rewrite source paths to `/_/src/...`: none exists here, so nothing was measured.
        let (_d, _s, run) = cobertura_with("src/Lib.cs");
        assert!((run.parse)().unwrap().unmapped, "no report path resolved to a file of the repo");
    }

    #[test]
    fn directory_build_props_apply_to_every_project_below_them() {
        let props = r#"<Project><ItemGroup><PackageReference Include="xunit" /><ProjectReference Include="src/Lib/Lib.csproj" /><Using Include="Acme.Common" /></ItemGroup></Project>"#;
        let a = Dotnet::from_texts_and_props("", &[("src/Lib/Lib.csproj".into(), LIB.into()), ("tests/T/T.csproj".into(), LIB.into())], &[("Directory.Build.props".into(), props.into())]);
        let t = &a.projects["tests/T/T.csproj"];
        assert!(t.test, "xunit from Directory.Build.props makes a test project");
        assert!(t.refs.contains(&"src/Lib/Lib.csproj".to_string()), "{:?}", t.refs);
        assert!(t.usings.contains(&"Acme.Common".to_string()));
        let elsewhere = Dotnet::from_texts_and_props("", &[("x/Y/Y.csproj".into(), LIB.into())], &[("other/Directory.Build.props".into(), props.into())]);
        assert!(!elsewhere.projects["x/Y/Y.csproj"].test, "a props file applies only below its own directory");
    }

    #[test]
    fn a_full_run_includes_test_projects_with_no_recognised_package() {
        let a = Dotnet::from_texts("", &[("src/Lib/Lib.csproj".into(), LIB.into()), ("tests/A.Tests/A.Tests.csproj".into(), TESTS.into()), ("tests/B.Tests/B.Tests.csproj".into(), LIB.into())]);
        let argv: Vec<String> = a.run_commands(&[], true).iter().flat_map(|c| c.argv.clone()).collect();
        assert!(argv.iter().any(|x| x.contains("B.Tests")), "an unflagged test project must still run: {argv:?}");
        assert!(!argv.iter().any(|x| x.contains("src/Lib")), "{argv:?}");
    }

    #[test]
    fn verbatim_and_interpolated_strings_do_not_flip_quote_parity() {
        let a = adapter();
        // `@"C:\dir\"` ends at the quote: a later `"http://..."` must not be read as a comment hiding `Foo()`.
        for lit in [r#"@"C:\dir\""#, r#"$@"C:\{d}\""#, r#"@$"C:\{d}\""#, r#"$"a{x}\\""#, r#"@"say ""hi"" \""#, r#"$"{(c ? "a" : "b")}\\""#] {
            let src = |call: &str| format!("class C {{ void F() {{ var a = {lit}; var b = \"http://x\"; {call}(); }} }}");
            assert_ne!(a.fingerprint("a.cs", &src("Foo")), a.fingerprint("a.cs", &src("Bar")), "{lit}");
        }
        // Inside a verbatim string `//` and a backslash are text; an edit to them changes the fingerprint.
        assert_ne!(a.fingerprint("a.cs", r#"var s = @"a // b";"#), a.fingerprint("a.cs", r#"var s = @"a";"#));
        // Comments after the string are still ignored.
        assert_eq!(a.fingerprint("a.cs", r#"var s = @"C:\d\"; // c"#), a.fingerprint("a.cs", "var s = @\"C:\\d\\\";\n"));
        // An identifier with an `@` prefix is not a string.
        assert_eq!(a.fingerprint("a.cs", "var @class = 1; // c"), a.fingerprint("a.cs", "var @class = 1;"));
    }

    #[test]
    fn semicolon_separated_includes_are_split() {
        let p = parse_proj(
            "t/T.csproj",
            r#"<Project><ItemGroup><ProjectReference Include="..\A\A.csproj;..\B\B.csproj" /><Compile Include="..\S1\*.cs; ..\S2\X.cs" /><Using Include="Acme.A;Acme.B" /></ItemGroup></Project>"#,
        );
        assert_eq!(p.refs, vec!["A/A.csproj".to_string(), "B/B.csproj".to_string()]);
        assert_eq!(p.linked, vec!["S1/*.cs".to_string(), "S2/X.cs".to_string()]);
        assert_eq!(p.usings, vec!["Acme.A".to_string(), "Acme.B".to_string()]);
        let props = r#"<Project><ItemGroup><Compile Include="..\S1\*.cs;..\S2\X.cs" /></ItemGroup></Project>"#;
        let a = Dotnet::from_texts_and_props("", &[("t/T.csproj".into(), LIB.into())], &[("t/Directory.Build.props".into(), props.into())]);
        assert_eq!(a.projects["t/T.csproj"].linked, vec!["S1/*.cs".to_string(), "S2/X.cs".to_string()]);
    }

    /// Limit: F# and VB sources are not parsed. A `.fs`/`.vb` file depends on every file of its own project and on the
    /// projects it references; a project that references one depends on all of its files.
    #[test]
    fn fsharp_and_vb_projects_are_traced_and_their_tests_run() {
        let fs_tests = r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup><PackageReference Include="xunit" Version="2" /><ProjectReference Include="..\Lib\Lib.csproj" /></ItemGroup></Project>"#;
        let a = Dotnet::from_texts(
            "",
            &[
                ("src/Lib/Lib.csproj".into(), LIB.into()),
                ("tests/Fs.Tests/Fs.Tests.fsproj".into(), fs_tests.replace("..\\Lib", "..\\..\\src\\Lib")),
                ("tests/Vb.Tests/Vb.Tests.vbproj".into(), fs_tests.replace("..\\Lib", "..\\..\\src\\Lib")),
            ],
        );
        for f in ["tests/Fs.Tests/Fs.Tests.fsproj", "tests/Fs.Tests/Tests.fs", "tests/Vb.Tests/Tests.vb", "src/Lib/Calc.cs"] {
            assert!(a.owns(f), "{f}");
        }
        let files = [
            ("src/Lib/Lib.csproj", LIB),
            ("src/Lib/Calc.cs", "namespace Lib; public class Calc {}"),
            ("tests/Fs.Tests/Fs.Tests.fsproj", &fs_tests.replace("..\\Lib", "..\\..\\src\\Lib")),
            ("tests/Fs.Tests/Tests.fs", "module Tests\nlet ``adds`` () = ()"),
            ("tests/Fs.Tests/Helper.fs", "module Helper"),
            ("tests/Vb.Tests/Vb.Tests.vbproj", &fs_tests.replace("..\\Lib", "..\\..\\src\\Lib")),
            ("tests/Vb.Tests/Tests.vb", "Public Class T\nEnd Class"),
        ];
        // The F# test file reaches the C# project it references, and its own project's other files.
        let e = edges(&a, &files, "tests/Fs.Tests/Tests.fs");
        assert!(e.contains("src/Lib/Lib.csproj") && e.contains("tests/Fs.Tests/Helper.fs"), "{e:?}");
        let hub = edges(&a, &files, "tests/Fs.Tests/Fs.Tests.fsproj");
        assert!(hub.contains("tests/Fs.Tests/Tests.fs") && hub.contains("tests/Fs.Tests/Helper.fs"), "{hub:?}");
        assert!(a.extract("tests/Fs.Tests/Tests.fs", "module Tests").is_test && a.extract("tests/Vb.Tests/Tests.vb", "").is_test, "files of a test project are tests");
        assert!(!a.extract("src/Lib/Calc.cs", "namespace Lib; public class Calc {}").is_test);
        // A C# project referenced by an F# project reaches the F# tests through the hub chain.
        let hub = edges(&a, &files, "src/Lib/Lib.csproj");
        assert!(hub.contains("src/Lib/Calc.cs"));
        // An F# project referenced from C# no longer means "depends on everything".
        let cs_tests = r#"<Project><ItemGroup><PackageReference Include="xunit" /><ProjectReference Include="..\Core\Core.fsproj" /></ItemGroup></Project>"#;
        let b = Dotnet::from_texts("", &[("t/T.csproj".into(), cs_tests.into()), ("Core/Core.fsproj".into(), "<Project/>".into())]);
        let fl = [("t/T.csproj", "x"), ("t/A.cs", "class A {}"), ("Core/Core.fsproj", "x"), ("Core/Lib.fs", "module Lib"), ("Other/O.cs", "class O {}")];
        let e = edges(&b, &fl, "t/A.cs");
        assert!(e.contains("Core/Core.fsproj") && !e.contains("Other/O.cs"), "{e:?}");
        assert!(edges(&b, &fl, "Core/Core.fsproj").contains("Core/Lib.fs"));
        // Running the F# tests: the project is run whole, not filtered by a class name.
        let cmds = a.run_commands(&["tests/Fs.Tests/Tests.fs".to_string()], false);
        assert_eq!(cmds[0].argv, ["dotnet", "test", "tests/Fs.Tests/Fs.Tests.fsproj"]);
        assert_eq!(a.run_commands(&[], true).len(), 2, "both F# and VB test projects run in a full run");
    }

    #[test]
    fn tunit_and_expecto_projects_are_test_projects() {
        for pkg in ["TUnit", "Expecto"] {
            let p = parse_proj("t/T.csproj", &format!(r#"<Project><ItemGroup><PackageReference Include="{pkg}" Version="1" /></ItemGroup></Project>"#));
            assert!(p.test, "{pkg}");
        }
    }

    #[test]
    fn a_props_file_links_sources_below_its_own_directory_that_the_project_does_not_hold() {
        // `shared/` is inside the props file's directory but outside the project's: only the props file names it.
        let props = r#"<Project><ItemGroup><Compile Include="shared/*.cs" /></ItemGroup></Project>"#;
        let a = Dotnet::from_texts_and_props("", &[("src/App/App.csproj".into(), LIB.into())], &[("Directory.Build.props".into(), props.into())]);
        assert_eq!(a.projects["src/App/App.csproj"].linked, vec!["shared/*.cs".to_string()]);
    }
}
