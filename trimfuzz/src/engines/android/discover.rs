//! Finds the Android apps of a project by reading its files: native, Flutter, React Native, Expo and Capacitor.
use anyhow::Result;
use regex::Regex;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
pattern!(APPLICATION_ID, r#"(?m)^\s*applicationId(?:\s*=\s*|\s+|\s*\(\s*)([^\n]+)"#);
pattern!(NAMESPACE, r#"(?m)^\s*namespace(?:\s*=\s*|\s+)["']([\w.]+)["']"#);
// Not a library: `id("com.android.application")`, `apply plugin: 'com.android.application'`, or its name in a version catalog.
pattern!(APPLICATION, r#"com\.android\.application|libs\.plugins\.android\.application"#);
pattern!(TEXT, r#"["'`]([\w.-]+)["'`]"#);
pattern!(EXPO_ANDROID, r#"\bandroid["']?\s*:\s*\{"#);
pattern!(EXPO_PACKAGE, r#"\bpackage["']?\s*:\s*([^,\n}]+)"#);
/// Folders of what was installed or built. They hold apps of others.
pub const SKIP: &[&str] = &["node_modules", "build", "target", "Pods", "vendor"];

struct App {
    /// The files that name it, relative to the project.
    from: Vec<String>,
    /// Where a build usually puts it.
    apk: String,
    /// How to build one that can be fuzzed.
    build: &'static str,
}

const NATIVE: &str = "Build it first, for example with `./gradlew assembleDebug`.";
const FLUTTER: &str = "Build it first with `flutter build apk --debug --dart-define=flutter.inspector.structuredErrors=false`. Any other build keeps errors out of the log.";
const REACT_NATIVE: &str = "Build it first with `./gradlew assembleRelease`. A debug build needs a development server, and hides crashes.";
const CAPACITOR: &str =
    "Build it first: the web app, then `npx cap sync android`, then `./gradlew assembleDebug` in `android`. A release build, or `loggingBehavior: 'none'`, keeps errors out of the log.";
const EXPO: &str = "Build it first: `npx expo prebuild -p android`, then `./gradlew assembleRelease` in `android`.";

/// Config for every app, and a comment for a project without an application id.
pub fn discover(root: &Path) -> Result<String> {
    let mut apps: BTreeMap<String, App> = BTreeMap::new();
    let mut unnamed: Vec<String> = Vec::new();
    for path in &project_files(root) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let gradle = matches!(&*name, "build.gradle" | "build.gradle.kts");
        if !gradle && name != "app.json" && !(name.starts_with("app.config.") && name.ends_with(['s', 'n'])) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let folder = path.parent().unwrap_or(root);
        let shown = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
        let (ids, apk, build) = if gradle {
            // The file above the modules can name the plugin too, only to fix its version.
            if !text.lines().any(|l| APPLICATION.is_match(l) && !l.contains("apply false")) {
                continue;
            }
            let (apk, build) = gradle_build(folder);
            (gradle_ids(&text), shown(&apk), build)
        } else {
            let Some(ids) = expo_ids(&name, &text) else { continue };
            (ids, shown(&folder.join("android/app/build/outputs/apk/release/app-release.apk")), EXPO)
        };
        if ids.is_empty() {
            unnamed.push(shown(path));
        }
        for id in ids {
            // Expo writes the Gradle files from its own config, so both can name one app.
            apps.entry(id).or_insert_with(|| App { from: Vec::new(), apk: apk.clone(), build }).from.push(shown(path));
        }
    }
    Ok(propose(root, &apps, &unnamed))
}

/// The files that belong to the project, in order.
pub fn project_files(root: &Path) -> Vec<PathBuf> {
    let skipped = |name: &OsStr| name.to_str().is_some_and(|n| SKIP.contains(&n));
    let walk = ignore::WalkBuilder::new(root).require_git(false).filter_entry(move |e| !skipped(e.file_name())).build();
    // A folder that cannot be read is no reason to miss the rest.
    let mut files: Vec<PathBuf> = walk.flatten().filter(|e| e.file_type().is_some_and(|t| !t.is_dir())).map(ignore::DirEntry::into_path).collect();
    // A file can be in Git although `.gitignore` names it, as Xcode projects often are. Without Git there are none.
    let tracked = Command::new("git").arg("-C").arg(root).args(["ls-files", "-z", "--cached", "--ignored", "--exclude-standard"]).output();
    let tracked = tracked.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let tracked = tracked.split('\0').filter(|f| !f.is_empty()).map(Path::new);
    files.extend(tracked.filter(|f| !f.iter().any(skipped)).map(|f| root.join(f)));
    files.sort();
    files.dedup();
    files
}

/// Where the module in `folder` leaves its app, and how it is built.
fn gradle_build(folder: &Path) -> (PathBuf, &'static str) {
    // Flutter, React Native and Capacitor all keep the module in `android/app`.
    let project = folder.parent().and_then(Path::parent).filter(|_| folder.ends_with("android/app"));
    let name = folder.file_name().map_or("app".into(), |n| n.to_string_lossy().into_owned());
    let output = |kind: &str| folder.join(format!("build/outputs/apk/{kind}/{name}-{kind}.apk"));
    match project {
        Some(p) if p.join("pubspec.yaml").is_file() => (p.join("build/app/outputs/flutter-apk/app-debug.apk"), FLUTTER),
        Some(p) if is_capacitor(p) => (output("debug"), CAPACITOR),
        Some(p) if p.join("package.json").is_file() => (output("release"), REACT_NATIVE),
        _ => (output("debug"), NATIVE),
    }
}

/// Whether the project in this folder is one of Capacitor, which has `package.json` too.
pub fn is_capacitor(folder: &Path) -> bool {
    ["ts", "js", "json"].iter().any(|end| folder.join(format!("capacitor.config.{end}")).is_file())
}

/// Every id that is written out. Flavours can each have their own.
fn gradle_ids(text: &str) -> Vec<String> {
    let mut ids: Vec<String> = APPLICATION_ID.captures_iter(text).flat_map(|c| names(&c[1], text, &super::PACKAGE)).collect();
    if ids.is_empty() {
        // Without an application id, Gradle uses the namespace.
        ids.extend(NAMESPACE.captures(text).filter(|_| !APPLICATION_ID.is_match(text)).map(|c| c[1].to_string()));
    }
    ids
}

/// The ids in an Expo config. `None` when it is not one.
fn expo_ids(name: &str, text: &str) -> Option<Vec<String>> {
    if name == "app.json" {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        return Some(json.get("expo")?.pointer("/android/package").and_then(|p| p.as_str()).filter(|p| super::PACKAGE.is_match(p)).map(str::to_string).into_iter().collect());
    }
    // It is a program, which we do not run, so this finds only what is written out.
    let android = EXPO_ANDROID.find_iter(text).map(|m| block(&text[m.end()..]));
    Some(android.filter_map(|b| EXPO_PACKAGE.captures(b)).flat_map(|c| names(&c[1], text, &super::PACKAGE)).collect())
}

/// Up to the brace that closes what is already open.
pub fn block(text: &str) -> &str {
    let mut depth = 1;
    let end = text.char_indices().find(|(_, c)| {
        depth += match c {
            '{' => 1,
            '}' => -1,
            _ => 0,
        };
        depth == 0
    });
    end.map_or(text, |(at, _)| &text[..at])
}

/// The valid ids in a value: written there, or in a constant of the same file that it names.
pub fn names(value: &str, text: &str, valid: &Regex) -> Vec<String> {
    let value = value.split("//").next().unwrap_or(value);
    let ids = |v: &str| TEXT.captures_iter(v).map(|c| c[1].to_string()).filter(|id| valid.is_match(id)).collect::<Vec<_>>();
    let written = ids(value);
    let constant = value.trim().trim_end_matches(')');
    if !written.is_empty() || constant.is_empty() || !constant.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return written;
    }
    let definition = Regex::new(&format!(r"(?m)^\s*(?:export\s+)?(?:const|let|var|val|def)\s+{constant}\b[^=\n]*=\s*([^\n]+)")).expect("a word is a valid pattern");
    definition.captures(text).map(|c| ids(&c[1])).unwrap_or_default()
}

fn propose(root: &Path, apps: &BTreeMap<String, App>, unnamed: &[String]) -> String {
    let mut out = String::new();
    for (id, app) in apps {
        let name = id.replace('.', "-");
        let apk = serde_json::to_string(&app.apk).expect("a string");
        let built = if root.join(&app.apk).is_file() { "" } else { "# " };
        let _ =
            writeln!(out, "# From {}. Experimental: random taps on an emulator.\n[[android]]\nname = \"{name}\"\npackage = \"{id}\"\n# {}\n{built}apk = {apk}\n", app.from.join(" and "), app.build);
    }
    for file in unnamed {
        let _ = writeln!(out, "# {file} is about an app, but trimfuzz finds no Android application id in it.\n");
    }
    out.truncate(out.trim_end().len());
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn project(files: &[(&str, &str)]) -> (String, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let found = discover(dir.path()).unwrap();
        let config = Config::parse(&found, dir.path().to_path_buf()).unwrap();
        (found, config.android.into_iter().map(|a| a.package).collect())
    }

    #[test]
    fn finds_the_ids_in_gradle_files_and_not_those_of_libraries() {
        let (text, ids) = project(&[
            ("build.gradle.kts", "plugins {\n    id(\"com.android.application\") version \"9.0.0\" apply false\n}\n"),
            ("app/build.gradle.kts", "plugins { id(\"com.android.application\") }\nandroid {\n    namespace = \"com.acme.code\"\n    defaultConfig {\n        // applicationId = \"com.acme.old\"\n        applicationId = \"com.acme.shop\"\n    }\n}\n"),
            ("till/build.gradle", "apply plugin: 'com.android.application'\nandroid {\n    productFlavors {\n        eu { applicationId 'com.acme.none' }\n        us {\n            applicationId 'com.acme.till.us'\n        }\n    }\n    defaultConfig {\n        applicationId \"com.acme.till\"\n    }\n}\n"),
            ("short/build.gradle.kts", "plugins { alias(libs.plugins.android.application) }\nandroid {\n    namespace = \"com.acme.short\"\n}\n"),
            ("lib/build.gradle.kts", "plugins { id(\"com.android.library\") }\nandroid { \n namespace = \"com.acme.lib\"\n}\n"),
            ("node_modules/x/build.gradle", "apply plugin: 'com.android.application'\n applicationId 'com.other.app'\n"),
        ]);
        assert_eq!(ids, ["com.acme.shop", "com.acme.short", "com.acme.till", "com.acme.till.us"], "{text}");
        assert!(text.contains("app/build/outputs/apk/debug/app-debug.apk"), "{text}");
    }

    #[test]
    fn an_app_that_is_built_can_be_used_at_once() {
        let gradle = ("android/app/build.gradle", "apply plugin: 'com.android.application'\nandroid { defaultConfig {\n applicationId 'com.acme.shop'\n} }\n");
        assert!(project(&[("pubspec.yaml", ""), gradle]).0.contains("\n# apk = "));
        let (text, _) = project(&[("pubspec.yaml", ""), gradle, ("build/app/outputs/flutter-apk/app-debug.apk", "")]);
        assert!(text.contains("\napk = \"build/app/outputs/flutter-apk/app-debug.apk\""), "{text}");
    }

    #[test]
    fn finds_flutter_and_react_native_apps() {
        let gradle = |id: &str| format!("plugins {{\n    id(\"com.android.application\")\n}}\nandroid {{\n        applicationId = \"{id}\"\n}}\n");
        let (text, ids) = project(&[
            ("a/pubspec.yaml", "name: a\n"),
            ("a/android/app/build.gradle.kts", &gradle("com.acme.flutter")),
            ("b/package.json", "{}"),
            ("b/android/app/build.gradle", &gradle("com.acme.native")),
        ]);
        assert_eq!(ids, ["com.acme.flutter", "com.acme.native"], "{text}");
        assert!(text.contains("\"a/build/app/outputs/flutter-apk/app-debug.apk\"") && text.contains("\"b/android/app/build/outputs/apk/release/app-release.apk\""), "{text}");
    }

    #[test]
    fn a_capacitor_app_needs_a_debug_build() {
        let gradle = ("android/app/build.gradle", "apply plugin: 'com.android.application'\nandroid { defaultConfig {\n applicationId \"com.acme.shop\"\n} }\n");
        for config in ["capacitor.config.ts", "capacitor.config.json"] {
            let (text, ids) = project(&[("package.json", "{}"), (config, ""), gradle]);
            assert_eq!(ids, ["com.acme.shop"], "{text}");
            assert!(text.contains("# apk = \"android/app/build/outputs/apk/debug/app-debug.apk\"") && text.contains("npx cap sync android"), "{text}");
        }
    }

    #[test]
    fn finds_expo_apps_without_running_their_config() {
        let (text, ids) = project(&[
            ("a/app.json", "{\"expo\": {\"android\": {\"package\": \"com.acme.json\"}}}"),
            ("b/app.config.ts", "const ID = process.env.DEV ? 'com.acme.dev' : 'com.acme.prod';\nexport default {\n  ios: { bundleIdentifier: 'com.acme.ios' },\n  android: {\n    adaptiveIcon: { image: './a.png' },\n    package: ID,\n  },\n};\n"),
            ("c/app.config.js", "module.exports = { ios: { bundleIdentifier: 'com.acme.ios' } };\n"),
            ("d/app.json", "{\"name\": \"plain\", \"displayName\": \"Plain\"}"),
        ]);
        assert_eq!(ids, ["com.acme.dev", "com.acme.json", "com.acme.prod"], "{text}");
        assert!(text.contains("# c/app.config.js is about an app, but") && !text.contains("d/app.json"), "{text}");
    }

    #[test]
    fn a_project_without_apps_gives_nothing() {
        assert_eq!(project(&[("package.json", "{}"), ("build.gradle", "plugins { id 'java' }\n")]).0, "");
    }
}
