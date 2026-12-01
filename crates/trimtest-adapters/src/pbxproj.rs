//! Reader for Xcode's `project.pbxproj` (an OpenStep property list) and the facts trimtest needs from it:
//! targets, which files belong to each, how targets depend on each other, and which targets are tests.
use std::collections::{BTreeMap, BTreeSet};

/// A property-list value.
#[derive(Clone, Debug, PartialEq)]
pub enum V {
    S(String),
    A(Vec<V>),
    D(BTreeMap<String, V>),
}

impl V {
    pub fn s(&self) -> Option<&str> {
        match self {
            V::S(s) => Some(s),
            _ => None,
        }
    }
    pub fn a(&self) -> &[V] {
        match self {
            V::A(a) => a,
            _ => &[],
        }
    }
    pub fn get(&self, k: &str) -> Option<&V> {
        match self {
            V::D(d) => d.get(k),
            _ => None,
        }
    }
    pub fn str_of(&self, k: &str) -> Option<&str> {
        self.get(k).and_then(V::s)
    }
    /// The strings of an array value (ids in a list).
    pub fn strs(&self, k: &str) -> Vec<&str> {
        self.get(k).map(|v| v.a().iter().filter_map(V::s).collect()).unwrap_or_default()
    }
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

impl P<'_> {
    fn skip(&mut self) {
        loop {
            while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.b[self.i.min(self.b.len())..].starts_with(b"/*") {
                match self.b[self.i + 2..].windows(2).position(|w| w == b"*/") {
                    Some(e) => self.i += e + 4,
                    None => self.i = self.b.len(),
                }
            } else if self.b[self.i.min(self.b.len())..].starts_with(b"//") {
                while self.i < self.b.len() && self.b[self.i] != b'\n' {
                    self.i += 1;
                }
            } else {
                return;
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        self.skip();
        let c = *self.b.get(self.i)?;
        if c == b'"' {
            self.i += 1;
            let mut out: Vec<u8> = Vec::new();
            while let Some(&c) = self.b.get(self.i) {
                self.i += 1;
                match c {
                    b'"' => return Some(String::from_utf8_lossy(&out).into_owned()),
                    b'\\' => {
                        let e = *self.b.get(self.i)?;
                        self.i += 1;
                        out.push(match e {
                            b'n' => b'\n',
                            b't' => b'\t',
                            other => other,
                        });
                    }
                    other => out.push(other),
                }
            }
            return None;
        }
        let start = self.i;
        while self.i < self.b.len() && !matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n' | b';' | b',' | b'=' | b'(' | b')' | b'{' | b'}' | b'"') {
            // A comment starts a new token: `abc /* x */` and `abc/* x */` are the same value.
            if self.b[self.i..].starts_with(b"/*") {
                break;
            }
            self.i += 1;
        }
        (self.i > start).then(|| String::from_utf8_lossy(&self.b[start..self.i]).into_owned())
    }

    fn value(&mut self) -> Option<V> {
        self.skip();
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let out = match *self.b.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut d = BTreeMap::new();
                loop {
                    self.skip();
                    match *self.b.get(self.i)? {
                        b'}' => {
                            self.i += 1;
                            break;
                        }
                        b';' => self.i += 1,
                        _ => {
                            let k = self.string()?;
                            self.skip();
                            if *self.b.get(self.i)? != b'=' {
                                return None;
                            }
                            self.i += 1;
                            d.insert(k, self.value()?);
                        }
                    }
                }
                V::D(d)
            }
            b'(' => {
                self.i += 1;
                let mut a = Vec::new();
                loop {
                    self.skip();
                    match *self.b.get(self.i)? {
                        b')' => {
                            self.i += 1;
                            break;
                        }
                        b',' => self.i += 1,
                        _ => a.push(self.value()?),
                    }
                }
                V::A(a)
            }
            _ => V::S(self.string()?),
        };
        self.depth -= 1;
        Some(out)
    }
}

/// Parse a property list. `None` when the text is not one (or is nested absurdly deep).
pub fn parse(text: &str) -> Option<V> {
    let mut p = P { b: text.as_bytes(), i: 0, depth: 0 };
    let v = p.value()?;
    Some(v)
}

