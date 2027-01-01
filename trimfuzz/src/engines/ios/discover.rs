//! Finds the iOS apps of a project by reading its files: native, Flutter, React Native, Expo and Capacitor.
use super::super::android::discover::{block, is_capacitor, names, project_files};
use super::BUNDLE_ID;
use anyhow::Result;
use regex::Regex;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use std::sync::LazyLock;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
// Xcode writes every object of a project like this.
pattern!(OBJECT, r"(?ms)^\t\t([0-9A-F]{24})(?: /\*[^\n]*?\*/)? = \{\n(.*?)^\t\t\};");
pattern!(ID, r"\b[0-9A-F]{24}\b");
pattern!(EXPO_IOS, r#"\bios["']?\s*:\s*\{"#);
pattern!(EXPO_ID, r#"\bbundleIdentifier["']?\s*:\s*([^,\n}]+)"#);

struct App {
    /// The files that name it, relative to the project.
    from: Vec<String>,
    /// Where a build puts it.
    app: String,
    build: String,
}

/// Config for every app, and a comment for a project without a bundle id.
pub fn discover(root: &Path) -> Result<String> {
    let mut apps: BTreeMap<String, App> = BTreeMap::new();
    let mut unnamed: Vec<String> = Vec::new();
    for path in &project_files(root) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let xcode = name == "project.pbxproj";
        if !xcode && name != "app.json" && !(name.starts_with("app.config.") && name.ends_with(['s', 'n'])) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let shown = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
        let found = if xcode {
            // `ios/Shop.xcodeproj/project.pbxproj`
            let Some((project, folder)) = path.parent().and_then(|p| Some((p, p.parent()?))) else { continue };
            targets(&text).into_iter().map(|(target, id)| (id, xcode_build(root, project, folder, &target))).collect()
        } else {
            let Some(ids) = expo_ids(&name, &text) else { continue };
            let (app, build) = expo_build(root, path.parent().unwrap_or(root), ids.len() > 1);
            if ids.is_empty() {
                vec![(None, (app, build))]
            } else {
                ids.into_iter().map(|id| (Some(id), (app.clone(), build.clone()))).collect::<Vec<_>>()
            }
        };
        for (id, (app, build)) in found {
            match id {
                // Expo writes the Xcode project from its own config, so both can name one app.
                Some(id) => {
                    let known = apps.entry(id).or_insert_with(|| App { from: Vec::new(), app: String::new(), build: build.clone() });
                    if known.app.is_empty() {
                        (known.app, known.build) = (app, build);
                    }
                    known.from.push(shown(path));
                }
                None => unnamed.push(shown(path)),
            }
        }
    }
    for app in apps.values_mut() {
        app.from.dedup();
    }
    unnamed.dedup();
    Ok(propose(root, &apps, &unnamed))
}

/// The name and the bundle id of each app that a project builds for iOS. Not of its tests and extensions.
fn targets(project: &str) -> Vec<(String, Option<String>)> {
    if !project.contains("iphoneos") && !project.contains("IPHONEOS_DEPLOYMENT_TARGET") {
        return Vec::new();
    }
    let project = project.replace("\r\n", "\n");
    let objects: BTreeMap<&str, &str> = OBJECT.captures_iter(&project).filter_map(|c| Some((c.get(1)?.as_str(), c.get(2)?.as_str()))).collect();
    let mut all = Vec::new();
    for target in objects.values().filter(|o| o.contains("isa = PBXNativeTarget;")) {
        if setting(target, "productType") != Some("com.apple.product-type.application") {
            continue;
        }
        let name = setting(target, "name").unwrap_or_default();
        let list = setting(target, "buildConfigurationList").and_then(|l| objects.get(ID.find(l)?.as_str()));
        let list = list.and_then(|l| l.split_once("buildConfigurations = (")).and_then(|(_, l)| l.split_once(')')).map_or("", |(l, _)| l);
        let settings: Vec<&str> = ID.find_iter(list).filter_map(|id| objects.get(id.as_str()).copied()).collect();
        if settings.iter().any(|s| setting(s, "SDKROOT") == Some("macosx")) {
            continue;
        }
        let mut ids: Vec<String> = settings.iter().filter_map(|s| bundle_id(s, name)).collect();
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            all.push((name.to_string(), None));
        }
        all.extend(ids.into_iter().map(|id| (name.to_string(), Some(id))));
    }
    all
}

