use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use trimtest_core::adapter::{strip_root, under_root};
use trimtest_core::{Adapter, Command, CoverageRun, Covered, EnvVars, Extracted, Index, Unit};
use trimtest_graph::{java_units, kotlin_units};

impl Jvm {
    /// Does the Maven build already run the JaCoCo agent? The project's own `pom.xml` may not say so: the agent
    /// is usually inherited from a parent pom, so ask Maven for the effective pom (once) and fall back to the
    /// text of the project's pom when that is not possible.
    fn maven_runs_jacoco_agent(&self, proj_abs: &Path, scratch: &Path, tool: &str) -> bool {
        *self.own_agent.get_or_init(|| {
            if pom_runs_jacoco_agent(&std::fs::read_to_string(proj_abs.join("pom.xml")).unwrap_or_default()) {
                return true;
            }
            let out = scratch.join("effective-pom.xml");
            effective_pom_runs_agent(tool, proj_abs, &out, EFFECTIVE_POM_TIMEOUT)
        })
    }
}

/// A Maven that cannot resolve plugins (offline, a stuck repository) must not hang the recording.
const EFFECTIVE_POM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// Ask Maven for the effective pom and look for the agent in it. Any failure, including a timeout, counts as
/// "the project does not run the agent".
fn effective_pom_runs_agent(tool: &str, proj_abs: &Path, out: &Path, timeout: std::time::Duration) -> bool {
    let argv = vec![tool.to_string(), "-B".to_string(), "-q".to_string(), "help:effective-pom".to_string(), format!("-Doutput={}", out.display())];
    let mut cmd = trimtest_core::proc::command(&argv, proj_abs);
    let ok = trimtest_core::proc::output_with_timeout(&mut cmd, timeout).map(|o| o.status.success()).unwrap_or(false);
    ok && pom_runs_jacoco_agent(&std::fs::read_to_string(out).unwrap_or_default())
}

/// Does this `pom.xml` already run the JaCoCo agent (`jacoco-maven-plugin` with a `prepare-agent` goal)?
fn pom_runs_jacoco_agent(pom: &str) -> bool {
    pom.contains("jacoco-maven-plugin") && pom.contains("prepare-agent")
}

/// Kotlin nests block comments; Java does not.
const KOTLIN_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: true,
    // `fun \`a // b\`()`: a backtick name is an identifier that may hold comment markers.
    backtick_strings: true,
    triple_quotes: true,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::KotlinChar,
    keep_comment: keep_nothing,
};
const JAVA_STYLE: Style = Style {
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

pub struct Jvm {
    pub root: String,
    pub gradle: bool,
    pub wrapper: bool,
    /// Absolute project directory (to read test sources when building runner filters).
    pub abs: std::path::PathBuf,
    /// Gradle `project(":x").projectDir = file("dir")` overrides: dir -> project path.
    pub project_dirs: BTreeMap<String, String>,
    /// Lazily built: every Java/Kotlin source file (repo-relative).
    pub files: OnceLock<Arc<Vec<String>>>,
    /// Lazily built: files whose use JaCoCo line coverage cannot prove.
    pub opaque: OnceLock<Arc<BTreeSet<String>>>,
    /// Lazily probed (Maven): does the build already run the JaCoCo agent itself?
    pub own_agent: OnceLock<bool>,
}

/// Surefire fails a run whose `-Dtest` matches nothing, which is what stops a vacuous pass. A reactor build
/// (`-pl x -am`, or a root with `<modules>`) builds modules that have no such test, so only there is it relaxed.
const LENIENT_MATCH: &str = "-Dsurefire.failIfNoSpecifiedTests=false";
const JACOCO_VERSION: &str = "0.8.12";
/// Gradle's daemon watches the file system to skip rescanning, and that watcher misses an edit made
/// shortly after a build (about 1 in 3 fresh projects on macOS): `compileJava` is then UP-TO-DATE, the
/// selected test runs against stale classes and passes. Always rescan. Gradle before 6.5 ignores this.
const NO_VFS_WATCH: &str = "-Dorg.gradle.vfs.watch=false";

const INIT_SCRIPT: &str = r#"
// Injected by trimtest: measure with JaCoCo without touching the project's build files.
allprojects { p ->
    p.plugins.withId('java') {
        p.pluginManager.apply('jacoco')
    }
}
gradle.projectsEvaluated {
    def javaProjects = rootProject.allprojects.findAll { it.plugins.hasPlugin('java') }
    javaProjects.each { p ->
        p.tasks.withType(JacocoReport).configureEach { r ->
            r.reports.xml.required = true
            r.reports.html.required = false
            // Cover every module's classes: a test may exercise code from its dependencies.
            javaProjects.each { q ->
                r.classDirectories.from(q.sourceSets.main.output.classesDirs)
                r.sourceDirectories.from(q.sourceSets.main.allSource.srcDirs)
            }
        }
    }
}
"#;

/// `src/androidTest/...`: instrumented tests, run on a device by `connectedAndroidTest`, never by `gradle test`.
pub(crate) fn is_android_test(rel: &str) -> bool {
    rel.starts_with("src/androidTest/") || rel.contains("/src/androidTest/")
}

/// A test method or class marker (JUnit 4/5, JUnit 3), or a Kotest spec: a Kotlin class or object whose
/// supertype is one of Kotest's spec base classes (`class UserSpec : FunSpec({ ... })`). The header is matched
/// the primary constructor (`constructor` keyword optional; parameters may span lines and hold two levels of parentheses) is skipped, so a
/// parameter typed with a spec name (`class Fixture(val t: FunSpec)`) is not taken for the superclass colon.
pub(crate) fn test_marker_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(concat!(
            r"@(?:\w+\.)*(?:Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)\b",
            r"|extends\s+TestCase",
            r"|(?P<spec>\b(?:class|object)\s+\w+\s*(?:<[^{;()]*>)?\s*(?:constructor\s*)?(?:\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\))?\s*:\s*(?:(?P<q>[\w.]+)\.)?(?P<spec_name>[A-Za-z_]\w*)\b)",
        ))
        .unwrap()
    })
}

/// Is `name` one of the Kotest spec base classes `test_marker_re` recognises?
fn is_kotest_spec_name(name: &str) -> bool {
    matches!(name, "FunSpec" | "StringSpec" | "DescribeSpec" | "WordSpec" | "FreeSpec" | "BehaviorSpec" | "ShouldSpec" | "ExpectSpec" | "FeatureSpec" | "FannySpec" | "AnnotationSpec" | "DataTestSpec")
}

/// Does the source hold a test marker? A JUnit annotation or `extends TestCase` always counts. A Kotest spec header
/// counts when its superclass is qualified with `io.kotest`, or is unqualified in a file that imports from it (also
/// under an alias, `import io.kotest.core.spec.style.FunSpec as Spec`). A bare `FunSpec` with no Kotest import is a
/// same-named class of the file's own, not a Kotest spec. Comments and string contents are not code: a
/// commented-out header, or a spec name quoted in a string, marks no test.
pub(crate) fn is_test_marker(src: &str, kotlin: bool) -> bool {
    static KOTEST_IMPORT: OnceLock<Regex> = OnceLock::new();
    static KOTEST_ALIAS: OnceLock<Regex> = OnceLock::new();
    let code = strip_jvm_comments(src, kotlin, Literals::Blank);
    let src = code.as_str();
    // An import may follow the package clause's semicolon on the same line (`package p; import ...`).
    let imports_kotest = KOTEST_IMPORT.get_or_init(|| Regex::new(r"(?m)(?:^|;)\s*import\s+io\.kotest\.").unwrap()).is_match(src);
    let alias = KOTEST_ALIAS.get_or_init(|| Regex::new(r"(?m)^\s*import\s+(io\.kotest\.[\w.]+)\s+as\s+(\w+)").unwrap());
    let aliases: Vec<&str> = alias
        .captures_iter(src)
        .filter(|c| {
            c.get(1).is_some_and(|m| {
                let p = m.as_str();
                p.starts_with("io.kotest.") && p.rsplit('.').next().is_some_and(is_kotest_spec_name)
            })
        })
        .filter_map(|c| c.get(2).map(|m| m.as_str()))
        .collect();
    test_marker_re().captures_iter(src).any(|c| match c.name("spec") {
        None => true,
        Some(_) => match c.name("q") {
            Some(q) => q.as_str().starts_with("io.kotest."),
            None => {
                let name = c.name("spec_name").map_or("", |m| m.as_str());
                aliases.contains(&name) || (imports_kotest && is_kotest_spec_name(name))
            }
        },
    })
}

fn test_path_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(^|/)src/[A-Za-z]*[tT]est[A-Za-z]*/").unwrap())
}

impl Jvm {
    fn repo_files(&self, abs_root: &Path) -> Arc<Vec<String>> {
        self.files
            .get_or_init(|| {
                let mut v = Vec::new();
                let walker = ignore::WalkBuilder::new(abs_root).hidden(false).require_git(false).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
                for e in walker.flatten() {
                    if let Ok(rel) = e.path().strip_prefix(abs_root) {
                        let rel = rel.to_string_lossy().replace('\\', "/");
                        if rel.ends_with(".java") || rel.ends_with(".kt") {
                            v.push(rel);
                        }
                    }
                }
                Arc::new(v)
            })
            .clone()
    }

    /// Files that coverage cannot vouch for even when a test depends on them: compile-time
    /// constants (`static final`, `const val`) and `inline` code are folded into callers, and
    /// test helpers live outside the measured main classes.
    fn opaque_files(&self, abs_root: &Path, files: &[String]) -> Arc<BTreeSet<String>> {
        self.opaque
            .get_or_init(|| {
                // Statement-less declarations (interfaces, abstract/sealed types, enums, annotations)
                // and inlined constants never show up as executed lines.
                let re = regex::Regex::new(r"\bconst\s+val\b|\binline\b|\bstatic\s+final\b|\btypealias\b|\binterface\s+\w|@interface\b|\babstract\s+class\b|\bsealed\s+(?:class|interface)\b|\benum\s+(?:class\s+)?\w").unwrap();
                // Types a test mocks or spies on are never executed, only referenced.
                let mock = regex::Regex::new(concat!(
                    r"\b(?:mock|spy|mockk|spyk|mockStatic|mockConstruction|mockkStatic|mockkObject|mockkClass|mockkConstructor)\s*(?:<\s*|\(\s*)(?:[a-z]\w*\.)*([A-Z]\w*)",
                    // Annotated fields: Java `@Mock private Foo foo;` and Kotlin `@MockK lateinit var foo: Foo`, the annotation possibly on its own line.
                    r"|@(?:Mock|MockBean|Spy|SpyBean|MockK|SpyK|InjectMockKs|RelaxedMockK)\b(?:\s*\([^)]*\))?\s*(?:@\w+(?:\([^)]*\))?\s+)*(?:(?:private|public|protected|internal|final|static|lateinit)\s+)*(?:(?:var|val)\s+\w+\s*:\s*|(?:[a-z]\w*\.)*)([A-Z]\w*)",
                ))
                .unwrap();
                let mut mocked: BTreeSet<String> = BTreeSet::new();
                let mut set: BTreeSet<String> = BTreeSet::new();
                for f in files {
                    let text = std::fs::read_to_string(abs_root.join(f)).unwrap_or_default();
                    if test_path_re().is_match(f) {
                        set.insert(f.clone());
                        for c in mock.captures_iter(&text) {
                            if let Some(m) = c.get(1).or_else(|| c.get(2)) {
                                mocked.insert(m.as_str().to_string());
                            }
                        }
                    } else if re.is_match(&text) {
                        set.insert(f.clone());
                    }
                }
                for f in files {
                    let stem = f.rsplit('/').next().unwrap_or(f).split('.').next().unwrap_or("");
                    if mocked.contains(stem) {
                        set.insert(f.clone());
                    }
                }
                Arc::new(set)
            })
            .clone()
    }

    /// Where a test lives and which classes it declares. The package and class names come from the
    /// file's contents (a file can be named differently from its class, or declare several).
    pub(crate) fn test_ref(&self, rel: &str) -> Option<TestRef> {
        static PKG: OnceLock<Regex> = OnceLock::new();
        static CLS: OnceLock<Regex> = OnceLock::new();
        let r = strip_root(&self.root, rel);
        let m = test_path_re().find(r)?;
        let module = r[..m.start()].trim_end_matches('/').to_string();
        let source_set = m.as_str().trim_matches('/').strip_prefix("src/").unwrap_or("test").trim_end_matches('/').to_string();
        let after = &r[m.end()..];
        let (_, path) = after.split_once('/')?; // skip java|kotlin
        let from_path = path.rsplit_once('.')?.0.replace('/', ".");
        let src = std::fs::read_to_string(self.abs.join(r)).unwrap_or_default();
        let pkg = PKG.get_or_init(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
        let cls = CLS.get_or_init(|| Regex::new(r"(?m)^(?:(?:public|internal|final|abstract|open|private|sealed|data|static)\s+)*(?:class|object)\s+([A-Z]\w*)").unwrap());
        let package = pkg.captures(&src).map(|c| c[1].to_string()).unwrap_or_default();
        let mut classes: Vec<String> = cls.captures_iter(&src).map(|c| if package.is_empty() { c[1].to_string() } else { format!("{package}.{}", &c[1]) }).collect();
        if classes.is_empty() {
            classes.push(from_path);
        }
        Some(TestRef { module, source_set, classes })
    }

    /// What to run for the selected test file `rel`. An abstract class carrying `@Test` is never run by the build
    /// tool (surefire and Gradle skip it, so a `-Dtest` pattern naming it matches nothing and the run is reported
    /// uncertain); its tests run through its concrete subclasses. So an abstract test class is replaced by its
    /// concrete subclasses where any are found. Their test files are selected anyway (they inherit the base's
    /// edges), so naming them only avoids the vacuous pattern. With none found the abstract class is kept and the
    /// run stays uncertain.
    pub(crate) fn test_refs(&self, rel: &str) -> Vec<TestRef> {
        let Some(own) = self.test_ref(rel) else { return Vec::new() };
        let r = strip_root(&self.root, rel);
        let src = std::fs::read_to_string(self.abs.join(r)).unwrap_or_default();
        let kt = r.ends_with(".kt");
        if self.abs.as_os_str().is_empty() || !is_abstract_class(&src, kt) {
            return vec![own];
        }
        // Transitive closure: names of the abstract class and of everything extending it, abstract or not.
        let mut files: Vec<(String, Vec<String>, Vec<String>, bool)> = Vec::new();
        for f in self.repo_files(&self.abs).iter().filter(|f| test_path_re().is_match(f) && !is_android_test(f)) {
            let fsrc = std::fs::read_to_string(self.abs.join(f)).unwrap_or_default();
            let fkt = f.ends_with(".kt");
            files.push((f.clone(), declared_types(&fsrc, fkt), supertypes(&fsrc, fkt), is_abstract_class(&fsrc, fkt)));
        }
        let mut names: BTreeSet<String> = declared_types(&src, kt).into_iter().collect();
        let mut subs: BTreeSet<String> = BTreeSet::new();
        loop {
            let before = names.len();
            for (f, declared, supers, abstract_) in &files {
                if f != r && supers.iter().any(|s| names.contains(s)) {
                    names.extend(declared.iter().cloned());
                    if !*abstract_ {
                        subs.insert(f.clone());
                    }
                }
            }
            if names.len() == before {
                break;
            }
        }
        let refs: Vec<TestRef> = subs.iter().filter_map(|f| self.test_ref(&format!("{}{f}", if self.root.is_empty() { String::new() } else { format!("{}/", self.root) }))).collect();
        if refs.is_empty() {
            vec![own]
        } else {
            refs
        }
    }

    /// Does this Maven run build modules besides the one holding the test? Then surefire must tolerate them
    /// matching nothing, at the cost of a run whose pattern matches no test anywhere still exiting 0.
    fn maven_needs_lenient_match(&self, module: &str) -> bool {
        !module.is_empty() || std::fs::read_to_string(self.abs.join("pom.xml")).map(|p| p.contains("<modules>")).unwrap_or(true)
    }

    /// Gradle project path for a module directory (`a/b` -> `:a:b`, honouring projectDir overrides).
    pub(crate) fn gradle_path(&self, module: &str) -> String {
        match self.project_dirs.get(module) {
            Some(p) => p.clone(),
            None => format!(":{}", module.replace('/', ":")),
        }
    }

    /// Does the module's plugin set make `gradle <source set>` the wrong task? Android modules run unit tests
    /// through `test<Variant>UnitTest` (`test` is a lifecycle task that takes no `--tests`), and Kotlin
    /// Multiplatform has no `test` or `commonTest` task. Their tests cannot be addressed by name here, so they
    /// are unrunnable and the run widens instead of failing or running nothing.
    fn gradle_task_unknown(&self, tr: &TestRef) -> bool {
        let dir = self.abs.join(&tr.module);
        let build: String = ["build.gradle.kts", "build.gradle"].iter().filter_map(|f| std::fs::read_to_string(dir.join(f)).ok()).collect();
        let android = build.contains("com.android.") || build.contains("\"android\"") || build.contains("'android'") || dir.join("src/main/AndroidManifest.xml").exists();
        let kmp = build.contains("multiplatform") || dir.join("src/commonMain").exists();
        android || (kmp && tr.source_set != "jvmTest")
    }

    /// Gradle task for a test source set: `src/test` -> `test`, `src/integrationTest` -> `integrationTest`.
    fn gradle_task(source_set: &str) -> String {
        source_set.to_string()
    }
}

/// Does `src` declare an abstract class (or an interface, which no runner instantiates either)?
fn is_abstract_class(src: &str, kotlin: bool) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?m)^\s*(?:(?:public|internal|protected|private|static|sealed)\s+)*abstract\s+class\s").unwrap());
    re.is_match(&strip_jvm_comments(src, kotlin, Literals::Blank))
}