/// One target of the project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub name: String,
    /// Swift module name: `PRODUCT_MODULE_NAME`, else the product name, else the target name (non-identifier characters become `_`).
    pub module: String,
    pub unit_test: bool,
    pub ui_test: bool,
    /// Names of the targets this one is built after (`dependencies`), plus the app that hosts a test bundle (`TEST_HOST`,
    /// `BUNDLE_LOADER`, `TEST_TARGET_NAME`) and targets whose product it links.
    pub deps: BTreeSet<String>,
    /// Repo-relative files named by the target's build phases. A directory (an asset catalog, a `.bundle`) holds every file below it.
    pub files: BTreeSet<String>,
    /// Folders Xcode keeps in sync with the target (Xcode 16 "folder" groups): directory, and the paths below it that are *not* members.
    pub folders: Vec<(String, BTreeSet<String>)>,
    /// `macosx`, `iphoneos`, `appletvos`, `watchos`, `xros`.
    pub sdk: String,
}

/// The parts of a project trimtest uses.
#[derive(Clone, Debug, Default)]
pub struct Project {
    pub targets: Vec<Target>,
    /// Repo-relative directories of local Swift packages the project depends on.
    pub local_packages: Vec<String>,
}

/// Join and normalise `a/b` and `../c` without touching the filesystem.
fn join_norm(base: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn identifier(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    s
}

/// `$(TARGET_NAME)`, `$(PRODUCT_NAME)` and `${...}` spellings inside a build setting value.
fn expand(v: &str, name: &str, product: &str) -> String {
    ["$(TARGET_NAME)", "${TARGET_NAME}", "$(PRODUCT_NAME)", "${PRODUCT_NAME}", "$(PRODUCT_NAME:identifier)", "$(PRODUCT_NAME:c99extidentifier)", "$(TARGET_NAME:identifier)"]
        .iter()
        .fold(v.to_string(), |acc, k| acc.replace(k, if k.contains("PRODUCT") { product } else { name }))
}

/// Read the project description in `project.pbxproj`. `dir` is the repo-relative directory that holds the `.xcodeproj` bundle.
pub fn read(text: &str, dir: &str) -> Option<Project> {
    let root = parse(text)?;
    let objects = root.get("objects")?;
    let obj = |id: &str| objects.get(id);
    let class = |id: &str| obj(id).and_then(|o| o.str_of("isa")).unwrap_or("");

    // Parent of every group child, to rebuild a file's path from the groups above it.
    let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
    if let V::D(all) = objects {
        for (id, o) in all {
            if matches!(o.str_of("isa"), Some("PBXGroup" | "PBXVariantGroup" | "XCVersionGroup")) {
                for c in o.strs("children") {
                    parent.insert(c, id);
                }
            }
        }
    }
    let project_obj = root.str_of("rootObject").and_then(obj);
    let project_dir = join_norm(dir, project_obj.and_then(|p| p.str_of("projectDirPath")).unwrap_or(""));
    let source_root = |s: &str| if s.is_empty() { project_dir.clone() } else { join_norm(&project_dir, s) };

    // Directory (repo-relative) a node's path is relative to, when it uses `<group>`.
    fn node_path(id: &str, objects: &V, parent: &BTreeMap<&str, &str>, project_dir: &str, depth: usize) -> Option<String> {
        if depth > 64 {
            return None;
        }
        let o = objects.get(id)?;
        let path = o.str_of("path").unwrap_or("");
        match o.str_of("sourceTree").unwrap_or("<group>") {
            "SOURCE_ROOT" => Some(join_norm(project_dir, path)),
            "<group>" => {
                let base = match parent.get(id) {
                    Some(p) => node_path(p, objects, parent, project_dir, depth + 1)?,
                    // The main group lives at the project directory.
                    None => project_dir.to_string(),
                };
                Some(join_norm(&base, path))
            }
            // Absolute, product or SDK-relative references name files outside the repository.
            _ => None,
        }
    }
    let path_of = |id: &str| node_path(id, objects, &parent, &project_dir, 0);
    let _ = source_root;

    // Build settings of a target, every configuration at once (a value set in any of them counts).
    let settings = |target: &V, key: &str| -> Vec<String> {
        let mut out = Vec::new();
        if let Some(list) = target.str_of("buildConfigurationList").and_then(obj) {
            for c in list.strs("buildConfigurations") {
                if let Some(v) = obj(c).and_then(|c| c.get("buildSettings")).and_then(|s| s.get(key)) {
                    match v {
                        V::S(s) => out.push(s.clone()),
                        V::A(a) => out.extend(a.iter().filter_map(V::s).map(String::from)),
                        V::D(_) => {}
                    }
                }
            }
        }
        out
    };

    let ids: Vec<&str> = match objects {
        V::D(all) => all.keys().map(String::as_str).collect(),
        _ => vec![],
    };
    let targets_ids: Vec<&str> = ids.iter().copied().filter(|id| class(id) == "PBXNativeTarget").collect();
    // Product file name of each target (`App.app`) -> target name, for TEST_HOST and linked products.
    let mut by_product: BTreeMap<String, String> = BTreeMap::new();
    let mut by_id: BTreeMap<&str, String> = BTreeMap::new();
    for id in &targets_ids {
        let t = obj(id)?;
        let name = t.str_of("name")?.to_string();
        by_id.insert(id, name.clone());
        if let Some(p) = t.str_of("productReference").and_then(obj).and_then(|r| r.str_of("path")) {
            by_product.insert(p.rsplit('/').next().unwrap_or(p).to_string(), name.clone());
        }
    }
    let target_named = |n: &str| by_id.values().any(|x| x == n);

    let mut targets = Vec::new();
    for id in &targets_ids {
        let t = obj(id)?;
        let name = t.str_of("name")?.to_string();
        let product_type = t.str_of("productType").unwrap_or("");
        let product = settings(t, "PRODUCT_NAME").into_iter().next().map(|p| expand(&p, &name, &name)).unwrap_or_else(|| t.str_of("productName").unwrap_or(&name).to_string());
        let module = settings(t, "PRODUCT_MODULE_NAME").into_iter().next().map(|m| expand(&m, &name, &product)).unwrap_or_else(|| product.clone());
        let mut tgt = Target {
            module: identifier(&module),
            unit_test: product_type.contains("bundle.unit-test"),
            ui_test: product_type.contains("bundle.ui-testing"),
            sdk: settings(t, "SDKROOT").into_iter().find(|s| s != "auto").unwrap_or_else(|| {
                settings(t, "SUPPORTED_PLATFORMS").first().and_then(|p| p.split_whitespace().next().map(|p| p.trim_end_matches("simulator").to_string())).unwrap_or_else(|| "macosx".into())
            }),
            name,
            ..Default::default()
        };
        if tgt.sdk.is_empty() {
            tgt.sdk = "macosx".into();
        }
        // Declared dependencies.
        for d in t.strs("dependencies") {
            if let Some(dep) = obj(d) {
                if let Some(n) = dep.str_of("target").and_then(|t| by_id.get(t)) {
                    tgt.deps.insert(n.clone());
                } else if let Some(n) = dep.str_of("name") {
                    tgt.deps.insert(n.to_string());
                }
            }
        }
        // The host app of a test bundle, and the app a UI test drives.
        for key in ["TEST_HOST", "BUNDLE_LOADER"] {
            for v in settings(t, key) {
                // `$(BUILT_PRODUCTS_DIR)/App.app/Contents/MacOS/App`: the `.app` / `.xctest` component names the product.
                if let Some(n) = v.split('/').find(|c| c.ends_with(".app")).and_then(|c| by_product.get(c)) {
                    tgt.deps.insert(n.clone());
                } else if let Some(n) = v.split('/').find_map(|c| c.strip_suffix(".app")).filter(|n| target_named(n)) {
                    tgt.deps.insert(n.to_string());
                }
            }
        }
        for v in settings(t, "TEST_TARGET_NAME") {
            tgt.deps.insert(v);
        }
        // Build phases: sources, resources, headers and linked products.
        for ph in t.strs("buildPhases") {
            let Some(phase) = obj(ph) else { continue };
            for bf in phase.strs("files") {
                let Some(bf) = obj(bf) else { continue };
                if let Some(fr) = bf.str_of("fileRef") {
                    // A product of another target (a framework) is a dependency, not a source.
                    if let Some(p) = obj(fr).and_then(|r| r.str_of("path")).and_then(|p| by_product.get(p.rsplit('/').next().unwrap_or(p))) {
                        tgt.deps.insert(p.clone());
                    }
                    if let Some(p) = path_of(fr) {
                        tgt.files.insert(p);
                        // A localized resource (`Localizable.strings` in a variant group) is several files.
                        if class(fr) != "PBXFileReference" {
                            if let Some(g) = obj(fr) {
                                for c in g.strs("children") {
                                    tgt.files.extend(path_of(c));
                                }
                            }
                        }
                    }
                }
            }
        }
        // Xcode 16 synchronised folders: every file below is a member unless this target's exception list names it.
        for g in t.strs("fileSystemSynchronizedGroups") {
            let Some(group) = obj(g) else { continue };
            let Some(gdir) = path_of(g) else { continue };
            let mut except = BTreeSet::new();
            for ex in group.strs("exceptions") {
                let Some(ex) = obj(ex) else { continue };
                if ex.str_of("target") == Some(id) {
                    except.extend(ex.strs("membershipExceptions").into_iter().map(|p| join_norm(&gdir, p)));
                }
            }
            tgt.folders.push((gdir, except));
        }
        targets.push(tgt);
    }
    let mut local_packages = Vec::new();
    for id in &ids {
        if class(id) == "XCLocalSwiftPackageReference" {
            if let Some(p) = obj(id).and_then(|o| o.str_of("relativePath")) {
                local_packages.push(join_norm(&project_dir, p));
            }
        }
    }
    local_packages.sort();
    local_packages.dedup();
    Some(Project { targets, local_packages })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plist_syntax() {
        let v = parse("// !$*UTF8*$!\n{ a = b; /* c */ d = (x, \"y z\", ); e = { f = \"q\\\"r\"; }; g = A/B.c; }").unwrap();
        assert_eq!(v.str_of("a"), Some("b"));
        assert_eq!(v.strs("d"), vec!["x", "y z"]);
        assert_eq!(v.get("e").unwrap().str_of("f"), Some("q\"r"));
        assert_eq!(v.str_of("g"), Some("A/B.c"));
        assert!(parse("{ a = ").is_none(), "truncated input is refused, not guessed");
        assert!(parse(&"(".repeat(500)).is_none(), "deep nesting is refused");
    }

    #[test]
    fn reads_a_project_written_by_xcode_tooling() {
        // Generated by XcodeGen for a macOS app and a unit-test bundle hosted by it.
        let p = read(include_str!("testdata/demo.pbxproj"), "").unwrap();
        let t = |n: &str| p.targets.iter().find(|t| t.name == n).unwrap().clone();
        let (app, tests) = (t("Demo"), t("DemoTests"));
        assert!(!app.unit_test && tests.unit_test && !tests.ui_test);
        assert_eq!(app.sdk, "macosx");
        assert_eq!(app.module, "Demo");
        assert!(app.files.contains("App/Calc.swift") && app.files.contains("App/main.swift"), "{:?}", app.files);
        assert_eq!(tests.files.iter().map(String::as_str).collect::<Vec<_>>(), vec!["Tests/CalcTests.swift", "Tests/MoreTests.swift"]);
        assert!(tests.deps.contains("Demo"), "declared dependency and TEST_HOST both name the app: {:?}", tests.deps);
        // The same project below a directory keeps every path under it.
        let nested = read(include_str!("testdata/demo.pbxproj"), "mobile/ios").unwrap();
        assert!(nested.targets.iter().any(|t| t.files.contains("mobile/ios/App/Calc.swift")));
    }

    #[test]
    fn synchronized_folders_and_local_packages_are_read() {
        let text = r#"{ objects = {
  P = { isa = PBXProject; mainGroup = G; projectDirPath = ""; };
  G = { isa = PBXGroup; children = ( F ); sourceTree = "<group>"; };
  F = { isa = PBXFileSystemSynchronizedRootGroup; path = Sources; sourceTree = "<group>"; exceptions = ( E1, E2 ); };
  E1 = { isa = PBXFileSystemSynchronizedBuildFileExceptionSet; target = T1; membershipExceptions = ( Info.plist, Gen/x.swift ); };
  E2 = { isa = PBXFileSystemSynchronizedBuildFileExceptionSet; target = T2; membershipExceptions = ( Other.swift ); };
  T1 = { isa = PBXNativeTarget; name = One; productType = "com.apple.product-type.application"; fileSystemSynchronizedGroups = ( F ); };
  T2 = { isa = PBXNativeTarget; name = Two; productType = "com.apple.product-type.bundle.ui-testing"; fileSystemSynchronizedGroups = ( F ); };
  L = { isa = XCLocalSwiftPackageReference; relativePath = "../Kit"; };
}; rootObject = P; }"#;
        let p = read(text, "app").unwrap();
        assert_eq!(p.local_packages, vec!["Kit"], "a package path is resolved against the project directory");
        let (one, two) = (&p.targets[0], &p.targets[1]);
        assert_eq!(one.folders, vec![("app/Sources".to_string(), BTreeSet::from(["app/Sources/Info.plist".to_string(), "app/Sources/Gen/x.swift".to_string()]))]);
        assert_eq!(two.folders[0].1, BTreeSet::from(["app/Sources/Other.swift".to_string()]), "each target has its own exceptions");
        assert!(two.ui_test);
    }

    #[test]
    fn module_names_are_identifiers() {
        assert_eq!(identifier("My App-Core"), "My_App_Core");
        assert_eq!(identifier("2Fast"), "_2Fast");
    }
}