/// The value of one setting, without its quotes.
fn setting<'a>(object: &'a str, name: &str) -> Option<&'a str> {
    object.lines().find_map(|l| l.trim().strip_prefix(name)?.strip_prefix(" = ")?.strip_suffix(';')).map(|v| v.trim_matches('"'))
}

fn bundle_id(settings: &str, target: &str) -> Option<String> {
    let product = setting(settings, "PRODUCT_NAME").unwrap_or("$(TARGET_NAME)").replace("$(TARGET_NAME)", target);
    // What `rfc1034identifier` does: anything else becomes a hyphen.
    let safe: String = product.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
    let id = setting(settings, "PRODUCT_BUNDLE_IDENTIFIER")?.replace("$(PRODUCT_NAME:rfc1034identifier)", &safe).replace("$(PRODUCT_NAME)", &product).replace("$(TARGET_NAME)", target);
    Some(id).filter(|id| BUNDLE_ID.is_match(id))
}

/// Where the app of a target ends up, and how to build one that can be fuzzed.
fn xcode_build(root: &Path, project: &Path, folder: &Path, target: &str) -> (String, String) {
    let shown = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
    // Flutter and React Native both keep the project in `ios`.
    let above = folder.parent().filter(|_| folder.ends_with("ios"));
    if let Some(flutter) = above.filter(|p| p.join("pubspec.yaml").is_file()) {
        let build = "Build it first with `flutter build ios --simulator --debug --dart-define=flutter.inspector.structuredErrors=false`. Any other build keeps errors out of the log.";
        return (shown(&flutter.join(format!("build/ios/iphonesimulator/{target}.app"))), build.into());
    }
    let react_native = above.is_some_and(|p| p.join("package.json").is_file());
    let kind = if react_native { "Release" } else { "Debug" };
    let workspace = project.with_extension("xcworkspace");
    // CocoaPods makes a workspace, which is often not in Git.
    let what = if react_native || workspace.is_dir() { format!("-workspace \"{}\"", shown(&workspace)) } else { format!("-project \"{}\"", shown(project)) };
    let output = shown(&folder.join("build"));
    // Capacitor keeps the project in `ios/App`.
    let capacitor = folder.parent().filter(|p| p.ends_with("ios")).and_then(Path::parent).is_some_and(is_capacitor);
    let why = match (react_native, capacitor) {
        (true, _) => " A debug build needs a development server, and hides crashes.",
        (_, true) => " A release build, or `loggingBehavior: 'none'`, prints no errors.",
        _ => "",
    };
    let before = if capacitor { "the web app, then `npx cap sync ios`, then " } else { "" };
    let build = format!("Build it first: {before}`xcodebuild {what} -scheme \"{target}\" -configuration {kind} -sdk iphonesimulator -derivedDataPath \"{output}\"`.{why}");
    (format!("{output}/Build/Products/{kind}-iphonesimulator/{target}.app"), build)
}

/// The same for an app of Expo, which writes the Xcode project itself and keeps it out of Git. Its name is known after that.
/// A config with `several` apps writes the project of only one of them at a time.
fn expo_build(root: &Path, folder: &Path, several: bool) -> (String, String) {
    let written = std::fs::read_dir(folder.join("ios")).into_iter().flatten().flatten().map(|e| e.path()).find(|p| !several && p.extension().is_some_and(|e| e == "xcodeproj"));
    if let Some((project, target)) = written.as_deref().and_then(|p| Some((p, p.file_stem()?.to_str()?))) {
        return xcode_build(root, project, &folder.join("ios"), target);
    }
    let shown = folder.strip_prefix(root).unwrap_or(folder).to_string_lossy().replace('\\', "/");
    let shown = if shown.is_empty() { "." } else { &shown };
    (String::new(), format!("Write its Xcode project first with `npx expo prebuild -p ios` in `{shown}`. Then `trimfuzz discover` says how to build it."))
}

/// The ids in an Expo config. `None` when it is not one for iOS.
fn expo_ids(name: &str, text: &str) -> Option<Vec<String>> {
    if name == "app.json" {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        return Some(json.get("expo")?.pointer("/ios/bundleIdentifier").and_then(|p| p.as_str()).filter(|p| BUNDLE_ID.is_match(p)).map(str::to_string).into_iter().collect());
    }
    // It is a program, which we do not run, so this finds only what is written out.
    let ios = EXPO_IOS.find_iter(text).map(|m| block(&text[m.end()..]));
    Some(ios.filter_map(|b| EXPO_ID.captures(b)).flat_map(|c| names(&c[1], text, &BUNDLE_ID)).collect())
}

