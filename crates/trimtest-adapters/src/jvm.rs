use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use trimtest_core::adapter::{strip_root, under_root};
use trimtest_core::{Adapter, Command, Covered, CoverageRun, EnvVars, Extracted, Index};

pub struct Jvm {
    pub root: String,
    pub gradle: bool,
    pub wrapper: bool,
    /// Lazily built: every Java/Kotlin source file (repo-relative).
    pub files: OnceLock<Arc<Vec<String>>>,
    /// Lazily built: files whose use JaCoCo line coverage cannot prove.
    pub opaque: OnceLock<Arc<BTreeSet<String>>>,
}

const JACOCO_VERSION: &str = "0.8.12";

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

fn remove_exec_files(dir: &Path, depth: usize) {
    if depth > 7 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if matches!(name.as_str(), ".git" | "node_modules" | "src" | ".gradle") {
                continue;
            }
            remove_exec_files(&p, depth + 1);
        } else if name.ends_with(".exec") && p.to_string_lossy().contains("jacoco") {
            let _ = std::fs::remove_file(&p);
        }
    }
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
                let walker = ignore::WalkBuilder::new(abs_root)
                    .hidden(false)
                    .require_git(false)
                    .filter_entry(|e| !(e.file_type().map(|t| t.is_dir()).unwrap_or(false) && trimtest_core::select::SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref())))
                    .build();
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
                let re = regex::Regex::new(r"\bconst\s+val\b|\binline\s+(?:fun|class|val)\b|\bstatic\s+final\b|\btypealias\b").unwrap();
                let set = files
                    .iter()
                    .filter(|f| test_path_re().is_match(f) || std::fs::read_to_string(abs_root.join(f)).map(|t| re.is_match(&t)).unwrap_or(false))
                    .cloned()
                    .collect();
                Arc::new(set)
            })
            .clone()
    }

    /// (module dir relative to the project root, fully qualified class) for a test path.
    fn class_of(&self, rel: &str) -> Option<(String, String)> {
        let rel = strip_root(&self.root, rel);
        let m = test_path_re().find(rel)?;
        let module = rel[..m.start()].trim_end_matches('/').to_string();
        let after = &rel[m.end()..];
        let (_, path) = after.split_once('/')?; // skip java|kotlin
        let fq = path.rsplit_once('.')?.0.replace('/', ".");
        Some((module, fq))
    }
}