/// Simple names of the supertypes every class, object and interface in `src` declares.
fn supertypes(src: &str, kotlin: bool) -> Vec<String> {
    static HEAD: OnceLock<Regex> = OnceLock::new();
    let head = HEAD.get_or_init(|| Regex::new(r"\b(?:class|object|interface|record|enum)\s+[A-Za-z_]\w*").unwrap());
    let code = strip_jvm_comments(src, kotlin, Literals::Blank);
    let mut out = Vec::new();
    for m in head.find_iter(&code) {
        let rest = &code[m.end()..];
        let mut list = String::new();
        if kotlin {
            // `<T>`, then a primary constructor, then `: A(), B`.
            let (mut depth, mut seen_colon, mut prev) = (0i32, false, ' ');
            for ch in rest.chars() {
                match ch {
                    '(' | '<' => depth += 1,
                    ')' | '>' if !(ch == '>' && prev == '-') => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    if ch == '{' || ch == '=' {
                        break;
                    }
                    if ch == ':' && !seen_colon {
                        seen_colon = true;
                        prev = ch;
                        continue;
                    }
                    if ch == '\n' && seen_colon && !list.trim_end().ends_with(',') && !list.trim().is_empty() {
                        break;
                    }
                }
                if seen_colon {
                    list.push(ch);
                }
                if !ch.is_whitespace() {
                    prev = ch;
                }
            }
        } else {
            let header: &str = rest.split(['{', ';']).next().unwrap_or("");
            for kw in ["extends", "implements"] {
                if let Some(i) = header.find(&format!("{kw} ")) {
                    let tail = &header[i + kw.len()..];
                    let end = ["implements", "permits", "extends"].iter().filter_map(|k| tail.find(k)).min().unwrap_or(tail.len());
                    list.push_str(&tail[..end]);
                    list.push(',');
                }
            }
        }
        // Split on top-level commas, drop generics, constructor arguments and delegation.
        let mut depth = 0i32;
        let mut cur = String::new();
        let mut parts: Vec<String> = Vec::new();
        for ch in list.chars() {
            match ch {
                '<' | '(' => depth += 1,
                '>' | ')' => depth -= 1,
                ',' if depth == 0 => parts.push(std::mem::take(&mut cur)),
                _ if depth == 0 => cur.push(ch),
                _ => {}
            }
        }
        parts.push(cur);
        for p in parts {
            let name = p.split_whitespace().next().unwrap_or("").rsplit('.').next().unwrap_or("").to_string();
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out.push(name);
            }
        }
    }
    out
}

fn declared_types(src: &str, kotlin: bool) -> Vec<String> {
    static T: OnceLock<Regex> = OnceLock::new();
    let t = T.get_or_init(|| Regex::new(r"\b(?:class|object|interface|record)\s+([A-Za-z_]\w*)").unwrap());
    let code = strip_jvm_comments(src, kotlin, Literals::Blank);
    t.captures_iter(&code).map(|c| c[1].to_string()).collect()
}

/// Per project directory: names of test classes and interfaces a subclass inherits tests from.
fn test_bases_cache() -> &'static std::sync::Mutex<HashMap<std::path::PathBuf, Arc<BTreeSet<String>>>> {
    static C: OnceLock<std::sync::Mutex<HashMap<std::path::PathBuf, Arc<BTreeSet<String>>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// A conventional test-base name: `AbstractFooTest`, `BaseIT`, `FooTestCase`.
fn test_base_name(name: &str) -> bool {
    ["Test", "Tests", "TestCase", "IT", "ITCase", "TestBase", "Spec"].iter().any(|s| name.ends_with(s))
}

impl Jvm {
    /// Names of the types under a test source set that carry tests, directly or by inheriting them.
    fn test_bases(&self) -> Arc<BTreeSet<String>> {
        if self.abs.as_os_str().is_empty() {
            return Default::default();
        }
        if let Some(hit) = test_bases_cache().lock().ok().and_then(|c| c.get(&self.abs).cloned()) {
            return hit;
        }
        let files = self.repo_files(&self.abs);
        let mut classes: Vec<(Vec<String>, Vec<String>)> = Vec::new();
        let mut bases: BTreeSet<String> = BTreeSet::new();
        for f in files.iter().filter(|f| test_path_re().is_match(f) && !is_android_test(f)) {
            let src = std::fs::read_to_string(self.abs.join(f)).unwrap_or_default();
            let kt = f.ends_with(".kt");
            let names = declared_types(&src, kt);
            if is_test_marker(&src, kt) {
                bases.extend(names.iter().cloned());
            }
            classes.push((names, supertypes(&src, kt)));
        }
        loop {
            let before = bases.len();
            for (names, supers) in &classes {
                if supers.iter().any(|s| bases.contains(s)) {
                    bases.extend(names.iter().cloned());
                }
            }
            if bases.len() == before {
                break;
            }
        }
        let bases = Arc::new(bases);
        if let Ok(mut c) = test_bases_cache().lock() {
            c.insert(self.abs.clone(), bases.clone());
        }
        bases
    }

    /// Does a class in `src` extend or implement a type that carries tests? It runs them without a marker of its own.
    fn inherits_tests(&self, src: &str, kotlin: bool) -> bool {
        let supers = supertypes(src, kotlin);
        if supers.is_empty() {
            return false;
        }
        let bases = self.test_bases();
        supers.iter().any(|s| test_base_name(s) || bases.contains(s))
    }
}

pub(crate) struct TestRef {
    pub module: String,
    pub source_set: String,
    pub classes: Vec<String>,
}

/// Spring specs a source file declares and uses, as `(provides, uses)`, each already carrying its kind: `bean:<name>`
/// for a bean name, `qual:<name>` for a qualifier.
///
/// Provides: a `@Service`/`@Component`/`@Repository`/`@Controller`/`@Named` class, named by its literal argument or,
/// with none, by its decapitalised class name; a `@Bean` method, named by its literal argument or else by the method
/// name; a `@Qualifier` on a class header or a bean method. Uses: a literal name in `@Resource` or `@Named` (both
/// inject by bean name), and a `@Qualifier` (which matches a qualifier, and a bean name as Spring's fallback).
/// Declaring a candidate a file does not own only adds files, so it is always safe; a missing declaration is what
/// would hide a link. A bean whose qualifier or name is declared only in XML is in no Java file, and XML can share
/// that name with a source declaration on another bean, so every `qual:` and `bean:` use widens (see `resolve`).
/// Which part of a string literal `strip_jvm_comments` keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Literals {
    /// Keep string and char literals verbatim, so an annotation's literal argument stays readable.
    Keep,
    /// Blank them too, leaving only code, for patterns that must not match inside a string.
    Blank,
}