fn propose(root: &Path, apps: &BTreeMap<String, App>, unnamed: &[String]) -> String {
    let mut out = String::new();
    for (id, app) in apps {
        // Android and iOS often share an id, and two targets cannot share a name.
        let name = format!("{}-ios", id.replace('.', "-"));
        let _ = writeln!(out, "# From {}. Experimental: random taps in the simulator of Xcode, on a Mac.\n[[ios]]\nname = \"{name}\"\nbundle_id = \"{id}\"\n# {}", app.from.join(" and "), app.build);
        if !app.app.is_empty() {
            // An app is a folder.
            let built = if root.join(&app.app).is_dir() { "" } else { "# " };
            let _ = writeln!(out, "{built}app = {}", serde_json::to_string(&app.app).expect("a string"));
        }
        out.push('\n');
    }
    for file in unnamed {
        let _ = writeln!(out, "# {file} is about an app, but trimfuzz finds no iOS bundle id in it.\n");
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
        (found, config.ios.into_iter().map(|a| a.bundle_id).collect())
    }

    /// A project with an app, its tests and an extension, as Xcode writes one.
    fn xcode(app: &str, id: &str, more: &str) -> String {
        let target = |n: u8, name: &str, kind: &str, id: &str| {
            format!(
                "\t\t{n}00000000000000000000001 /* {name} */ = {{\n\t\t\tisa = PBXNativeTarget;\n\t\t\tbuildConfigurationList = {n}00000000000000000000002 /* Build configuration list for PBXNativeTarget \"{name}\" */;\n\t\t\tname = {name};\n\t\t\tproductType = \"com.apple.product-type.{kind}\";\n\t\t}};\n\
                 \t\t{n}00000000000000000000002 /* Build configuration list */ = {{\n\t\t\tisa = XCConfigurationList;\n\t\t\tbuildConfigurations = (\n\t\t\t\t{n}00000000000000000000003 /* Debug */,\n\t\t\t);\n\t\t}};\n\
                 \t\t{n}00000000000000000000003 /* Debug */ = {{\n\t\t\tisa = XCBuildConfiguration;\n\t\t\tbuildSettings = {{\n\t\t\t\tPRODUCT_BUNDLE_IDENTIFIER = {id};\n{more}\t\t\t}};\n\t\t\tname = Debug;\n\t\t}};\n"
            )
        };
        let all = [target(1, app, "application", id), target(2, "Tests", "bundle.unit-test", "com.acme.tests"), target(3, "Widget", "app-extension", "com.acme.widget")];
        format!("// !$*UTF8*$!\n{{\n\tobjects = {{\n{}\t}};\n\tIPHONEOS_DEPLOYMENT_TARGET = 17.0;\n}}\n", all.concat())
    }

    #[test]
    fn finds_apps_in_xcode_projects_and_not_their_tests() {
        let (text, ids) = project(&[
            ("Shop.xcodeproj/project.pbxproj", &xcode("Shop", "com.acme.shop", "")),
            ("mac/Desk.xcodeproj/project.pbxproj", &xcode("Desk", "com.acme.desk", "\t\t\t\tSDKROOT = macosx;\n")),
            ("odd/Odd.xcodeproj/project.pbxproj", &xcode("Odd", "\"$(ODD_ID)\"", "")),
            ("Pods/Pods.xcodeproj/project.pbxproj", &xcode("Pod", "com.other.pod", "")),
        ]);
        assert_eq!(ids, ["com.acme.shop"], "{text}");
        assert!(text.contains("# app = \"build/Build/Products/Debug-iphonesimulator/Shop.app\"") && text.contains("-project \"Shop.xcodeproj\""), "{text}");
        assert!(text.contains("# odd/Odd.xcodeproj/project.pbxproj is about an app, but"), "{text}");
    }

    #[test]
    fn finds_flutter_react_native_and_expo_apps() {
        let (text, ids) = project(&[
            ("a/pubspec.yaml", "name: a\n"),
            ("a/ios/Runner.xcodeproj/project.pbxproj", &xcode("Runner", "com.acme.flutter", "")),
            ("b/package.json", "{}"),
            ("b/ios/My.xcodeproj/project.pbxproj", &xcode("My", "\"org.example.$(PRODUCT_NAME:rfc1034identifier)\"", "\t\t\t\tPRODUCT_NAME = \"My App\";\n")),
            ("c/app.json", "{\"expo\": {\"ios\": {\"bundleIdentifier\": \"com.acme.expo-app\"}}}"),
            ("d/app.config.ts", "const ID = 'com.acme.code';\nexport default { ios: { bundleIdentifier: ID }, android: { package: 'com.acme.droid' } };\n"),
        ]);
        assert_eq!(ids, ["com.acme.code", "com.acme.expo-app", "com.acme.flutter", "org.example.My-App"], "{text}");
        assert!(text.contains("\"a/build/ios/iphonesimulator/Runner.app\"") && text.contains("\"b/ios/build/Build/Products/Release-iphonesimulator/My.app\""), "{text}");
    }

    /// `npx cap add ios` makes a project like this, and one with CocoaPods has a workspace beside it.
    #[test]
    fn a_capacitor_app_needs_a_debug_build() {
        let app = [("package.json", "{}"), ("capacitor.config.ts", ""), ("ios/App/App.xcodeproj/project.pbxproj", &xcode("App", "com.acme.shop", ""))];
        let (text, ids) = project(&app);
        assert_eq!(ids, ["com.acme.shop"], "{text}");
        assert!(text.contains("# app = \"ios/App/build/Build/Products/Debug-iphonesimulator/App.app\"") && text.contains("npx cap sync ios"), "{text}");
        assert!(text.contains("-project \"ios/App/App.xcodeproj\"") && text.contains("A release build"), "{text}");
        let (text, _) = project(&[&app[..], &[("ios/App/App.xcworkspace/contents.xcworkspacedata", "")]].concat());
        assert!(text.contains("-workspace \"ios/App/App.xcworkspace\""), "{text}");
    }

    #[test]
    fn an_expo_app_gets_its_path_once_its_xcode_project_is_written() {
        let config = ("app.json", "{\"expo\": {\"ios\": {\"bundleIdentifier\": \"com.acme.shop\"}}}");
        let (text, _) = project(&[config]);
        assert!(text.contains("npx expo prebuild -p ios") && !text.contains("app ="), "{text}");
        let (text, ids) = project(&[config, ("package.json", "{}"), (".gitignore", "/ios\n"), ("ios/Shop.xcodeproj/project.pbxproj", &xcode("Shop", "com.acme.shop", ""))]);
        assert_eq!(ids, ["com.acme.shop"], "{text}");
        assert!(text.contains("# app = \"ios/build/Build/Products/Release-iphonesimulator/Shop.app\"") && text.contains("-workspace \"ios/Shop.xcworkspace\""), "{text}");
    }

    #[test]
    fn only_the_expo_app_that_has_an_xcode_project_gets_its_path() {
        let config = ("app.config.js", "const dev = process.env.DEV;\nexport default { ios: { bundleIdentifier: dev ? 'com.acme.dev' : 'com.acme.shop' } };\n");
        let (text, ids) = project(&[config, ("package.json", "{}"), ("ios/Shop.xcodeproj/project.pbxproj", &xcode("Shop", "com.acme.shop", ""))]);
        assert_eq!(ids, ["com.acme.dev", "com.acme.shop"], "{text}");
        assert_eq!(text.matches("/Shop.app\"").count(), 1, "{text}");
        let dev = text.find("com.acme.dev").unwrap();
        assert!(text.find("/Shop.app\"").unwrap() > dev && text.contains("npx expo prebuild -p ios"), "{text}");
    }

    #[test]
    fn finds_a_project_that_git_has_although_it_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["Mine", "Made"] {
            std::fs::create_dir_all(dir.path().join(format!("{folder}.xcodeproj"))).unwrap();
            std::fs::write(dir.path().join(format!("{folder}.xcodeproj/project.pbxproj")), xcode(folder, &format!("com.acme.{folder}"), "")).unwrap();
        }
        std::fs::write(dir.path().join(".gitignore"), "*.xcodeproj\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "-f", "Mine.xcodeproj"]] {
            assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).status().unwrap().success());
        }
        let text = discover(dir.path()).unwrap();
        assert!(text.contains("com.acme.Mine") && !text.contains("com.acme.Made"), "{text}");
    }

    #[test]
    fn a_project_without_apps_gives_nothing() {
        assert_eq!(project(&[("package.json", "{}"), ("app.json", "{\"name\": \"plain\"}")]).0, "");
    }
}