impl Adapter for Jvm {
    fn name(&self) -> String {
        let n = if self.gradle { "gradle" } else { "maven" };
        if self.root.is_empty() { n.into() } else { format!("{n}@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        matches!(ext(rel), "java" | "kt") && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_lines(src, &|l| l.starts_with("//") || l.starts_with("/*") || l.starts_with('*'))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static PKG: OnceLock<Regex> = OnceLock::new();
        static IMP: OnceLock<Regex> = OnceLock::new();
        static TYPE: OnceLock<Regex> = OnceLock::new();
        static TOK: OnceLock<Regex> = OnceLock::new();
        static TEST: OnceLock<Regex> = OnceLock::new();
        let pkg = PKG.get_or_init(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
        let imp = IMP.get_or_init(|| Regex::new(r"(?m)^\s*import\s+(?:static\s+)?([\w.]+(?:\.\*)?)").unwrap());
        let ty = TYPE.get_or_init(|| Regex::new(r"\b(?:class|interface|enum|object|record)\s+([A-Z]\w*)").unwrap());
        let tok = TOK.get_or_init(|| Regex::new(r"\b[A-Z][A-Za-z0-9_]*\b").unwrap());
        let test = TEST.get_or_init(|| Regex::new(r"@(?:\w+\.)*(?:Test|ParameterizedTest|RepeatedTest|TestFactory)\b|extends\s+TestCase").unwrap());
        let package = pkg.captures(src).map(|c| c[1].to_string()).unwrap_or_default();
        let mut provides = vec![format!("pkg:{package}")];
        // Kotlin top-level functions/properties are visible to the whole package without an import
        // and without naming a class, so name matching cannot find their users. Treat them as
        // package-wide: every Kotlin file in the package depends on files that declare them.
        let is_kt = rel.ends_with(".kt");
        if is_kt {
            static TOP: OnceLock<Regex> = OnceLock::new();
            let top = TOP.get_or_init(|| Regex::new(r"(?m)^(?:(?:public|internal|private|inline|suspend|const|tailrec|operator|infix|lateinit|external|actual|expect)\s+)*(?:fun|val|var|typealias)\b").unwrap());
            if top.is_match(src) {
                provides.push(format!("kt-top:{package}"));
            }
        }
        let mut types: BTreeSet<String> = ty.captures_iter(src).map(|c| c[1].to_string()).collect();
        types.insert(stem(rel).to_string());
        for t in &types {
            provides.push(format!("fq:{}", if package.is_empty() { t.clone() } else { format!("{package}.{t}") }));
        }
        let mut imports: Vec<String> = imp.captures_iter(src).map(|c| format!("imp:{}", &c[1])).collect();
        let names: BTreeSet<&str> = tok.find_iter(src).map(|m| m.as_str()).filter(|n| !types.contains(*n)).collect();
        if !names.is_empty() {
            imports.push(format!("refs:{}:{}", package, names.into_iter().collect::<Vec<_>>().join(",")));
        }
        if is_kt {
            imports.push(format!("kt-top:{package}"));
        }
        imports.sort();
        imports.dedup();
        let is_test = test_path_re().is_match(rel) && test.is_match(src);
        Extracted { imports, provides, is_test }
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
        ["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts", "gradle.properties", "*.versions.toml", "gradle-wrapper.properties", "*.gradle", "*.gradle.kts"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let tool = if self.gradle { if self.wrapper { "./gradlew" } else { "gradle" } } else if self.wrapper { "./mvnw" } else { "mvn" };
        let c = |argv: Vec<String>| Command { cwd: self.root.clone(), argv };
        if all {
            return vec![c(vec![tool.into(), "test".into()])];
        }
        let mut by_module: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in tests {
            if let Some((m, fq)) = self.class_of(t) {
                by_module.entry(m).or_default().push(fq);
            }
        }
        let mut cmds = Vec::new();
        for (module, classes) in by_module {
            let mut argv: Vec<String> = vec![tool.into()];
            if self.gradle {
                let task = if module.is_empty() { "test".to_string() } else { format!(":{}:test", module.replace('/', ":")) };
                argv.push(task);
                for cl in classes {
                    argv.push("--tests".into());
                    argv.push(cl);
                }
            } else {
                argv.push("test".into());
                if !module.is_empty() {
                    argv.extend(["-pl".into(), module.clone()]);
                }
                argv.push(format!("-Dtest={}", classes.join(",")));
                argv.push("-Dsurefire.failIfNoSpecifiedTests=false".into());
            }
            cmds.push(c(argv));
        }
        cmds
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\bProcessBuilder\b|Runtime\.getRuntime\(\)\.exec|\bProcessHandle\b").unwrap()).is_match(src)
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let (module, fq) = self.class_of(test)?;
        let tool = if self.gradle { if self.wrapper { "./gradlew" } else { "gradle" } } else if self.wrapper { "./mvnw" } else { "mvn" };
        let proj_abs = abs_root.join(&self.root);
        let mut cmds: Vec<Vec<String>> = Vec::new();
        // Where reports land: Gradle writes one per module (the init script makes each cover every
        // module); Maven writes one per module and each only covers that module's classes.
        let report_glob: &str;
        if self.gradle {
            let init = scratch.join("jacoco.init.gradle");
            std::fs::write(&init, INIT_SCRIPT).ok()?;
            let p = if module.is_empty() { String::new() } else { format!(":{}:", module.replace('/', ":")) };
            cmds.push(vec![tool.to_string(), "-I".into(), init.display().to_string(), "--console=plain".into(), format!("{p}cleanTest"), format!("{p}test"), "--tests".into(), fq, format!("{p}jacocoTestReport")]);
            report_glob = "build/reports/jacoco/test/jacocoTestReport.xml";
        } else {
            // One shared exec file for the whole reactor, then a report per module: a test in one
            // module routinely executes code from the modules it depends on.
            let exec = scratch.join("jacoco.exec");
            let goal = |g: &str| format!("org.jacoco:jacoco-maven-plugin:{JACOCO_VERSION}:{g}");
            let mut scope: Vec<String> = Vec::new();
            if !module.is_empty() {
                scope.extend(["-pl".to_string(), module.clone(), "-am".to_string()]);
            }
            let mut run = vec![tool.to_string(), goal("prepare-agent"), "test".into(), format!("-Dtest={fq}"), "-Dsurefire.failIfNoSpecifiedTests=false".into(), format!("-Djacoco.destFile={}", exec.display())];
            run.extend(scope.clone());
            let mut report = vec![tool.to_string(), goal("report"), format!("-Djacoco.dataFile={}", exec.display())];
            report.extend(scope);
            cmds.push(run);
            cmds.push(report);
            report_glob = "target/site/jacoco/jacoco.xml";
        }
        let steps: Vec<(Command, EnvVars)> = cmds.into_iter().map(|argv| (Command { cwd: self.root.clone(), argv }, vec![])).collect();
        let files = self.repo_files(abs_root);
        let opaque_static = self.opaque_files(abs_root, &files);
        let (proj, glob) = (proj_abs.clone(), report_glob.to_string());
        Some(CoverageRun {
            before: Box::new({
                let (proj, glob) = (proj.clone(), glob.clone());
                move || {
                    remove_exec_files(&proj, 0);
                    for r in find_reports(&proj, &glob) {
                        let _ = std::fs::remove_file(r);
                    }
                }
            }),
            steps,
            parse: Box::new(move || {
                let reports = find_reports(&proj, &glob);
                if reports.is_empty() {
                    anyhow::bail!("no JaCoCo report ({glob}) under {}; is the java plugin applied?", proj.display());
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
