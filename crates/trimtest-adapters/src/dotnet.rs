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
use trimtest_core::{hash_str, Adapter, Command, Extracted, Index};

const CS_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: false,
    backtick_strings: false,
    triple_quotes: true,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::Char,
    keep_comment: keep_nothing,
};

/// One project file, as far as test selection cares.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proj {
    /// Directory of the project file (repo-relative, "" = repo root).
    pub dir: String,
    /// Referenced project files (repo-relative). Anything that is not a `.csproj` is opaque to us.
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

/// Parse a project file at repo-relative `rel`.
pub fn parse_proj(rel: &str, text: &str) -> Proj {
    static REF: OnceLock<Regex> = OnceLock::new();
    static COMPILE: OnceLock<Regex> = OnceLock::new();
    static USING: OnceLock<Regex> = OnceLock::new();
    static TEST: OnceLock<Regex> = OnceLock::new();
    let dir = parent(rel).to_string();
    let mut p = Proj { dir: dir.clone(), ..Default::default() };
    for c in re(&REF, r#"(?is)<ProjectReference\b[^>]*?\bInclude\s*=\s*["']([^"']+)["']"#).captures_iter(text) {
        let inc = &c[1];
        match normalize(&join(&dir, inc)) {
            Some(t) if !inc.contains("$(") => p.refs.push(t),
            _ => p.opaque = true,
        }
    }
    for c in re(&COMPILE, r#"(?is)<Compile\b[^>]*?\bInclude\s*=\s*["']([^"']+)["']"#).captures_iter(text) {
        let inc = &c[1];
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
    for c in re(&USING, r#"(?is)<Using\b[^>]*?\bInclude\s*=\s*["']([^"']+)["']"#).captures_iter(text) {
        p.usings.push(c[1].to_string());
    }
    let low = text.to_ascii_lowercase();
    if low.contains(".projitems") || low.contains(".shproj") {
        p.opaque = true;
    }
    p.test = re(&TEST, r"(?i)Microsoft\.NET\.Test\.Sdk|xunit|nunit|mstest|<IsTestProject>\s*true|Microsoft\.Testing\.Platform").is_match(text);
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
                if n.to_ascii_lowercase().ends_with(".csproj") {
                    if let Ok(t) = std::fs::read_to_string(repo.join(&rel)) {
                        files.push((rel, t));
                    }
                } else if is_sln(n) && dir == root {
                    solutions.push(rel);
                }
            }
        }
        let mut d = Dotnet::from_texts(root, &files);
        d.abs = repo.join(root);
        d.solutions = solutions;
        d
    }

    pub fn from_texts(root: &str, files: &[(String, String)]) -> Dotnet {
        Dotnet { root: root.to_string(), abs: PathBuf::new(), projects: files.iter().map(|(r, t)| (r.clone(), parse_proj(r, t))).collect(), solutions: vec![] }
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
        let mut out: Vec<String> = idx.files.range(prefix.clone()..).take_while(|f| f.starts_with(&prefix)).filter(|f| ext(f) != "csproj" && self.project_of(f) == Some(key)).cloned().collect();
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

fn test_attr() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"[\[,]\s*(?:global::)?(?:\w+\.)*(?:Fact|Theory|SkippableFact|SkippableTheory|Test|TestCase|TestCaseSource|TestFixture|TestMethod|DataTestMethod|TestClass|Property)(?:Attribute)?\s*[\](,]")
}

fn opaque_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        r"Assembly\.(?:Load|LoadFrom|LoadFile|GetExecutingAssembly|GetCallingAssembly|GetEntryAssembly)|\.GetTypes\s*\(|GetExportedTypes|Type\.GetType\s*\(|\.Assembly\b|\bAppDomain\b|AssemblyLoadContext|DependencyContext|\.AddAssembly|ModuleInitializer|CSharpScript|MetadataReference",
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
            "csproj" => true,
            "cs" | "razor" | "cshtml" | "xaml" | "axaml" | "resx" => !self.is_build_output(rel),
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
        if e == "csproj" {
            return Extracted { imports: vec!["@files".into(), "@refs".into()], ..Default::default() };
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
            "@proj" if ext(from) == "csproj" => vec![],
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
            let flagged: Vec<&String> = self.projects.iter().filter(|(_, p)| p.test).map(|(k, _)| k).collect();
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
            // A reference to something that is not a `.csproj` we parsed (F#, VB, a missing file) cannot be traced.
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
        assert_eq!(e.provides, vec!["ns:Acme.App.Web".to_string()]);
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
    fn reference_to_a_non_csproj_project_depends_on_everything() {
        let a = Dotnet::from_texts("", &[("t/T.csproj".into(), r#"<Project><ProjectReference Include="..\fs\Core.fsproj" /></Project>"#.into()), ("fs/Core.fsproj".into(), "<Project/>".into())]);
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
}