/// `src` with Java/Kotlin comments blanked out: strings and char literals stay verbatim with `Literals::Keep`, so
/// an annotation's literal argument is still readable, but a commented-out `@Service("mailer")` declares no bean;
/// with `Literals::Blank` they are blanked too. Newlines are kept so line-anchored patterns still see the same
/// lines, and both forms have the same length, so a position in one is the same position in the other. Kotlin
/// nests block comments; Java does not.
fn strip_jvm_comments(src: &str, kotlin: bool, literals: Literals) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if b[i] == b'"' || b[i] == b'\'' {
            let mut lit: Vec<u8> = Vec::new();
            let j = scan_jvm_quoted(b, i, kotlin, &mut lit);
            if literals == Literals::Blank {
                blank_range(&mut out, b, i, j);
            } else {
                out.extend_from_slice(&lit);
            }
            i = j;
        } else if b[i..].starts_with(b"//") {
            let j = b[i..].iter().position(|&c| c == b'\n').map(|e| i + e).unwrap_or(n);
            blank_range(&mut out, b, i, j);
            i = j;
        } else if b[i..].starts_with(b"/*") {
            let mut depth = 1;
            let mut j = i + 2;
            while j < n && depth > 0 {
                if b[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                } else if kotlin && b[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            blank_range(&mut out, b, i, j.min(n));
            i = j;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn blank_range(out: &mut Vec<u8>, b: &[u8], from: usize, to: usize) {
    for &c in &b[from..to] {
        out.push(if c == b'\n' { b'\n' } else { b' ' });
    }
}

/// Append the string or char literal at `i` verbatim and return the index just past it. A Java text
/// block processes escapes, so `\"` cannot hide its delimiter; a Kotlin raw string processes none, so
/// `\"` is a backslash followed by the first quote of the closing delimiter. Kotlin templates
/// inside a string are code again, scanned by `scan_jvm_template`; their opener needs as many
/// dollars as the string's prefix, so a single `${` is text in a `$$` string.
fn scan_jvm_quoted(b: &[u8], i: usize, kotlin: bool, out: &mut Vec<u8>) -> usize {
    let n = b.len();
    let raw = b[i] == b'"' && b[i..].starts_with(b"\"\"\"");
    // Kotlin 2.2 multi-dollar strings: the dollars before the opening quote set how many are needed to
    // interpolate, so in a `$$` string a single `${` is literal text.
    let dollars = if kotlin {
        let mut k = i;
        while k > 0 && b[k - 1] == b'$' {
            k -= 1;
        }
        (i - k).max(1)
    } else {
        1
    };
    let mut j = i + if raw { 3 } else { 1 };
    let mut seg = i;
    while j < n {
        if raw && b[j..].starts_with(b"\"\"\"") {
            j += 3;
            // Kotlin lets a raw string end with extra quotes that belong to its contents: consume the
            // whole run, or the leftover quote starts a new string and hides the comments below it.
            if kotlin {
                while j < n && b[j] == b'"' {
                    j += 1;
                }
            }
            break;
        }
        let c = b[j];
        if c == b'\\' && (!raw || !kotlin) {
            j = (j + 2).min(n);
            continue;
        }
        if kotlin && c == b'$' {
            let mut run = 1;
            while b.get(j + run) == Some(&b'$') {
                run += 1;
            }
            if run >= dollars && b.get(j + run) == Some(&b'{') {
                // The last `dollars` dollars open the template; an earlier one is literal text.
                let opener = j + (run - dollars);
                out.extend_from_slice(&b[seg..opener]);
                j = scan_jvm_template(b, opener, dollars, out);
                seg = j;
                continue;
            }
            j += run;
            continue;
        }
        if !raw && c == b[i] {
            j += 1;
            break;
        }
        j += 1;
    }
    out.extend_from_slice(&b[seg..j.min(n)]);
    j.min(n)
}

/// Append a Kotlin template expression (at the first `$` of its opener, `dollars` dollars then `{`) and
/// return the index just past its matching `}`. The expression is code: strings inside it are literals
/// again, comments inside it are blanked, and braces nest.
fn scan_jvm_template(b: &[u8], i: usize, dollars: usize, out: &mut Vec<u8>) -> usize {
    let n = b.len();
    let open = (i + dollars + 1).min(n);
    out.extend_from_slice(&b[i..open]);
    let mut i = open;
    let mut depth = 1usize;
    while i < n {
        if b[i] == b'"' || b[i] == b'\'' {
            i = scan_jvm_quoted(b, i, true, out);
        } else if b[i..].starts_with(b"//") {
            let j = b[i..].iter().position(|&c| c == b'\n').map(|e| i + e).unwrap_or(n);
            blank_range(out, b, i, j);
            i = j;
        } else if b[i..].starts_with(b"/*") {
            let mut d = 1;
            let mut j = i + 2;
            while j < n && d > 0 {
                if b[j..].starts_with(b"*/") {
                    d -= 1;
                    j += 2;
                } else if b[j..].starts_with(b"/*") {
                    d += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            blank_range(out, b, i, j.min(n));
            i = j;
        } else if b[i] == b'{' {
            depth += 1;
            out.push(b[i]);
            i += 1;
        } else if b[i] == b'}' {
            depth -= 1;
            out.push(b[i]);
            i += 1;
            if depth == 0 {
                return i;
            }
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    i
}

/// A `reads` glob no project path matches. Any non-empty `reads` stops rename detection from proving a move.
const SPRING_MANAGED_READS: &str = "\0spring-managed";

/// Does the file declare a class Spring finds by scanning (a stereotype, `@Configuration`, a controller, the
/// application class)? Annotations inside comments or strings do not count.
fn spring_managed(src: &str, kotlin: bool) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"@(?:[\w.]+\.)?(?:Configuration|Component|Service|Repository|Controller|RestController|ControllerAdvice|RestControllerAdvice|SpringBootApplication|ConfigurationProperties|Named)\b",
        )
        .unwrap()
    });
    let code = strip_jvm_comments(src, kotlin, Literals::Blank);
    re.is_match(&code) || !spring_bean_names(src, kotlin).0.is_empty()
}

fn spring_bean_names(src: &str, kotlin: bool) -> (Vec<String>, Vec<String>) {
    let stripped = strip_jvm_comments(src, kotlin, Literals::Keep);
    // An annotation written inside a string (`val sample = """@Service("mailer")"""`) declares nothing.
    let code = strip_jvm_comments(src, kotlin, Literals::Blank);
    let src = &stripped;
    let is_code = |pos: usize| code.as_bytes().get(pos) == Some(&b'@');
    static NAMED: OnceLock<Regex> = OnceLock::new();
    static BARE_TYPE: OnceLock<Regex> = OnceLock::new();
    static BEAN: OnceLock<Regex> = OnceLock::new();
    static ANNOT: OnceLock<Regex> = OnceLock::new();
    static CALL: OnceLock<Regex> = OnceLock::new();
    static CLASS_HEADER: OnceLock<Regex> = OnceLock::new();
    // What follows an annotation when it sits on a class header: the rest of its argument list (the `named` match
    // stops at the closing quote), more annotations, modifiers, then `class`.
    let class_header = CLASS_HEADER.get_or_init(|| {
        Regex::new(r"^\s*\)?\s*(?:@[\w.]+(?:\s*\([^)]*\))?\s*)*(?:(?:public|internal|private|protected|open|abstract|final|static|data|sealed)\s+)*(?:class|object|record)\s").unwrap()
    });
    let named = NAMED.get_or_init(|| Regex::new(r#"@(?:[\w.]+\.)?(Qualifier|Resource|Service|Component|Repository|Controller|Named)\s*\(\s*(?:(?:value|name)\s*=\s*)?"([^"\n\\]*)""#).unwrap());
    // A stereotype with no literal name, then (past other annotations and modifiers) its class header.
    let bare_type = BARE_TYPE.get_or_init(|| {
        Regex::new(r"@(?:[\w.]+\.)?(?:Service|Component|Repository|Controller|Named)\b(?:\s*@[\w.]+(?:\s*\([^)]*\))?)*\s*(?:(?:public|internal|private|protected|open|abstract|final|static|data|sealed)\s+)*(?:class|object|record)\s+([A-Z]\w*)")
            .unwrap()
    });
    let bean = BEAN.get_or_init(|| Regex::new(r"@(?:[\w.]+\.)?Bean\b").unwrap());
    let annot = ANNOT.get_or_init(|| Regex::new(r"^\s*@[\w.]+(?:\s*\([^)]*\))?").unwrap());
    let call = CALL.get_or_init(|| Regex::new(r"\b([A-Za-z_]\w*)\s*\(").unwrap());
    let mut declared = Vec::new();
    let mut declared_qual = Vec::new();
    let mut referenced = Vec::new();
    let mut referenced_qual = Vec::new();
    for c in named.captures_iter(src) {
        if !c.get(0).is_some_and(|m| is_code(m.start())) {
            continue;
        }
        let name = c[2].to_string();
        match &c[1] {
            // Spring also matches a qualifier on the bean's own class (`@Component @Qualifier("fast")`), so the
            // class is a candidate for that qualifier even when its bean name differs. Declaring it only adds a
            // file. A qualifier is not a bean name, so it carries its own `qual:` kind.
            "Qualifier" => {
                let m = c.get(0).map_or(0..0, |m| m.range());
                let rest = &src[m.end..];
                // A qualifier on a bean method (`@Bean @Qualifier("fast")`) names that bean's qualifier, like one
                // on its class. One on an injection point, field or parameter declares nothing.
                if class_header.is_match(rest) || shares_a_bean_method(src, code.as_bytes(), m.start) {
                    declared_qual.push(name.clone());
                }
                referenced_qual.push(name);
            }
            "Resource" => referenced.push(name),
            // `@Named` injects by name wherever it sits. It declares a bean only on a class header.
            "Named" => {
                let whole = c.get(0).map_or("", |m| &src[m.end()..]);
                if class_header.is_match(whole) {
                    declared.push(name.clone());
                }
                referenced.push(name);
            }
            _ => declared.push(name),
        }
    }
    for c in bare_type.captures_iter(src) {
        if c.get(0).is_some_and(|m| is_code(m.start())) {
            declared.push(decapitalise(&c[1]));
        }
    }
    for m in bean.find_iter(src) {
        if !is_code(m.start()) {
            continue;
        }
        let rest = &src[m.end()..];
        // An explicit name replaces the method name, even one we cannot read: publishing the method name for a
        // bean Spring knows by another name would look like a declaration and block widening.
        if let Some(names) = explicit_bean_names(rest) {
            declared.extend(names);
            continue;
        }
        // Skip the method's own annotations (`@Scope("x")`), then the first call is the method name.
        let mut text = rest;
        while let Some(a) = annot.find(text) {
            text = &text[a.end()..];
        }
        if let Some(c) = call.captures(text) {
            declared.push(c[1].to_string());
        }
    }
    declared.sort();
    declared.dedup();
    declared_qual.sort();
    declared_qual.dedup();
    referenced.sort();
    referenced.dedup();
    referenced_qual.sort();
    referenced_qual.dedup();
    let mut provides: Vec<String> = declared.into_iter().map(|n| format!("bean:{n}")).collect();
    provides.extend(declared_qual.into_iter().map(|n| format!("qual:{n}")));
    provides.sort();
    let mut uses: Vec<String> = referenced.into_iter().map(|n| format!("bean:{n}")).collect();
    uses.extend(referenced_qual.into_iter().map(|n| format!("qual:{n}")));
    uses.sort();
    (provides, uses)
}

/// Does the annotation that starts at `start` share a stack with a `@Bean`? A qualifier on a bean method names that
/// bean; one on an injection point, field or parameter does not. `code` marks the `@` of real annotations, so an
/// `@Bean` inside a string is not counted.
fn shares_a_bean_method(src: &str, code: &[u8], start: usize) -> bool {
    static SELF: OnceLock<Regex> = OnceLock::new();
    static NEXT: OnceLock<Regex> = OnceLock::new();
    static PREVIOUS: OnceLock<Regex> = OnceLock::new();
    let annotation = SELF.get_or_init(|| Regex::new(r"@[\w.]+(?:\s*\([^)]*\))?").unwrap());
    let next = NEXT.get_or_init(|| Regex::new(r"^\s*@[\w.]+(?:\s*\([^)]*\))?\s*").unwrap());
    let previous = PREVIOUS.get_or_init(|| Regex::new(r"@[\w.]+(?:\s*\([^)]*\))?\s*$").unwrap());
    let is_bean = |annotation: &str| {
        let name = annotation.trim_start().trim_start_matches('@');
        let name = name.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '_')).next().unwrap_or("");
        name.rsplit('.').next() == Some("Bean")
    };
    // The annotations after this one, up to the declaration that the stack decorates. The `named` match can stop
    // inside this annotation's argument list, so its end is read again here.
    let end = annotation.find(&src[start..]).map_or(start, |m| start + m.end());
    let mut at = end;
    while let Some(m) = next.find(&src[at..]) {
        let at_sign = at + m.as_str().find('@').unwrap_or(0);
        if code.get(at_sign) != Some(&b'@') {
            break;
        }
        if is_bean(m.as_str()) {
            return true;
        }
        at += m.end();
    }
    // The annotations before it, back to the start of the stack.
    let mut at = start;
    while let Some(m) = previous.find(&src[..at]) {
        if code.get(m.start()) != Some(&b'@') {
            break;
        }
        if is_bean(m.as_str()) {
            return true;
        }
        at = m.start();
    }
    false
}

/// The names an explicit `@Bean` argument list gives the bean, or `None` when it gives none and Spring uses the
/// method name (`@Bean()`, `@Bean(initMethod = "close")`). A list that names the bean with something other than a
/// string literal yields an empty set: the method name is then not its name.
fn explicit_bean_names(rest: &str) -> Option<Vec<String>> {
    let args = annotation_args(rest)?;
    // `name` and `value` are aliases, and Spring reads either one at any position in the list.
    let named = args.iter().find_map(|arg| match attribute(arg) {
        Some(("name" | "value", value)) => Some(value),
        _ => None,
    });
    if let Some(value) = named {
        return Some(bean_literals(value));
    }
    // A lone positional value also names the bean; any other attribute keeps Spring's method-name default.
    match args.as_slice() {
        [only] if attribute(only).is_none() => Some(bean_literals(only)),
        _ => None,
    }
}

/// Split an annotation's argument list on its top-level commas. The list ends at its matching `)`, so a comma in a
/// string, an array or a call does not split it, and text after the annotation is not read.
fn annotation_args(rest: &str) -> Option<Vec<&str>> {
    let after = rest.trim_start().strip_prefix('(')?;
    let mut args = Vec::new();
    let mut start = 0;
    let mut parens = 1usize;
    let mut braces = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    for (i, ch) in after.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
            continue;
        }
        match ch {
            '"' => quoted = true,
            '(' => parens += 1,
            ')' if parens == 1 => {
                args.push(&after[start..i]);
                args.retain(|arg| !arg.trim().is_empty());
                return Some(args);
            }
            ')' => parens -= 1,
            '{' => braces += 1,
            '}' => braces = braces.saturating_sub(1),
            ',' if parens == 1 && braces == 0 => {
                args.push(&after[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    // An unterminated list still reads the arguments it has.
    args.push(&after[start..]);
    args.retain(|arg| !arg.trim().is_empty());
    Some(args)
}

/// The attribute name and value of one annotation argument, or `None` for a positional value. An `=` inside a
/// string or a call does not separate an attribute, because a bare identifier does not precede it.
fn attribute(arg: &str) -> Option<(&str, &str)> {
    let (name, value) = arg.split_once('=')?;
    let name = name.trim();
    name.chars().all(|c| c.is_alphanumeric() || c == '_').then_some((name, value))
}

/// The names a `name` or `value` argument gives: one whole string literal, or an array of them. A concatenation
/// (`"mailer-" + SUFFIX`), a Kotlin template (`"ledger${suffix}"`) or any other expression names nothing, so the
/// method name is not read in its place.
fn bean_literals(value: &str) -> Vec<String> {
    let value = value.trim();
    let Some(list) = value.strip_prefix('{').and_then(|list| list.trim_end().strip_suffix('}')) else {
        return whole_literal(value).into_iter().collect();
    };
    // A trailing comma after the last element is allowed.
    list.trim_end_matches(',').split(',').map(|part| whole_literal(part.trim())).collect::<Option<Vec<_>>>().unwrap_or_default()
}

/// The text of `value` when it is exactly one string literal: nothing after it, no escape, no template.
fn whole_literal(value: &str) -> Option<String> {
    let value = value.trim();
    let body = value.strip_prefix('"')?.strip_suffix('"')?;
    // An escape or a `$` before a brace or a name is resolved only at run time, so the text is not the name.
    let template = body.char_indices().any(|(i, ch)| ch == '$' && body[i + 1..].chars().next().is_some_and(|next| next == '{' || next.is_alphanumeric() || next == '_'));
    if body.contains('"') || body.contains('\\') || template {
        return None;
    }
    Some(body.to_string())
}

/// Spring's default bean name for a class: the first letter lower-cased, unless the first two letters are upper case.
fn decapitalise(class: &str) -> String {
    let mut chars = class.chars();
    match chars.next() {
        Some(first) if !(first.is_uppercase() && class.chars().nth(1).is_some_and(char::is_uppercase)) => first.to_lowercase().chain(chars).collect(),
        _ => class.to_string(),
    }
}

/// Does the source load a class through something other than a plain string literal? `Class.forName(name)`,
/// `classLoader.loadClass(n)`, `Class.forName("a." + n)`, any `ServiceLoader` use (it reads `META-INF/services`).
/// A literal name is already matched by its tokens, so it does not count.
fn computed_class_load(src: &str) -> bool {
    static CALL: OnceLock<Regex> = OnceLock::new();
    static LITERAL: OnceLock<Regex> = OnceLock::new();
    let call = CALL.get_or_init(|| Regex::new(r"\bServiceLoader\b|\b(?:forName|loadClass|findClass)\s*\(").unwrap());
    let literal = LITERAL.get_or_init(|| Regex::new(r#"^\s*"[^"\n\\]*"\s*[,)]"#).unwrap());
    call.find_iter(src).any(|m| m.as_str().starts_with("ServiceLoader") || !literal.is_match(&src[m.end()..]))
}

impl Adapter for Jvm {
    fn name(&self) -> String {
        let n = if self.gradle { "gradle" } else { "maven" };
        if self.root.is_empty() {
            n.into()
        } else {
            format!("{n}@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        matches!(ext(rel), "java" | "kt") && under_root(&self.root, rel)
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        fp_clike(src, if ext(rel) == "kt" { &KOTLIN_STYLE } else { &JAVA_STYLE })
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static PKG: OnceLock<Regex> = OnceLock::new();
        static IMP: OnceLock<Regex> = OnceLock::new();
        static TYPE: OnceLock<Regex> = OnceLock::new();
        static TOK: OnceLock<Regex> = OnceLock::new();
        let pkg = PKG.get_or_init(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
        let imp = IMP.get_or_init(|| Regex::new(r"(?m)^\s*import\s+(?:static\s+)?([\w.]+(?:\.\*)?)").unwrap());
        let ty = TYPE.get_or_init(|| Regex::new(r"\b(?:class|interface|enum|object|record)\s+([A-Z]\w*)").unwrap());
        let tok = TOK.get_or_init(|| Regex::new(r"\b[A-Z][A-Za-z0-9_]*\b").unwrap());
        let package = pkg.captures(src).map(|c| c[1].to_string()).unwrap_or_default();
        let mut provides = vec![format!("pkg:{package}")];
        // Kotlin top-level functions/properties are visible to the whole package without an import
        // and without naming a class, so name matching cannot find their users. Treat them as
        // package-wide: every Kotlin file in the package depends on files that declare them.
        let is_kt = rel.ends_with(".kt");
        if is_kt {
            static TOP: OnceLock<Regex> = OnceLock::new();
            let top = TOP.get_or_init(|| {
                Regex::new(
                    r"(?m)^(?:(?:@[\w.]+(?::\w+)?(?:\([^)\n]*\))?|public|internal|private|inline|suspend|const|tailrec|operator|infix|lateinit|external|actual|expect)\s+)*(?:fun|val|var|typealias)\b",
                )
                .unwrap()
            });
            if top.is_match(src) {
                provides.push(format!("kt-top:{package}"));
                // Java sees top-level members as static members of `<File>Kt` (or the `@file:JvmName`).
                static JVM_NAME: OnceLock<Regex> = OnceLock::new();
                let jvm_name = JVM_NAME.get_or_init(|| Regex::new(r#"@file:\s*JvmName\s*\(\s*"(\w+)"\s*\)"#).unwrap());
                let facade = jvm_name.captures(src).map(|c| c[1].to_string()).unwrap_or_else(|| format!("{}Kt", stem(rel)));
                provides.push(format!("fq:{}", if package.is_empty() { facade } else { format!("{package}.{facade}") }));
            }
        }
        let mut types: BTreeSet<String> = ty.captures_iter(src).map(|c| c[1].to_string()).collect();
        types.insert(stem(rel).to_string());
        for t in &types {
            provides.push(format!("fq:{}", if package.is_empty() { t.clone() } else { format!("{package}.{t}") }));
        }
        let mut imports: Vec<String> = imp.captures_iter(src).map(|c| format!("imp:{}", &c[1])).collect();
        // Fully qualified references in code (`core.Other.v()`) need no import statement.
        static QUAL: OnceLock<Regex> = OnceLock::new();
        let qual = QUAL.get_or_init(|| Regex::new(r"\b((?:[a-z_]\w*\.)+[A-Z]\w*)").unwrap());
        for m in qual.find_iter(src) {
            imports.push(format!("imp:{}", m.as_str()));
        }
        let names: BTreeSet<&str> = tok.find_iter(src).map(|m| m.as_str()).filter(|n| !types.contains(*n)).collect();
        if !names.is_empty() {
            imports.push(format!("refs:{}:{}", package, names.into_iter().collect::<Vec<_>>().join(",")));
        }
        if is_kt {
            imports.push(format!("kt-top:{package}"));
        }
        // Spring specs already carry their kind (`bean:` or `qual:`); see `resolve` for how each one links.
        let (declared, referenced) = spring_bean_names(src, is_kt);
        provides.extend(declared);
        imports.extend(referenced);
        imports.sort();
        imports.dedup();
        let in_test_dir = test_path_re().is_match(rel) && !is_android_test(rel);
        let is_test = in_test_dir && (is_test_marker(src, is_kt) || self.inherits_tests(src, is_kt));
        // A test that loads a class by a name only known at run time may use any project file.
        if is_test && computed_class_load(src) {
            imports.push(trimtest_core::adapter::ANY_SPEC.to_string());
        }
        // `@SpringBootTest` loads the whole application context, and a test slice (`@WebMvcTest`, `@DataJpaTest`, ...)
        // loads part of it, but a slice can include any bean. Either may use any project file. The annotation also
        // counts on a base class with no test methods: a concrete subclass inherits the context, and the dependency
        // must sit on the base for the inheritance edge to carry it there.
        static SPRING_CONTEXT_TEST: OnceLock<Regex> = OnceLock::new();
        let spring_context_test = SPRING_CONTEXT_TEST.get_or_init(|| {
            Regex::new(concat!(
                r"@(?:[\w.]+\.)?(?:SpringBootTest|WebMvcTest|WebFluxTest|DataJpaTest|DataJdbcTest|JdbcTest|JooqTest|JsonTest",
                r"|RestClientTest|WebClientTest|WebServiceClientTest|GraphQlTest|DataMongoTest|DataRedisTest|DataLdapTest",
                r"|DataNeo4jTest|DataCassandraTest|DataCouchbaseTest|DataElasticsearchTest|DataR2dbcTest",
                r"|SpringJUnitConfig|SpringJUnitWebConfig|ContextConfiguration|WebAppConfiguration|AutoConfigureMockMvc",
                r"|QuarkusTest|QuarkusIntegrationTest|QuarkusMainTest|MicronautTest|EnableWeld|HiltAndroidTest|UninstallModules|TestInstallIn)\b",
            ))
            .unwrap()
        });
        // Runners and generated component classes that load a container the source never names.
        static CONTAINER_TEST: OnceLock<Regex> = OnceLock::new();
        let container_test =
            CONTAINER_TEST.get_or_init(|| Regex::new(r"\b(?:SpringExtension|SpringRunner|SpringJUnit4ClassRunner|Dagger[A-Z]\w*Component|WeldInitiator|WeldJunit5Extension|KoinTest)\b").unwrap());
        if spring_context_test.is_match(src) || (in_test_dir && container_test.is_match(src)) {
            imports.push(trimtest_core::adapter::ANY_SPEC.to_string());
        }
        // A Spring-managed class is found by component scanning, not by name, so a recording made before it moved
        // (or before it existed) says nothing about it. `reads` makes rename detection treat the file as opaque:
        // a rename stays a deletion plus an addition, which widens. The glob can never match a project path.
        let reads = if spring_managed(src, is_kt) { vec![SPRING_MANAGED_READS.to_string()] } else { vec![] };
        Extracted { imports, provides, is_test, reads }
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        let raw = match ext(rel) {
            "java" => java_units(src)?,
            "kt" => kotlin_units(src)?,
            _ => return None,
        };
        Some(raw.into_iter().map(crate::util::raw_unit).collect())
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(i) = spec.strip_prefix("imp:") {
            if let Some(pkg) = i.strip_suffix(".*") {
                out.extend(idx.provided(&format!("pkg:{pkg}")));
                // `import a.b.C.*` (nested members) is also a class import.
                out.extend(idx.provided(&format!("fq:{pkg}")));
            } else {
                // Longest prefix that names a class (handles static and nested imports),
                // else a Kotlin top-level function/property: fall back to the package.
                let parts: Vec<&str> = i.split('.').collect();
                for n in (1..=parts.len()).rev() {
                    let hit = idx.provided(&format!("fq:{}", parts[..n].join(".")));
                    if !hit.is_empty() {
                        out.extend(hit);
                        break;
                    }
                    if n == parts.len() && parts.len() > 1 {
                        continue;
                    }
                }
                if out.is_empty() && parts.len() > 1 {
                    out.extend(idx.provided(&format!("pkg:{}", parts[..parts.len() - 1].join("."))));
                }
            }
        } else if spec.starts_with("kt-top:") {
            out.extend(idx.provided(spec));
        } else if spec.starts_with("qual:") {
            // A qualifier is not a bean name. Spring also matches qualifiers the source cannot show
            // (`<qualifier value="fast"/>` in XML), and an XML qualifier can sit on a bean beside a source
            // declaration of the same qualifier, so no source hit (or same-name bean) settles it: widen to
            // every file.
            out.extend(idx.files.iter().cloned());
        } else if spec.starts_with("bean:") {
            // A bean name is not settled by a source declaration either: XML can declare another bean with the
            // same `id`, and no Java or Kotlin file declares that one. Like `qual:`, widen to every file.
            out.extend(idx.files.iter().cloned());
        } else if let Some(rest) = spec.strip_prefix("refs:") {
            if let Some((pkg, names)) = rest.split_once(':') {
                for n in names.split(',') {
                    let fq = if pkg.is_empty() { n.to_string() } else { format!("{pkg}.{n}") };
                    out.extend(idx.provided(&format!("fq:{fq}")));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }
    fn full_run_triggers(&self) -> Vec<String> {
        [
            "pom.xml",
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
            "gradle.properties",
            "*.versions.toml",
            "gradle-wrapper.properties",
            "*.gradle",
            "*.gradle.kts",
            "buildSrc/",
            "build-logic/",
            ".mvn/",
            "src/main/resources/",
            "src/test/resources/",
            "META-INF/services/",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let tool = if self.gradle {
            if self.wrapper {
                "./gradlew"
            } else {
                "gradle"
            }
        } else if self.wrapper {
            "./mvnw"
        } else {
            "mvn"
        };
        let c = |argv: Vec<String>| Command { cwd: self.root.clone(), argv };
        if all {
            return vec![c(if self.gradle { vec![tool.into(), NO_VFS_WATCH.into(), "test".into()] } else { vec![tool.into(), "test".into()] })];
        }
        // (module, source set) -> classes
        let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for t in tests {
            for tr in self.test_refs(t) {
                groups.entry((tr.module, tr.source_set)).or_default().extend(tr.classes);
            }
        }
        let mut cmds = Vec::new();
        for ((module, set), classes) in groups {
            let mut argv: Vec<String> = vec![tool.into()];
            if self.gradle {
                argv.push(NO_VFS_WATCH.into());
                let task = Self::gradle_task(&set);
                // `cleanTest` first: otherwise Gradle may skip `test` as UP-TO-DATE and a selected test "passes" unrun.
                let mut chars = task.chars();
                let clean = format!("clean{}{}", chars.next().map(|c| c.to_ascii_uppercase()).unwrap_or('T'), chars.as_str());
                let prefix = if module.is_empty() { String::new() } else { format!("{}:", self.gradle_path(&module)) };
                argv.push(format!("{prefix}{clean}"));
                argv.push(format!("{prefix}{task}"));
                for cl in classes {
                    // `Outer*` also matches nested classes (`Outer$Inner`).
                    argv.push("--tests".into());
                    argv.push(format!("{cl}*"));
                }
            } else {
                argv.push("test".into());
                if !module.is_empty() {
                    // `-am` builds sibling modules from the working tree instead of ~/.m2.
                    argv.extend(["-pl".into(), module.clone(), "-am".into()]);
                }
                let patterns: Vec<String> = classes.iter().flat_map(|cl| [cl.clone(), format!("{cl}$*")]).collect();
                argv.push(format!("-Dtest={}", patterns.join(",")));
                if self.maven_needs_lenient_match(&module) {
                    argv.push(LENIENT_MATCH.into());
                }
            }
            cmds.push(c(argv));
        }
        cmds
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        tests.iter().filter(|t| self.test_ref(t).is_none_or(|tr| self.gradle && self.gradle_task_unknown(&tr))).cloned().collect()
    }
    // Maven: only a run relaxed by LENIENT_MATCH can pass without running the test. Gradle: `--tests` that matches
    // nothing fails the build, but a `test` task skipped as UP-TO-DATE or FROM-CACHE passes having run nothing, so a
    // fresh XML result must name the test's class.
    fn verify_ran(&self, tests: &[String], started: std::time::SystemTime) -> Vec<String> {
        let checked: Vec<(&String, Vec<String>)> = tests
            .iter()
            .filter_map(|t| {
                let refs: Vec<TestRef> = self.test_refs(t).into_iter().filter(|tr| self.gradle || self.maven_needs_lenient_match(&tr.module)).collect();
                (!refs.is_empty()).then(|| (t, refs.into_iter().flat_map(|tr| tr.classes).collect()))
            })
            .collect();
        if checked.is_empty() {
            return Vec::new();
        }
        let ran = fresh_report_classes(&self.abs.join(&self.root), started);
        checked
            .into_iter()
            .filter(|(_, classes)| !classes.iter().any(|c| ran.iter().any(|r| r == c || r.strip_prefix(c.as_str()).is_some_and(|rest| rest.starts_with('$')))))
            .map(|(t, _)| t.clone())
            .collect()
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        crate::util::re(&RE, r"\bProcessBuilder\b|Runtime\.getRuntime\(\)\.exec|\bProcessHandle\b").is_match(src)
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let tr = self.test_ref(test)?;
        let (module, set, classes) = (tr.module, tr.source_set, tr.classes);
        let tool = if self.gradle {
            if self.wrapper {
                "./gradlew"
            } else {
                "gradle"
            }
        } else if self.wrapper {
            "./mvnw"
        } else {
            "mvn"
        };
        let proj_abs = abs_root.join(&self.root);
        let mut cmds: Vec<Vec<String>> = Vec::new();
        // Where reports land: Gradle writes one per module (the init script makes each cover every
        // module); Maven writes one per module and each only covers that module's classes.
        // Only a file trimtest itself directs a run to write is ever deleted; the user's own JaCoCo output is not ours.
        // (Gradle's `cleanTest` already drops its exec file, and stale data there only over-approximates coverage.)
        let mut exec_to_clear: Option<std::path::PathBuf> = None;
        let report_glob: &str = if self.gradle {
            let init = scratch.join("jacoco.init.gradle");
            std::fs::write(&init, INIT_SCRIPT).ok()?;
            let p = if module.is_empty() { String::new() } else { format!("{}:", self.gradle_path(&module)) };
            // JaCoCo's plugin only creates a report task for the default `test` task; other source
            // sets (integrationTest, jvmTest) keep using the static graph.
            if set != "test" || self.gradle_task_unknown(&TestRef { module: module.clone(), source_set: set.clone(), classes: vec![] }) {
                return None;
            }
            let mut argv = vec![tool.to_string(), NO_VFS_WATCH.into(), "-I".into(), init.display().to_string(), "--console=plain".into(), format!("{p}cleanTest"), format!("{p}test")];
            for cl in &classes {
                argv.push("--tests".into());
                argv.push(format!("{cl}*"));
            }
            argv.push(format!("{p}jacocoTestReport"));
            cmds.push(argv);
            "build/reports/jacoco/test/jacocoTestReport.xml"
        } else {
            // One shared exec file for the whole reactor, then a report per module: a test in one
            // module routinely executes code from the modules it depends on.
            let exec = scratch.join("jacoco.exec");
            let goal = |g: &str| format!("org.jacoco:jacoco-maven-plugin:{JACOCO_VERSION}:{g}");
            let mut scope: Vec<String> = Vec::new();
            if !module.is_empty() {
                scope.extend(["-pl".to_string(), module.clone(), "-am".to_string()]);
            }
            // A build that already runs the JaCoCo agent (commons-codec does) honours `-Djacoco.destFile`; a second
            // agent would make the JVM refuse to start ("duplicate class definition for java.lang.$JaCoCo").
            let own_agent = self.maven_runs_jacoco_agent(&proj_abs, scratch, tool);
            let mut run = vec![tool.to_string()];
            if !own_agent {
                run.push(goal("prepare-agent"));
            }
            run.extend([
                "test".to_string(),
                format!("-Dtest={}", classes.iter().flat_map(|cl| [cl.clone(), format!("{cl}$*")]).collect::<Vec<_>>().join(",")),
                format!("-Djacoco.destFile={}", exec.display()),
            ]);
            if self.maven_needs_lenient_match(&module) {
                run.push(LENIENT_MATCH.into());
            }
            run.extend(scope.clone());
            let mut report = vec![tool.to_string(), goal("report"), format!("-Djacoco.dataFile={}", exec.display())];
            report.extend(scope);
            cmds.push(run);
            cmds.push(report);
            exec_to_clear = Some(exec);
            "target/site/jacoco/jacoco.xml"
        };
        let steps: Vec<(Command, EnvVars)> = cmds.into_iter().map(|argv| (Command { cwd: self.root.clone(), argv }, vec![])).collect();
        let files = self.repo_files(abs_root);
        let opaque_static = self.opaque_files(abs_root, &files);
        let (proj, glob) = (proj_abs.clone(), report_glob.to_string());
        Some(CoverageRun {
            before: Box::new({
                let (proj, glob) = (proj.clone(), glob.clone());
                move || {
                    if let Some(e) = &exec_to_clear {
                        let _ = std::fs::remove_file(e);
                    }
                    for r in find_reports(&proj, &glob) {
                        let _ = std::fs::remove_file(r);
                    }
                }
            }),
            steps,
            parse: Box::new(move || {
                let reports = find_reports(&proj, &glob);
                if reports.is_empty() {
                    // Not an abort of the whole recording: this test keeps using the static graph.
                    return Err(crate::IncompleteCoverage(proj.join(&glob)).into());
                }
                // "<package>/<SourceFile>" -> repo files
                let mut by_key: HashMap<String, Vec<&String>> = HashMap::new();
                for f in files.iter() {
                    if let Some(i) = f.find("/java/").or_else(|| f.find("/kotlin/")) {
                        let rest = &f[i + if f[i..].starts_with("/java/") { 6 } else { 8 }..];
                        by_key.entry(rest.to_string()).or_default().push(f);
                    }
                }
                let mut cov = Covered::default();
                cov.opaque.extend(opaque_static.iter().cloned());
                let mut parsed = Vec::new();
                for r in &reports {
                    parsed.extend(crate::cov::jacoco_xml(&std::fs::read_to_string(r)?)?);
                }
                for jf in parsed {
                    let key = if jf.package.is_empty() { jf.name.clone() } else { format!("{}/{}", jf.package, jf.name) };
                    let suffix = format!("/{key}");
                    let paths: Vec<&String> = by_key.get(&key).cloned().unwrap_or_else(|| files.iter().filter(|f| f.ends_with(&suffix) || **f == key).collect());
                    // Executed code in a file whose package does not match its directory: the report's path
                    // names no file, so coverage cannot say which one ran and the test may depend on any. The
                    // same-named files are still credited.
                    let paths = if paths.is_empty() {
                        if !jf.covered.is_empty() {
                            cov.unmapped = true;
                        }
                        files.iter().filter(|f| f.rsplit('/').next() == Some(jf.name.as_str())).collect()
                    } else {
                        paths
                    };
                    for p in paths {
                        if !jf.covered.is_empty() {
                            cov.files.insert(p.clone());
                            cov.lines.insert(p.clone(), jf.covered.clone());
                        }
                        if jf.total == 0 {
                            cov.opaque.insert(p.clone());
                        }
                    }
                }
                Ok(cov)
            }),
        })
    }
}

/// Every file under `dir` whose path ends with `suffix` (e.g. `target/site/jacoco/jacoco.xml`).
fn find_reports(dir: &Path, suffix: &str) -> Vec<std::path::PathBuf> {
    fn walk(dir: &Path, suffix: &str, depth: usize, out: &mut Vec<std::path::PathBuf>) {
        if depth > 8 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if matches!(name.as_str(), ".git" | "node_modules" | "src" | ".gradle" | ".trimtest") {
                    continue;
                }
                walk(&p, suffix, depth + 1, out);
            } else if p.to_string_lossy().replace('\\', "/").ends_with(&format!("/{suffix}")) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, suffix, 0, &mut out);
    out
}

/// Classes that a fresh surefire/failsafe report shows ran at least one test (skipped ones count), by report
/// file name and by the `classname` of its test cases (TestNG writes one suite file for everything).
fn fresh_report_classes(root: &Path, started: std::time::SystemTime) -> BTreeSet<String> {
    // Coarse file system clocks (1-2 s) must not make a report from this very run look stale.
    let since = started.checked_sub(std::time::Duration::from_secs(2)).unwrap_or(started);
    let mut out = BTreeSet::new();
    walk_reports(root, 0, since, &mut out);
    out
}

fn walk_reports(dir: &Path, depth: usize, since: std::time::SystemTime, out: &mut BTreeSet<String>) {
    const MAX_DEPTH: usize = 12;
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    // Gradle writes `build/test-results/<task>/TEST-*.xml`.
    let gradle_results = dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("test-results");
    if name == "surefire-reports" || name == "failsafe-reports" || gradle_results {
        for e in rd.flatten() {
            let p = e.path();
            let f = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let Some(cls) = f.strip_prefix("TEST-").and_then(|r| r.strip_suffix(".xml")) else { continue };
            if !e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m >= since) {
                continue;
            }
            if let Some(cases) = report_cases(&p) {
                out.insert(cls.to_string());
                out.extend(cases);
            }
        }
        return;
    }
    if depth >= MAX_DEPTH {
        return;
    }
    for e in rd.flatten() {
        let n = e.file_name();
        let n = n.to_string_lossy();
        if matches!(n.as_ref(), "src" | ".git" | "node_modules" | "classes" | "test-classes" | "generated-sources" | "generated-test-sources" | "maven-status" | "maven-archiver") {
            continue;
        }
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            walk_reports(&e.path(), depth + 1, since, out);
        }
    }
}

/// `Some(classnames of the test cases)` when the report's `<testsuite>` ran at least one test, else `None`.
fn report_cases(path: &Path) -> Option<BTreeSet<String>> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_file(path).ok()?;
    let mut buf = Vec::new();
    let mut cases = BTreeSet::new();
    let mut ran = false;
    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let attr = |k: &str| e.attributes().flatten().find(|a| a.key.as_ref() == k).and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()));
                match e.name().as_ref() {
                    "testsuite" => ran |= attr("tests").and_then(|v| v.trim().parse::<u64>().ok()).is_some_and(|n| n > 0),
                    "testcase" => {
                        if let Some(c) = attr("classname") {
                            cases.insert(c);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    ran.then_some(cases)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trimtest_core::UnitKind;

    fn jvm() -> Jvm {
        Jvm {
            root: String::new(),
            gradle: true,
            wrapper: false,
            abs: Default::default(),
            project_dirs: Default::default(),
            files: Default::default(),
            opaque: Default::default(),
            own_agent: Default::default(),
        }
    }

    /// Java block comments do not nest: a `/*` inside a Javadoc (`'/*'` in commons-codec's Rule.java) must not
    /// swallow the rest of the file, or every later edit looks like "no change" and selects nothing.
    #[test]
    fn a_pom_with_its_own_jacoco_agent_is_recognised() {
        assert!(pom_runs_jacoco_agent("<plugin><artifactId>jacoco-maven-plugin</artifactId><goals><goal>prepare-agent</goal></goals></plugin>"));
        assert!(!pom_runs_jacoco_agent("<plugin><artifactId>maven-surefire-plugin</artifactId></plugin>"));
        // Naming the plugin without wiring the agent (a report-only setup) still needs ours.
        assert!(!pom_runs_jacoco_agent("<plugin><artifactId>jacoco-maven-plugin</artifactId><goals><goal>report</goal></goals></plugin>"));
    }

    #[test]
    fn kotlin_files_split_into_units_and_others_do_not() {
        let j = jvm();
        let src = "package p\n\nclass A {\n    fun f() = 1\n}\n";
        let units = j.units("src/main/kotlin/p/A.kt", src).expect("kotlin units");
        assert!(units.iter().any(|u| u.key == "A.f()" && u.kind == UnitKind::Func && u.lines == (4, 4)));
        // Edits that do not parse stay at file level.
        assert!(j.units("A.kt", "class A { fun f( {").is_none());
        assert!(j.units("A.scala", src).is_none());
    }

    /// Kotest specs declare their tests in the class header (`class UserSpec : FunSpec({ ... })`), with no
    /// JUnit annotation, so the header itself must mark the file as a test.
    #[test]
    fn a_kotest_spec_class_is_a_test_marker() {
        for header in [
            "class UserSpec : FunSpec({ test(\"a\") { } })",
            "class UserSpec : StringSpec({ \"a\" { } })",
            "class UserSpec : DescribeSpec({ describe(\"a\") { } })",
            "class UserSpec : WordSpec({ \"a\" should { } })",
            "class UserSpec : FreeSpec({ \"a\" - { } })",
            "class UserSpec : BehaviorSpec({ given(\"a\") { } })",
            "class UserSpec : io.kotest.core.spec.style.FunSpec({ })",
            "class UserSpec(val seed: Int) :\n    FunSpec({ })",
            "class UserSpec(val seed: Int = size()) : FunSpec({ })",
            "class UserSpec<T>(val seed: T) : FunSpec({ })",
            "object UserSpec : FunSpec({ })",
            "class UserSpec constructor() : FunSpec({ })",
            "class UserSpec constructor(val seed: Int = maxOf(1, size())) : FunSpec({ })",
        ] {
            let src = format!("package p\n\nimport io.kotest.core.spec.style.*\n\n{header}\n");
            assert!(is_test_marker(&src, true), "{header}");
        }
    }

    /// A superclass qualified with another package is not Kotest's, even when it shares the name (CodeRabbit 4831818550).
    #[test]
    fn a_qualified_spec_name_from_another_package_is_not_a_test() {
        let src = "package p\n\nopen class FunSpec\nclass Fixture : p.FunSpec()\n";
        assert!(!is_test_marker(src, true), "{src}");
    }

    /// A bare `FunSpec` is Kotest only where the file imports Kotest. With no import it names the file's own class
    /// (CodeRabbit 4831818550): selecting it could give Gradle a `--tests` filter that matches nothing.
    #[test]
    fn an_unqualified_spec_name_needs_a_kotest_import() {
        let own = "package p\n\nopen class FunSpec\nclass Fixture : FunSpec()\n";
        assert!(!is_test_marker(own, true), "{own}");
        let imported = "package p\n\nimport io.kotest.core.spec.style.FunSpec\n\nclass UserSpec : FunSpec({ })\n";
        assert!(is_test_marker(imported, true), "{imported}");
        let wildcard = "package p\n\nimport io.kotest.core.spec.style.*\n\nclass UserSpec : FunSpec({ })\n";
        assert!(is_test_marker(wildcard, true), "{wildcard}");
        // Kotlin allows a semicolon after the package clause, with the import on the same line.
        let semi = "package p; import io.kotest.core.spec.style.FunSpec\n\nclass UserSpec : FunSpec({ })\n";
        assert!(is_test_marker(semi, true), "{semi}");
        assert!(jvm().extract("src/test/kotlin/p/UserSpec.kt", semi).is_test);
    }

    /// A `@Named` class header with a space before its closing parenthesis still declares its bean (CodeRabbit 4831818564).
    #[test]
    fn a_spaced_named_class_header_declares_its_bean() {
        let decl = "package p;\n@Named(\"mailer\" )\npublic class Mailer {}\n";
        assert!(jvm().extract("src/main/java/p/Mailer.java", decl).provides.contains(&"bean:mailer".to_string()));
    }

    /// A plain Kotlin class, even one in a test source set, is not a test: no spec base, no annotation.
    #[test]
    fn a_plain_kotlin_class_is_not_a_test_marker() {
        for src in [
            "package p\n\nclass User(val name: String) : Base() {\n    fun f() = name\n}\n",
            "package p\n\nclass Helper {\n    fun spec() = 1\n}\n",
            "package p\n\nclass Specs : Iterable<Int> {\n    override fun iterator() = listOf(1).iterator()\n}\n",
            // A spec type passed as a constructor parameter is not a superclass.
            "package p\n\nimport io.kotest.core.spec.style.FunSpec\n\nclass Fixture(val template: FunSpec) {\n    fun value() = 1\n}\n",
            "package p\n\nimport io.kotest.core.spec.style.FunSpec\n\nclass Fixture(\n    val template: FunSpec,\n    val other: Int,\n) {\n    fun value() = 1\n}\n",
        ] {
            assert!(!is_test_marker(src, true), "{src}");
        }
        let j = jvm();
        let src = "package p\n\nclass Helper : Base()\n";
        assert!(!j.extract("src/test/kotlin/p/Helper.kt", src).is_test);
        let spec = "package p\n\nimport io.kotest.core.spec.style.FunSpec\n\nclass UserSpec : FunSpec({ })\n";
        assert!(j.extract("src/test/kotlin/p/UserSpec.kt", spec).is_test);
    }

    #[test]
    fn a_slash_star_inside_a_java_comment_does_not_hide_later_edits() {
        let src = "/** Lines starting with '/*' start a comment. */\nclass A { int f() { return 1; } }\n";
        let j = jvm();
        assert_ne!(j.fingerprint("A.java", src), j.fingerprint("A.java", &src.replace("return 1", "return 2")));
    }

    /// A Spring annotation written inside a string declares no bean (CodeRabbit 4862795295). The sample file would
    /// otherwise answer a real `@Qualifier("mailer")` and block the widening that finds the XML-backed bean.
    #[test]
    fn a_spring_annotation_inside_a_string_declares_no_bean() {
        let j = jvm();
        let sample = "package p\n\nval sample = \"\"\"@Service(\"mailer\")\"\"\"\n";
        let provides = j.extract("src/main/kotlin/p/Sample.kt", sample).provides;
        assert!(!provides.contains(&"bean:mailer".to_string()), "a string literal declared a bean: {provides:?}");
        // The same text in code still declares, and its literal argument is still read.
        let real = "package p\n\n@Service(\"mailer\")\nclass Mailer\n";
        assert!(j.extract("src/main/kotlin/p/Mailer.kt", real).provides.contains(&"bean:mailer".to_string()));
        let comment = "package p\n\n// @Service(\"mailer\")\nclass Mailer\n";
        let provides = j.extract("src/main/kotlin/p/Mailer.kt", comment).provides;
        assert!(!provides.contains(&"bean:mailer".to_string()), "a comment declared a bean: {provides:?}");
    }

    /// `@Bean(name = {"ledger"})` makes `ledger`, not the method name (CodeRabbit 4862795315).
    #[test]
    fn a_bean_with_an_array_of_names_declares_those_names() {
        let j = jvm();
        let cfg = "package p\n\n@Configuration\nclass Cfg {\n  @Bean(name = {\"ledger\", \"journal\"}) fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", cfg).provides;
        assert!(provides.contains(&"bean:ledger".to_string()), "{provides:?}");
        assert!(provides.contains(&"bean:journal".to_string()), "{provides:?}");
        assert!(!provides.contains(&"bean:mailer".to_string()), "the method name stood in for an explicit array name: {provides:?}");
        // A name we cannot read leaves the bean unnamed rather than under the method's name.
        let computed = "package p\n\nclass Cfg {\n  @Bean(name = NAMES) fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", computed).provides;
        assert!(!provides.contains(&"bean:mailer".to_string()), "an unreadable name fell back to the method name: {provides:?}");
        // An attribute that does not name the bean keeps Spring's default, and its literal names no other bean.
        let init = "package p\n\nclass Cfg {\n  @Bean(initMethod = \"close\") fun mailer(): Any = Any()\n}\n";
        assert!(j.extract("src/main/kotlin/p/Cfg.kt", init).provides.contains(&"bean:mailer".to_string()));
        let both = "package p\n\nclass Cfg {\n  @Bean(name = {\"ledger\"}, initMethod = \"close\") fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", both).provides;
        assert!(provides.contains(&"bean:ledger".to_string()), "{provides:?}");
        assert!(!provides.contains(&"bean:close".to_string()), "an attribute value was read as a bean name: {provides:?}");
        let reversed = "package p\n\nclass Cfg {\n  @Bean(initMethod = \"start\", name = {\"ledger\"}) fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", reversed).provides;
        assert!(provides.contains(&"bean:ledger".to_string()), "an explicit name after another attribute was missed: {provides:?}");
        assert!(!provides.contains(&"bean:mailer".to_string()), "the method name stood in for an explicit name after another attribute: {provides:?}");
        assert!(!provides.contains(&"bean:start".to_string()), "an initMethod value was read as a bean name: {provides:?}");
        let value_late = "package p\n\nclass Cfg {\n  @Bean(initMethod = \"start\", value = {\"ledger\"}) fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", value_late).provides;
        assert!(provides.contains(&"bean:ledger".to_string()), "an explicit value after another attribute was missed: {provides:?}");
        assert!(!provides.contains(&"bean:mailer".to_string()), "the method name stood in for an explicit value: {provides:?}");
    }

    /// A `}` inside a name does not end the array: the names come from the whole value, not from text cut at the
    /// first brace (4fa3759).
    #[test]
    fn an_array_bean_name_may_hold_a_closing_brace() {
        let j = jvm();
        let cfg = "package p\n\n@Configuration\nclass Cfg {\n  @Bean(name = {\"ledger}\", \"journal\"}) fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", cfg).provides;
        assert!(provides.contains(&"bean:ledger}".to_string()), "a name holding a closing brace was lost: {provides:?}");
        assert!(provides.contains(&"bean:journal".to_string()), "{provides:?}");
        assert!(!provides.contains(&"bean:mailer".to_string()), "the method name stood in for an array name: {provides:?}");
    }

    /// A concatenated name holds its text only at run time, so neither the prefix nor the method name is its name:
    /// a false provider would block widening to the file that really declares the bean.
    #[test]
    fn a_concatenated_bean_name_declares_no_bean() {
        let j = jvm();
        let cfg = "package p\n\n@Configuration\nclass Cfg {\n  @Bean(name = \"mailer-\" + SUFFIX) fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", cfg).provides;
        assert!(!provides.contains(&"bean:mailer-".to_string()), "a prefix of a concatenated name was published: {provides:?}");
        assert!(!provides.contains(&"bean:mailer".to_string()), "the method name stood in for a concatenated name: {provides:?}");
    }

    /// A Kotlin template holds its text only at run time, so neither the template nor its prefix is the bean name.
    #[test]
    fn a_templated_bean_name_declares_no_bean() {
        let j = jvm();
        let cfg = "package p\n\n@Configuration\nclass Cfg {\n  @Bean(value = \"ledger${suffix}\") fun mailer(): Any = Any()\n}\n";
        let provides = j.extract("src/main/kotlin/p/Cfg.kt", cfg).provides;
        assert!(!provides.contains(&"bean:ledger".to_string()), "a prefix of a template was published: {provides:?}");
        assert!(!provides.contains(&"bean:ledger${suffix}".to_string()), "a template was published as a name: {provides:?}");
        assert!(!provides.contains(&"bean:mailer".to_string()), "the method name stood in for a template: {provides:?}");
    }

    /// A commented-out or quoted Kotest header does not make the file a test (CodeRabbit 4862795328): Gradle would
    /// be given a `--tests` filter that matches nothing.
    #[test]
    fn a_commented_out_or_quoted_kotest_header_is_not_a_test() {
        let comment = "package p\n\n// class Example : io.kotest.core.spec.style.FunSpec({})\nclass Fixture\n";
        assert!(!is_test_marker(comment, true), "{comment}");
        let block = "package p\n\n/* class Example : FunSpec({}) */\nclass Fixture\n";
        assert!(!is_test_marker(block, true), "{block}");
        let quoted = "package p\n\nval sample = \"class Example : io.kotest.core.spec.style.FunSpec({})\"\nclass Fixture\n";
        assert!(!is_test_marker(quoted, true), "{quoted}");
        // Java has no Kotest header, and its comments do not nest.
        let java = "/** @Test in a comment */\nclass Fixture { /* */ }\n";
        assert!(!is_test_marker(java, false), "{java}");
    }

    /// `import io.kotest.core.spec.style.FunSpec as Spec` names the same superclass (CodeRabbit 4862795328).
    #[test]
    fn a_kotest_superclass_under_an_alias_is_a_test() {
        let src = "package p\n\nimport io.kotest.core.spec.style.FunSpec as Spec\n\nclass UserSpec : Spec({ })\n";
        assert!(is_test_marker(src, true), "{src}");
        // An alias of a type outside Kotest is not a spec, even when its name looks like one.
        let other = "package p\n\nimport p.other.FunSpec as Spec\n\nclass Fixture : Spec({ })\n";
        assert!(!is_test_marker(other, true), "{other}");
    }

    /// A qualifier on the bean's own class makes it a candidate for that name (CodeRabbit 4862795347). An unrelated
    /// bean called `fast` must not be the only answer.
    #[test]
    fn a_qualifier_on_the_bean_class_is_a_candidate() {
        let j = jvm();
        let fast = "package p\n\n@Component\n@Qualifier(\"fast\")\nclass FastSender : Sender\n";
        let cache = "package p\n\n@Component(\"fast\")\nclass Cache\n";
        let caller = "package p\n\nclass Caller {\n  @Autowired @Qualifier(\"fast\") lateinit var sender: Sender\n}\n";
        let (fast_p, cache_p, caller_p) = ("src/main/kotlin/p/FastSender.kt", "src/main/kotlin/p/Cache.kt", "src/main/kotlin/p/Caller.kt");
        assert!(j.extract(fast_p, fast).provides.contains(&"qual:fast".to_string()));
        let idx = spring_index(&j, &[(fast_p, fast), (cache_p, cache), (caller_p, caller)]);
        let got = j.resolve(caller_p, "qual:fast", &idx);
        assert!(got.contains(&fast_p.to_string()) && got.contains(&cache_p.to_string()), "only some candidates were found: {got:?}");
    }

    /// A qualifier on a bean method names that bean (CodeRabbit 4862795347): Spring matches `@Bean @Qualifier("fast")`
    /// to a `@Qualifier("fast")` injection point, so the method's file is a candidate for that name.
    #[test]
    fn a_qualifier_on_a_bean_method_is_a_candidate() {
        let j = jvm();
        let after = "package p\n\n@Configuration\nclass Cfg {\n  @Bean\n  @Qualifier(\"fast\")\n  fun fastSender(): Sender = FastSender()\n}\n";
        let before = "package p\n\n@Configuration\nclass Cfg {\n  @Qualifier(\"fast\")\n  @Bean\n  fun fastSender(): Sender = FastSender()\n}\n";
        for src in [after, before] {
            let provides = j.extract("src/main/kotlin/p/Cfg.kt", src).provides;
            assert!(provides.contains(&"qual:fast".to_string()), "{src}\n{provides:?}");
        }
    }

    /// A qualifier on an injection point, field or parameter names no bean. Declaring one there would look like a
    /// provider, stop `Jvm::resolve` from widening, and hide a test (CodeRabbit 4862795347).
    #[test]
    fn a_qualifier_on_an_injection_point_declares_no_bean() {
        let j = jvm();
        let field = "package p\n\nclass Caller {\n  @Autowired @Qualifier(\"fast\") lateinit var sender: Sender\n}\n";
        let parameter = "package p\n\n@Configuration\nclass Cfg {\n  @Bean\n  fun sender(@Qualifier(\"fast\") kind: String): Sender = sender()\n}\n";
        for src in [field, parameter] {
            let provides = j.extract("src/main/kotlin/p/Cfg.kt", src).provides;
            assert!(!provides.contains(&"qual:fast".to_string()), "{src}\n{provides:?}");
        }
    }

    /// An index over the given files, built from what `extract` says each file provides.
    fn spring_index(j: &Jvm, files: &[(&str, &str)]) -> Index {
        let mut idx = Index::default();
        for (rel, src) in files {
            idx.files.insert(rel.to_string());
            for p in j.extract(rel, src).provides {
                idx.provides.entry(p).or_default().push(rel.to_string());
            }
        }
        idx
    }

    /// A qualifier is not a bean name. Spring also matches a qualifier declared outside the source
    /// (`<qualifier value="fast"/>` in XML), so an unrelated indexed bean merely named `fast` cannot answer
    /// `@Qualifier("fast")`: the reference widens instead (CodeRabbit 4862795347).
    #[test]
    fn an_unrelated_bean_named_like_a_qualifier_does_not_answer_it() {
        let j = jvm();
        let caller = "package p\n\nclass Caller {\n  @Autowired @Qualifier(\"fast\") lateinit var sender: Sender\n}\n";
        let unrelated = "package p\n\n@Component(\"fast\")\nclass Cache\n";
        // The bean the XML names: nothing in source declares its qualifier.
        let xml_only = "package p\n\nclass FastSender : Sender\n";
        let caller_p = "src/main/kotlin/p/Caller.kt";
        let cache_p = "src/main/kotlin/p/Cache.kt";
        let fast_p = "src/main/kotlin/p/FastSender.kt";
        let imports = j.extract(caller_p, caller).imports;
        assert!(imports.contains(&"qual:fast".to_string()), "the qualifier was recorded as a bean name: {imports:?}");
        let idx = spring_index(&j, &[(caller_p, caller), (cache_p, unrelated), (fast_p, xml_only)]);
        let mut got = j.resolve(caller_p, "qual:fast", &idx);
        got.sort();
        let mut all = vec![cache_p.to_string(), caller_p.to_string(), fast_p.to_string()];
        all.sort();
        assert_eq!(got, all, "an unrelated bean named `fast` answered the qualifier");
    }

    /// A bean merely named `mailer` is not evidence that the qualifier `mailer` has no other owner: one declared in
    /// XML could share it. The precise case needs a qualifier declared in the source.
    #[test]
    fn a_qualifier_with_only_a_matching_bean_name_widens_to_every_file() {
        let j = jvm();
        let decl = "package p;\n@Service(\"mailer\")\npublic class Mailer {}\n";
        let user = "package p;\nclass Caller {\n  @Autowired @Qualifier(\"mailer\") Mailer m;\n}\n";
        let other = "package p;\n@Service(\"billing\")\npublic class Billing {}\n";
        let (mailer, caller, billing) = ("src/main/java/p/Mailer.java", "src/main/java/p/Caller.java", "src/main/java/p/Billing.java");
        assert!(j.extract(caller, user).imports.contains(&"qual:mailer".to_string()));
        assert!(!j.extract(caller, user).provides.contains(&"qual:mailer".to_string()));
        let idx = spring_index(&j, &[(mailer, decl), (caller, user), (billing, other)]);
        let mut got = j.resolve(caller, "qual:mailer", &idx);
        got.sort();
        assert_eq!(got, vec![billing.to_string(), caller.to_string(), mailer.to_string()]);
    }

    /// A source declaration of the qualifier does not settle it either: an XML `<qualifier>` can put the same
    /// qualifier on another bean, and no Java or Kotlin file declares that one. The reference must widen, or a
    /// change to the XML bean's file is missed.
    #[test]
    fn a_source_qualifier_with_an_xml_bean_sharing_it_widens_to_every_file() {
        let j = jvm();
        // The source declaration: `@Component @Qualifier("fast")` on this class.
        let fast = "package p\n\n@Component\n@Qualifier(\"fast\")\nclass FastSender : Sender\n";
        let caller = "package p\n\nclass Caller {\n  @Autowired @Qualifier(\"fast\") lateinit var sender: Sender\n}\n";
        // The bean XML names and qualifies; nothing in source declares its qualifier.
        let xml_only = "package p\n\nclass XmlSender : Sender\n";
        let (fast_p, caller_p, xml_p) = ("src/main/kotlin/p/FastSender.kt", "src/main/kotlin/p/Caller.kt", "src/main/kotlin/p/XmlSender.kt");
        assert!(j.extract(fast_p, fast).provides.contains(&"qual:fast".to_string()));
        let idx = spring_index(&j, &[(fast_p, fast), (caller_p, caller), (xml_p, xml_only)]);
        let mut got = j.resolve(caller_p, "qual:fast", &idx);
        got.sort();
        let mut all = vec![caller_p.to_string(), fast_p.to_string(), xml_p.to_string()];
        all.sort();
        assert_eq!(got, all, "a source qualifier answered for an XML bean that shares it");
    }

    /// A qualifier naming a bean that no project file declares (an XML bean, say) cannot be traced, so it
    /// widens to every file rather than to none.
    #[test]
    fn a_qualifier_with_no_declaration_widens_to_every_file() {
        let j = jvm();
        let user = "package p;\nclass Caller {\n  @Qualifier(\"ghost\") Mailer m;\n}\n";
        let other = "package p;\nclass Other {}\n";
        let (caller, other_path) = ("src/main/java/p/Caller.java", "src/main/java/p/Other.java");
        assert!(j.extract(caller, user).imports.contains(&"qual:ghost".to_string()));
        let idx = spring_index(&j, &[(caller, user), (other_path, other)]);
        let mut got = j.resolve(caller, "qual:ghost", &idx);
        got.sort();
        assert_eq!(got, vec![caller.to_string(), other_path.to_string()]);
    }

    /// A `@Bean` method is the bean named after the method, unless the annotation gives a name.
    #[test]
    fn a_bean_method_declares_its_method_name_or_its_explicit_name() {
        let j = jvm();
        let java = "package p;\n@Configuration\nclass Cfg {\n  @Bean\n  public Mailer mailer() { return null; }\n  @Bean(\"ledger\")\n  Ledger books() { return null; }\n  @Bean @Scope(\"prototype\")\n  Audit audit() { return null; }\n}\n";
        let provides = j.extract("src/main/java/p/Cfg.java", java).provides;
        assert!(provides.contains(&"bean:mailer".to_string()), "{provides:?}");
        assert!(provides.contains(&"bean:ledger".to_string()), "{provides:?}");
        assert!(provides.contains(&"bean:audit".to_string()), "{provides:?}");
        let kt = "package p\n\n@Configuration\nclass Cfg {\n    @Bean\n    fun mailer(): Mailer = Mailer()\n}\n";
        assert!(j.extract("src/main/kotlin/p/Cfg.kt", kt).provides.contains(&"bean:mailer".to_string()));
    }

    /// A stereotype with no name takes the decapitalised class name as its bean name, so a qualifier can
    /// reach it by that name.
    #[test]
    fn an_unnamed_stereotype_declares_its_decapitalised_class_name() {
        let j = jvm();
        let java = "package p;\n@Service\npublic class MailService {}\n";
        assert!(j.extract("src/main/java/p/MailService.java", java).provides.contains(&"bean:mailService".to_string()));
        let kt = "package p\n\n@Component\nclass URLCache\n";
        assert!(j.extract("src/main/kotlin/p/URLCache.kt", kt).provides.contains(&"bean:URLCache".to_string()));
    }

    /// `@SpringBootTest` loads the whole application context, so a test carrying it depends on every file.
    #[test]
    fn a_spring_boot_test_depends_on_every_file() {
        let j = jvm();
        let any = trimtest_core::adapter::ANY_SPEC.to_string();
        let java = "package p;\n@SpringBootTest\nclass AppTest {\n  @Test void boots() {}\n}\n";
        assert!(j.extract("src/test/java/p/AppTest.java", java).imports.contains(&any));
        let kt = "package p\n\n@SpringBootTest\nclass AppTest {\n    @Test fun boots() {}\n}\n";
        assert!(j.extract("src/test/kotlin/p/AppTest.kt", kt).imports.contains(&any));
        // A test without it keeps its ordinary, traced imports only.
        let plain = "package p;\nclass PlainTest {\n  @Test void t() {}\n}\n";
        assert!(!j.extract("src/test/java/p/PlainTest.java", plain).imports.contains(&any));
    }

    /// A test slice (`@WebMvcTest`, `@DataJpaTest`, ...) loads only part of the context, but a slice can
    /// include any bean, so it depends on every file. Matched by name, qualified or not.
    #[test]
    fn a_test_slice_depends_on_every_file() {
        let j = jvm();
        let any = trimtest_core::adapter::ANY_SPEC.to_string();
        let mvc = "package p;\n@WebMvcTest(UserController.class)\nclass UserControllerTest {\n  @Test void f() {}\n}\n";
        assert!(j.extract("src/test/java/p/UserControllerTest.java", mvc).imports.contains(&any));
        let qualified = "package p;\n@org.springframework.boot.test.autoconfigure.web.servlet.WebMvcTest\nclass UserControllerTest {\n  @Test void f() {}\n}\n";
        assert!(j.extract("src/test/java/p/UserControllerTest.java", qualified).imports.contains(&any));
        let jpa = "package p\n\n@DataJpaTest\nclass RepoTest {\n    @Test fun f() {}\n}\n";
        assert!(j.extract("src/test/kotlin/p/RepoTest.kt", jpa).imports.contains(&any));
        let json = "package p;\n@JsonTest\nclass JsonTest {\n  @Test void f() {}\n}\n";
        assert!(j.extract("src/test/java/p/MyJsonTest.java", json).imports.contains(&any));
        // A name that only contains a slice name is not a slice.
        let not_slice = "package p;\n@WebMvcTestHelper\nclass HelperTest {\n  @Test void f() {}\n}\n";
        assert!(!j.extract("src/test/java/p/HelperTest.java", not_slice).imports.contains(&any));
    }

    /// An abstract base carrying `@SpringBootTest` loads the context for its concrete subclasses, which
    /// inherit the annotation. The base is not itself a test, but it must carry the context dependency so
    /// the inheritance edge from a subclass reaches every file the context can load.
    #[test]
    fn a_spring_boot_test_on_an_abstract_base_covers_its_subclasses() {
        let j = jvm();
        let any = trimtest_core::adapter::ANY_SPEC.to_string();
        let base = "package p;\n@SpringBootTest\npublic abstract class BaseTest {}\n";
        let e = j.extract("src/test/java/p/BaseTest.java", base);
        assert!(!e.is_test, "the base has no test methods and must not run as a test");
        assert!(e.imports.contains(&any), "the context dependency was dropped with the base: {:?}", e.imports);
    }

    /// A renamed Spring-managed class is not a proven move. The recording predates the new path, and Spring
    /// component-scans it into every context that loads (the `springshop` bench fixture: renaming an imported-by-
    /// nobody `@Configuration` selected 0 of 3 tests). Rename detection must leave it a deletion plus an addition,
    /// which widens; a plain class with the same shape still moves.
    #[test]
    fn a_renamed_spring_managed_class_is_not_a_proven_move() {
        use std::collections::BTreeMap;
        use trimtest_core::map::CacheEntry;
        let j = jvm();
        let entry = |rel: &str, src: &str| CacheEntry { fp: src.to_string(), ex: j.extract(rel, src), edges: vec![], units: None };
        let moves = |old: &str, new: &str, src: &str| {
            let (o, n) = (entry(old, src), entry(new, src));
            let cand = BTreeMap::from([(old.to_string(), new.to_string())]);
            let old_g = BTreeMap::from([(old.to_string(), o)]);
            let new_g = BTreeMap::from([(new.to_string(), n)]);
            trimtest_core::rename::valid_moves(&old_g, &new_g, cand, &|_| None).len()
        };
        let managed = [
            "package p;\n@Configuration\npublic class ShopConfig {\n  @Bean TaxPolicy taxPolicy() { return null; }\n}\n",
            "package p;\n@Configuration\npublic class Empty {}\n",
            "package p;\n@Service\npublic class Svc {}\n",
            "package p;\n@RestController\npublic class Api {}\n",
            "package p\n\n@Component\nclass Handler\n",
        ];
        for src in managed {
            let ext = if src.starts_with("package p;") { "java" } else { "kt" };
            assert_eq!(moves(&format!("src/main/{ext}/p/A.{ext}"), &format!("src/main/{ext}/p/B.{ext}"), src), 0, "{src}");
        }
        let plain = "package p;\npublic class Util {}\n";
        assert_eq!(moves("src/main/java/p/A.java", "src/main/java/p/B.java", plain), 1, "a plain class still moves");
    }

    /// A source declaration of a bean name does not settle a `bean:` spec either: XML can declare another bean
    /// with the same `id`, and no Java or Kotlin file declares that one. The reference must widen.
    #[test]
    fn a_source_bean_name_with_an_xml_bean_sharing_it_widens_to_every_file() {
        let j = jvm();
        // The source declaration: `@Service("mailer")` on this class.
        let decl = "package p;\n@Service(\"mailer\")\npublic class Mailer {}\n";
        let user = "package p;\nclass Caller {\n  @Resource(name = \"mailer\") Mailer m;\n}\n";
        // The bean XML names with the same id; nothing in source declares it.
        let xml_only = "package p;\npublic class XmlMailer {}\n";
        let (mailer, caller, xml_p) = ("src/main/java/p/Mailer.java", "src/main/java/p/Caller.java", "src/main/java/p/XmlMailer.java");
        assert!(j.extract(mailer, decl).provides.contains(&"bean:mailer".to_string()));
        assert!(j.extract(caller, user).imports.contains(&"bean:mailer".to_string()));
        let idx = spring_index(&j, &[(mailer, decl), (caller, user), (xml_p, xml_only)]);
        let mut got = j.resolve(caller, "bean:mailer", &idx);
        got.sort();
        let mut all = vec![caller.to_string(), mailer.to_string(), xml_p.to_string()];
        all.sort();
        assert_eq!(got, all, "a source bean name answered for an XML bean that shares it");
    }

    /// `@Resource(name = "mailer")` injects by bean name. It records a `bean:` spec and links to the file that
    /// declares that name, but `resolve` widens: XML can declare another bean with the same id.
    #[test]
    fn a_resource_name_links_to_the_bean_that_declares_that_name() {
        let j = jvm();
        let decl = "package p;\n@Service(\"mailer\")\npublic class Mailer {}\n";
        let user = "package p;\nclass Caller {\n  @Resource(name = \"mailer\") Mailer m;\n}\n";
        let other = "package p;\n@Service(\"billing\")\npublic class Billing {}\n";
        let (mailer, caller, billing) = ("src/main/java/p/Mailer.java", "src/main/java/p/Caller.java", "src/main/java/p/Billing.java");
        assert!(j.extract(caller, user).imports.contains(&"bean:mailer".to_string()));
        assert!(j.extract(mailer, decl).provides.contains(&"bean:mailer".to_string()));
        let idx = spring_index(&j, &[(mailer, decl), (caller, user), (billing, other)]);
        let mut got = j.resolve(caller, "bean:mailer", &idx);
        got.sort();
        assert_eq!(got, vec![billing.to_string(), caller.to_string(), mailer.to_string()]);
    }

    /// A bean declared only in XML (`<bean id="mailer" class="...">` under `src/main/resources`) is in no Java
    /// file, so a qualifier for it finds no declaration and widens to every file. XML edits are already a full run
    /// (`src/main/resources/` is a trigger). This guards that fallback.
    #[test]
    fn a_qualifier_for_an_xml_only_bean_widens_to_every_file() {
        let j = jvm();
        let user = "package p;\nclass Caller {\n  @Qualifier(\"mailer\") Object m;\n}\n";
        let other = "package p;\nclass Other {}\n";
        let (caller, other_path) = ("src/main/java/p/Caller.java", "src/main/java/p/Other.java");
        let idx = spring_index(&j, &[(caller, user), (other_path, other)]);
        let mut got = j.resolve(caller, "qual:mailer", &idx);
        got.sort();
        assert_eq!(got, vec![caller.to_string(), other_path.to_string()]);
        // A commented-out declaration is not a declaration: it must not stop the widening above.
        let commented = "package p;\n// @Service(\"mailer\")\n/* @Service(\"billing\") */\npublic class Mailer {}\n";
        let commented_path = "src/main/java/p/Mailer.java";
        let provides = j.extract(commented_path, commented).provides;
        assert!(!provides.contains(&"bean:mailer".to_string()), "{provides:?}");
        assert!(!provides.contains(&"bean:billing".to_string()), "{provides:?}");
        let idx = spring_index(&j, &[(caller, user), (commented_path, commented), (other_path, other)]);
        let mut got = j.resolve(caller, "qual:mailer", &idx);
        got.sort();
        assert_eq!(got, vec![caller.to_string(), commented_path.to_string(), other_path.to_string()]);
        // Kotlin raw strings process no escapes, so a `\"` before the closing delimiter does not hide it:
        // the commented-out declaration on the next line is still a comment (CodeRabbit 4846532019).
        let raw = "package p\n\nval path = \"\"\"C:\\\"\"\"\n// @Service(\"mailer\")\nclass Mailer\n";
        let raw_path = "src/main/kotlin/p/Mailer.kt";
        let provides = j.extract(raw_path, raw).provides;
        assert!(!provides.contains(&"bean:mailer".to_string()), "a comment after a Kotlin raw string declared a bean: {provides:?}");
    }

    /// A Kotlin string template may contain a string holding a comment marker: `"${"/*"}"` must not end
    /// the outer string early and blank real code below it as a block comment (CodeRabbit 4846532032).
    #[test]
    fn a_kotlin_template_string_with_a_comment_marker_keeps_the_qualifier_below() {
        let j = jvm();
        let user = "package p\n\nval label = \"${\"/*\"}\"\n\nclass Caller {\n  @Autowired @Qualifier(\"mailer\") lateinit var sender: Sender\n}\n";
        let caller = "src/main/kotlin/p/Caller.kt";
        let imports = j.extract(caller, user).imports;
        assert!(imports.contains(&"qual:mailer".to_string()), "the qualifier below the template was blanked: {imports:?}");
        // An ordinary string holding the same marker is a control: it behaved already.
        let plain = "package p\n\nval label = \"/*\"\n\nclass Caller {\n  @Autowired @Qualifier(\"mailer\") lateinit var sender: Sender\n}\n";
        assert!(j.extract(caller, plain).imports.contains(&"qual:mailer".to_string()));
    }

    /// A Kotlin raw string that ends with more than three quotes: the extra quotes are its contents.
    /// The scan must consume the whole closing run. Otherwise the leftover quote starts another string
    /// and the commented-out annotation below it is read as code, which declares a false bean
    /// (CodeRabbit 4847856341).
    #[test]
    fn a_kotlin_raw_string_with_a_trailing_quote_keeps_the_comment_below() {
        let j = jvm();
        let src = "package p\n\nval label = \"\"\"hello\"\"\"\"\n// @Service(\"mailer\")\nclass Fixture\n";
        let path = "src/main/kotlin/p/Fixture.kt";
        let provides = j.extract(path, src).provides;
        assert!(!provides.contains(&"bean:mailer".to_string()), "a comment after the raw string declared a bean: {provides:?}");
        // A real annotation after the same string is still read.
        let real = "package p\n\nval label = \"\"\"hello\"\"\"\"\n@Service(\"mailer\")\nclass Fixture\n";
        assert!(j.extract(path, real).provides.contains(&"bean:mailer".to_string()), "the real annotation after the raw string was lost");
    }

    /// Kotlin 2.2 multi-dollar strings: with a `$$` prefix, a single `${` is literal text. A scanner that
    /// interpolates it starts a template that runs to the end of the file, so the qualifier below is lost
    /// (CodeRabbit 4847856360).
    #[test]
    fn a_multi_dollar_kotlin_string_keeps_the_qualifier_below() {
        let j = jvm();
        let src = "package p\n\nval label = $$\"\"\"${/*\"\"\"\n\nclass Caller {\n  @Autowired @Qualifier(\"mailer\") lateinit var sender: Sender\n}\n";
        let caller = "src/main/kotlin/p/Caller.kt";
        let imports = j.extract(caller, src).imports;
        assert!(imports.contains(&"qual:mailer".to_string()), "the qualifier below a $$ string was lost: {imports:?}");
        // The `$${...}` form is still an interpolation: its comment marker is inside a nested string, so it
        // must not blank the code below either.
        let tpl = "package p\n\nval label = $$\"\"\"a $${\"/*\"} b\"\"\"\n\nclass Caller {\n  @Autowired @Qualifier(\"mailer\") lateinit var sender: Sender\n}\n";
        let imports = j.extract(caller, tpl).imports;
        assert!(imports.contains(&"qual:mailer".to_string()), "the qualifier below a multi-dollar interpolation was lost: {imports:?}");
    }

    /// In a single-line `$$"..."` string, `${` is literal text. The real qualifier after the string must still
    /// be found (CodeRabbit follow-up to 4847856360).
    #[test]
    fn a_multi_dollar_single_line_string_keeps_the_qualifier_below() {
        let j = jvm();
        let src = r#"package p

val label = $$"literal ${/*"

class Caller {
  @Autowired @Qualifier("mailer") lateinit var sender: Sender
}
"#;
        let caller = "src/main/kotlin/p/Caller.kt";
        let imports = j.extract(caller, src).imports;
        assert!(imports.contains(&"qual:mailer".to_string()), "the qualifier below a single-line $$ string was lost: {imports:?}");
    }

    /// `@Named` on a field or parameter is an injection point, not a bean declaration. Only a `@Named` on a class
    /// header declares a bean. Otherwise the file would be taken as the provider of `mailer`, and the resolver
    /// would skip the widening fallback for a bean that only XML declares.
    #[test]
    fn a_named_injection_point_does_not_declare_a_bean() {
        let j = jvm();
        let user = "package p;\nclass Caller {\n  @Inject @Named(\"mailer\") Object mailer;\n  void f(@Named(\"ledger\") Object l) {}\n}\n";
        let caller = "src/main/java/p/Caller.java";
        let provides = j.extract(caller, user).provides;
        assert!(!provides.contains(&"bean:mailer".to_string()), "{provides:?}");
        assert!(!provides.contains(&"bean:ledger".to_string()), "{provides:?}");
        let other = "package p;\nclass Other {}\n";
        let other_path = "src/main/java/p/Other.java";
        let idx = spring_index(&j, &[(caller, user), (other_path, other)]);
        let mut got = j.resolve(caller, "bean:mailer", &idx);
        got.sort();
        assert_eq!(got, vec![caller.to_string(), other_path.to_string()]);
        // A `@Named` class header still declares its bean.
        let decl = "package p;\n@Named(\"mailer\")\npublic class Mailer {}\n";
        assert!(j.extract("src/main/java/p/Mailer.java", decl).provides.contains(&"bean:mailer".to_string()));
    }

    fn maven_at(abs: &Path) -> Jvm {
        Jvm {
            root: String::new(),
            gradle: false,
            wrapper: false,
            abs: abs.to_path_buf(),
            project_dirs: Default::default(),
            files: Default::default(),
            opaque: Default::default(),
            own_agent: Default::default(),
        }
    }

    fn maven_test(abs: &Path, module: &str) {
        let dir = if module.is_empty() { abs.to_path_buf() } else { abs.join(module) };
        let t = dir.join("src/test/java/p");
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("ATest.java"), "package p;\nclass ATest { @Test void t() {} }\n").unwrap();
    }

    #[test]
    fn maven_single_module_does_not_pass_when_no_test_matches() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pom.xml"), "<project><artifactId>a</artifactId></project>").unwrap();
        maven_test(d.path(), "");
        let cmds = maven_at(d.path()).run_commands(&["src/test/java/p/ATest.java".into()], false);
        assert_eq!(cmds.len(), 1);
        assert!(!cmds[0].argv.iter().any(|a| a.contains("failIfNoSpecifiedTests")), "{:?}", cmds[0].argv);
    }

    #[test]
    fn maven_reactor_keeps_the_flag_other_modules_have_no_match() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pom.xml"), "<project><modules><module>m</module></modules></project>").unwrap();
        maven_test(d.path(), "");
        let cmds = maven_at(d.path()).run_commands(&["src/test/java/p/ATest.java".into()], false);
        assert!(cmds[0].argv.iter().any(|a| a == "-Dsurefire.failIfNoSpecifiedTests=false"));
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pom.xml"), "<project/>").unwrap();
        maven_test(d.path(), "m");
        let cmds = maven_at(d.path()).run_commands(&["m/src/test/java/p/ATest.java".into()], false);
        assert!(cmds[0].argv.iter().any(|a| a == "-am") && cmds[0].argv.iter().any(|a| a == "-Dsurefire.failIfNoSpecifiedTests=false"));
    }

    #[test]
    fn coverage_cleanup_leaves_a_users_own_jacoco_exec_alone() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pom.xml"), "<project><artifactId>a</artifactId></project>").unwrap();
        maven_test(d.path(), "");
        let user = d.path().join("target/jacoco.exec");
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        std::fs::write(&user, "users").unwrap();
        let scratch = d.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let ours = scratch.join("jacoco.exec");
        std::fs::write(&ours, "stale").unwrap();
        let j = maven_at(d.path());
        j.own_agent.set(true).unwrap();
        let run = j.coverage("src/test/java/p/ATest.java", d.path(), &scratch).unwrap();
        (run.before)();
        assert!(user.exists(), "user's exec file was deleted");
        assert!(!ours.exists(), "trimtest's own stale exec file survived");
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_effective_pom_probe_is_killed_and_counts_as_no_agent() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let fake = d.path().join("mvn");
        std::fs::write(&fake, "#!/bin/sh\nsleep 60\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = std::time::Instant::now();
        let ok = effective_pom_runs_agent(fake.to_str().unwrap(), d.path(), &d.path().join("eff.xml"), std::time::Duration::from_millis(500));
        assert!(!ok);
        assert!(t.elapsed() < std::time::Duration::from_secs(20), "probe was not bounded: {:?}", t.elapsed());
    }

    /// An abstract class carrying `@Test` is never run by the build tool, so naming it makes a vacuous pattern.
    /// With concrete subclasses present they run instead (transitively, through abstract intermediates); with none
    /// the abstract class stays named and the run stays uncertain (`maven_vacuous.rs`).
    #[test]
    fn an_abstract_test_base_runs_through_its_concrete_subclasses() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pom.xml"), "<project><modules><module>m</module></modules></project>").unwrap();
        let t = d.path().join("src/test/java/p");
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("Base.java"), "package p;\npublic abstract class Base { @Test void t() {} }\n").unwrap();
        std::fs::write(t.join("Mid.java"), "package p;\nabstract class Mid extends Base {}\n").unwrap();
        std::fs::write(t.join("LeafA.java"), "package p;\nclass LeafA extends Mid {}\n").unwrap();
        std::fs::write(t.join("LeafB.java"), "package p;\nclass LeafB extends Base {}\n").unwrap();
        std::fs::write(t.join("Lonely.java"), "package p;\npublic abstract class Lonely { @Test void t() {} }\n").unwrap();
        let j = maven_at(d.path());
        let argv = |test: &str| j.run_commands(&[test.to_string()], false).remove(0).argv.join(" ");
        let base = argv("src/test/java/p/Base.java");
        assert!(base.contains("p.LeafA") && base.contains("p.LeafB"), "{base}");
        assert!(!base.contains("p.Base") && !base.contains("p.Mid"), "the abstract classes are not named: {base}");
        // No concrete subclass anywhere: the abstract class stays named, so the run is still reported uncertain.
        assert!(argv("src/test/java/p/Lonely.java").contains("p.Lonely"));
        // A concrete test is unchanged.
        assert!(argv("src/test/java/p/LeafA.java").contains("p.LeafA"));
        // The run is verified against the subclasses' reports.
        report(d.path(), "", "TEST-p.LeafA.xml", "<testsuite name=\"p.LeafA\" tests=\"1\"/>", 0);
        let tests = vec!["src/test/java/p/Base.java".to_string(), "src/test/java/p/Lonely.java".to_string()];
        assert_eq!(j.verify_ran(&tests, started()), vec!["src/test/java/p/Lonely.java".to_string()]);
    }

    fn report(abs: &Path, module: &str, name: &str, xml: &str, age_secs: u64) {
        let dir = if module.is_empty() { abs.join("target/surefire-reports") } else { abs.join(module).join("target/surefire-reports") };
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(name);
        std::fs::write(&f, xml).unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs);
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(when).unwrap();
    }

    fn reactor(module: &str) -> (tempfile::TempDir, Jvm, String) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pom.xml"), "<project><modules><module>m</module></modules></project>").unwrap();
        maven_test(d.path(), module);
        let t = if module.is_empty() { "src/test/java/p/ATest.java".to_string() } else { format!("{module}/src/test/java/p/ATest.java") };
        let j = maven_at(d.path());
        (d, j, t)
    }

    const SUITE: &str = "<?xml version=\"1.0\"?><testsuite name=\"p.ATest\" tests=\"3\" errors=\"0\" skipped=\"0\" failures=\"0\"><testcase classname=\"p.ATest\" name=\"t\"/></testsuite>";

    fn started() -> std::time::SystemTime {
        std::time::SystemTime::now() - std::time::Duration::from_secs(60)
    }

    #[test]
    fn verify_ran_accepts_a_fresh_report_with_tests() {
        let (d, j, t) = reactor("");
        report(d.path(), "", "TEST-p.ATest.xml", SUITE, 0);
        assert!(j.verify_ran(&[t], started()).is_empty());
    }

    #[test]
    fn verify_ran_flags_a_missing_report() {
        let (_d, j, t) = reactor("");
        assert_eq!(j.verify_ran(std::slice::from_ref(&t), started()), vec![t]);
    }

    #[test]
    fn verify_ran_flags_a_stale_report() {
        let (d, j, t) = reactor("");
        report(d.path(), "", "TEST-p.ATest.xml", SUITE, 3600);
        assert_eq!(j.verify_ran(std::slice::from_ref(&t), started()), vec![t]);
    }

    #[test]
    fn verify_ran_flags_a_report_with_zero_tests() {
        let (d, j, t) = reactor("");
        report(d.path(), "", "TEST-p.ATest.xml", "<testsuite name=\"p.ATest\" tests=\"0\"/>", 0);
        assert_eq!(j.verify_ran(std::slice::from_ref(&t), started()), vec![t]);
    }

    #[test]
    fn verify_ran_finds_the_report_in_a_nested_module() {
        let (d, j, t) = reactor("m");
        report(d.path(), "m", "TEST-p.ATest.xml", SUITE, 0);
        assert!(j.verify_ran(std::slice::from_ref(&t), started()).is_empty());
        // The same report in another module does not vouch for a test that is flagged by name only there.
        let (_d2, j2, t2) = reactor("m");
        assert_eq!(j2.verify_ran(std::slice::from_ref(&t2), started()), vec![t2]);
    }

    #[test]
    fn verify_ran_accepts_a_report_for_a_nested_class_only() {
        let (d, j, t) = reactor("");
        report(d.path(), "", "TEST-p.ATest$Inner.xml", &SUITE.replace("p.ATest", "p.ATest$Inner"), 0);
        assert!(j.verify_ran(&[t], started()).is_empty());
    }

    #[test]
    fn verify_ran_counts_an_all_skipped_suite_as_ran() {
        let (d, j, t) = reactor("");
        report(d.path(), "", "TEST-p.ATest.xml", "<testsuite name=\"p.ATest\" tests=\"2\" skipped=\"2\"><testcase classname=\"p.ATest\" name=\"a\"><skipped/></testcase></testsuite>", 0);
        assert!(j.verify_ran(&[t], started()).is_empty());
    }

    #[test]
    fn verify_ran_accepts_a_suite_report_that_names_the_class_in_its_testcases() {
        // TestNG writes one `TEST-TestSuite.xml` for everything.
        let (d, j, t) = reactor("");
        report(d.path(), "", "TEST-TestSuite.xml", "<testsuite name=\"TestSuite\" tests=\"1\"><testcase classname=\"p.ATest\" name=\"t\"/></testsuite>", 0);
        assert!(j.verify_ran(&[t], started()).is_empty());
    }

    #[test]
    fn verify_ran_does_nothing_for_strict_single_module_maven() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pom.xml"), "<project/>").unwrap();
        maven_test(d.path(), "");
        let t = "src/test/java/p/ATest.java".to_string();
        assert!(maven_at(d.path()).verify_ran(std::slice::from_ref(&t), started()).is_empty());
    }

    fn any() -> String {
        trimtest_core::adapter::ANY_SPEC.to_string()
    }

    /// A subclass of a test base declares no `@Test` itself, yet it runs the inherited tests.
    #[test]
    fn a_subclass_of_a_test_base_is_a_test() {
        let j = jvm();
        let by_name = "package p;\nclass ChildTest extends AbstractServiceTest {}\n";
        assert!(j.extract("src/test/java/p/ChildTest.java", by_name).is_test);
        let kt = "package p\n\nclass ChildTest : AbstractServiceTest()\n";
        assert!(j.extract("src/test/kotlin/p/ChildTest.kt", kt).is_test);
        // Resolved through the repository: the base has an unremarkable name.
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("src/test/java/p");
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("Base.java"), "package p;\nabstract class Base { @Test void t() {} }\n").unwrap();
        std::fs::write(t.join("Mid.java"), "package p;\nabstract class Mid extends Base {}\n").unwrap();
        let src = "package p;\nclass Leaf extends Mid {}\n";
        std::fs::write(t.join("Leaf.java"), src).unwrap();
        let j = maven_at(d.path());
        assert!(j.extract("src/test/java/p/Leaf.java", src).is_test);
        // A helper that extends nothing test-like is no test.
        assert!(!j.extract("src/test/java/p/Helper.java", "package p;\nclass Helper extends Other {}\n").is_test);
    }

    #[test]
    fn a_test_template_and_an_interface_default_are_tests() {
        let j = jvm();
        let tpl = "package p;\nclass ATest {\n  @TestTemplate void t() {}\n}\n";
        assert!(j.extract("src/test/java/p/ATest.java", tpl).is_test);
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("src/test/java/p");
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("Contract.java"), "package p;\ninterface Contract { @Test default void t() {} }\n").unwrap();
        let imp = "package p;\nclass Impl implements Contract {}\n";
        assert!(maven_at(d.path()).extract("src/test/java/p/Impl.java", imp).is_test);
    }

    #[test]
    fn a_context_test_annotation_depends_on_every_file() {
        let j = jvm();
        for ann in [
            "@SpringJUnitConfig(Cfg.class)",
            "@SpringJUnitWebConfig",
            "@ContextConfiguration(classes = Cfg.class)",
            "@ExtendWith(SpringExtension.class)",
            "@RunWith(SpringRunner.class)",
            "@QuarkusTest",
            "@QuarkusIntegrationTest",
            "@MicronautTest",
            "@EnableWeld",
            "@HiltAndroidTest",
            "@UninstallModules(M.class)",
        ] {
            let src = format!("package p;\n{ann}\nclass ATest {{\n  @Test void t() {{}}\n}}\n");
            assert!(j.extract("src/test/java/p/ATest.java", &src).imports.contains(&any()), "{ann}");
        }
        let dagger = "package p;\nclass ATest {\n  @Test void t() { DaggerAppComponent.create(); }\n}\n";
        assert!(j.extract("src/test/java/p/ATest.java", dagger).imports.contains(&any()));
    }

    #[test]
    fn a_gradle_run_cleans_the_test_task_so_it_cannot_pass_up_to_date() {
        let d = tempfile::tempdir().unwrap();
        maven_test(d.path(), "m");
        let mut j = maven_at(d.path());
        j.gradle = true;
        let cmds = j.run_commands(&["m/src/test/java/p/ATest.java".into()], false);
        let a = &cmds[0].argv;
        let clean = a.iter().position(|x| x == ":m:cleanTest").unwrap_or_else(|| panic!("{a:?}"));
        let test = a.iter().position(|x| x == ":m:test").unwrap();
        assert!(clean < test, "{a:?}");
    }

    fn gradle_results(abs: &Path, name: &str, xml: &str) {
        let dir = abs.join("build/test-results/test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), xml).unwrap();
    }

    #[test]
    fn verify_ran_checks_gradle_test_results() {
        let d = tempfile::tempdir().unwrap();
        maven_test(d.path(), "");
        let mut j = maven_at(d.path());
        j.gradle = true;
        let t = "src/test/java/p/ATest.java".to_string();
        assert_eq!(j.verify_ran(std::slice::from_ref(&t), started()), vec![t.clone()], "no results at all");
        gradle_results(d.path(), "TEST-p.ATest.xml", SUITE);
        assert!(j.verify_ran(&[t], started()).is_empty());
    }

    #[test]
    fn a_missing_jacoco_report_is_incomplete_coverage_not_an_abort() {
        let d = tempfile::tempdir().unwrap();
        maven_test(d.path(), "");
        let mut j = maven_at(d.path());
        j.gradle = true;
        let scratch = d.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let run = j.coverage("src/test/java/p/ATest.java", d.path(), &scratch).unwrap();
        let e = (run.parse)().err().expect("no report");
        assert!(e.is::<crate::IncompleteCoverage>(), "{e:#}");
    }

    fn gradle_with_report(src_path: &str, xml: &str) -> (tempfile::TempDir, Covered) {
        let d = tempfile::tempdir().unwrap();
        maven_test(d.path(), "");
        let f = d.path().join(src_path);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "package com.x;\nclass Bar {}\n").unwrap();
        let rep = d.path().join("build/reports/jacoco/test");
        std::fs::create_dir_all(&rep).unwrap();
        std::fs::write(rep.join("jacocoTestReport.xml"), xml).unwrap();
        let mut j = maven_at(d.path());
        j.gradle = true;
        let scratch = d.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let run = j.coverage("src/test/java/p/ATest.java", d.path(), &scratch).unwrap();
        let cov = (run.parse)().unwrap();
        (d, cov)
    }

    const REPORT: &str = r#"<report name="r"><package name="com/x"><sourcefile name="Bar.java"><line nr="2" mi="0" ci="1"/></sourcefile></package></report>"#;

    #[test]
    fn a_source_file_outside_its_package_directory_is_unmapped() {
        let (_d, cov) = gradle_with_report("src/main/java/elsewhere/Bar.java", REPORT);
        assert!(cov.unmapped, "executed code of a file coverage could not place must widen");
        let (_d, cov) = gradle_with_report("src/main/java/com/x/Bar.java", REPORT);
        assert!(!cov.unmapped);
        assert!(cov.files.contains("src/main/java/com/x/Bar.java"));
    }

    #[test]
    fn inline_and_mock_forms_make_a_file_opaque() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, s: &str| {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, s).unwrap();
        };
        w("src/main/kotlin/p/A.kt", "package p\ninline infix fun Int.f(x: Int) = x\n");
        w("src/main/kotlin/p/B.kt", "package p\nclass B { fun g() = 1 }\n");
        w("src/main/kotlin/p/C.kt", "package p\nclass C { fun g() = 1 }\n");
        w("src/main/java/p/D.java", "package p;\npublic class D { void g() {} }\n");
        w("src/main/java/p/E.java", "package p;\npublic class E { void g() {} }\n");
        w("src/main/java/p/F.java", "package p;\npublic class F { void g() {} }\n");
        w("src/test/kotlin/p/T.kt", "package p\nclass T {\n  @MockK\n  lateinit var b: B\n  val c = mockk<C>()\n}\n");
        w("src/test/java/p/U.java", "package p;\nclass U {\n  @Mock\n  private D d;\n  Object e = mock(p.E.class);\n  Object f = Mockito.mockStatic(F.class);\n}\n");
        let j = maven_at(d.path());
        let files = j.repo_files(d.path());
        let opaque = j.opaque_files(d.path(), &files);
        for f in ["A.kt", "B.kt", "C.kt"] {
            assert!(opaque.contains(&format!("src/main/kotlin/p/{f}")), "{f}: {opaque:?}");
        }
        for f in ["D.java", "E.java", "F.java"] {
            assert!(opaque.contains(&format!("src/main/java/p/{f}")), "{f}: {opaque:?}");
        }
    }

    #[test]
    fn kotlin_top_level_declarations_are_found_after_annotations_and_through_the_facade_class() {
        let j = jvm();
        let same_line = "package p\n\n@Suppress(\"x\") fun helper() = 1\n";
        assert!(j.extract("src/main/kotlin/p/Util.kt", same_line).provides.contains(&"kt-top:p".to_string()));
        let plain = "package p\n\nfun helper() = 1\n";
        let e = j.extract("src/main/kotlin/p/Util.kt", plain);
        assert!(e.provides.contains(&"fq:p.UtilKt".to_string()), "{:?}", e.provides);
        let named = "@file:JvmName(\"Tools\")\npackage p\n\nfun helper() = 1\n";
        assert!(j.extract("src/main/kotlin/p/Util.kt", named).provides.contains(&"fq:p.Tools".to_string()));
    }

    #[test]
    fn a_kotlin_backtick_name_and_a_nested_template_string_are_fingerprinted_whole() {
        let j = jvm();
        let fp = |s: &str| j.fingerprint("src/main/kotlin/p/A.kt", s);
        assert_ne!(fp("fun `a // b`() = 1\n"), fp("fun `a // c`() = 1\n"));
        assert_ne!(fp("val s = \"${f(\"//\")} x\"; val y = 1\n"), fp("val s = \"${f(\"//\")} x\"; val y = 2\n"));
        assert_eq!(fp("val s = \"${f(\"//\")} x\" // c\n"), fp("val s = \"${f(\"//\")} x\"\n"));
    }

    #[test]
    fn android_and_multiplatform_modules_are_unrunnable_by_task_name() {
        let d = tempfile::tempdir().unwrap();
        maven_test(d.path(), "droid");
        std::fs::write(d.path().join("droid/build.gradle.kts"), "plugins { id(\"com.android.library\") }\n").unwrap();
        maven_test(d.path(), "plain");
        std::fs::write(d.path().join("plain/build.gradle.kts"), "plugins { java }\n").unwrap();
        let mut j = maven_at(d.path());
        j.gradle = true;
        let (a, p) = ("droid/src/test/java/p/ATest.java".to_string(), "plain/src/test/java/p/ATest.java".to_string());
        assert_eq!(j.unrunnable(&[a.clone(), p]), vec![a]);
        let k = d.path().join("kmp/src/commonTest/kotlin/p");
        std::fs::create_dir_all(&k).unwrap();
        std::fs::write(k.join("KTest.kt"), "package p\nclass KTest { @Test fun t() {} }\n").unwrap();
        std::fs::write(d.path().join("kmp/build.gradle.kts"), "plugins { kotlin(\"multiplatform\") }\n").unwrap();
        let t = "kmp/src/commonTest/kotlin/p/KTest.kt".to_string();
        assert_eq!(j.unrunnable(std::slice::from_ref(&t)), vec![t]);
    }
}
