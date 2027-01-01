//! Finds the desktop apps in a project that are made with Electron, Flutter or React Native, each where the framework leaves
//! its program on this system.
use crate::engines::android::discover::project_files;
use anyhow::Result;
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static BINARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*set\(BINARY_NAME "([^"]+)"\)"#).expect("a valid pattern"));
static PRODUCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*PRODUCT_NAME = "?([^"$;\r\n]+)"?;?\r?$"#).expect("a valid pattern"));

const TEST_ACCOUNT: &str = "# It presses every button it finds: make sure that the app uses a test account.\n";
const ELECTRON: &str = "Build it first: trimfuzz does not. Without the three options, its windows, its errors and the state of its pages cannot be seen.";
const REACT_NATIVE_WINDOWS: &str =
    "A release build keeps its JavaScript errors to itself, until the app has a logger: see \"React Native\" in the README of trimfuzz, which also says how to build it.";
const REACT_NATIVE_MACOS: &str = "Build it first with `xcodebuild -configuration Release -derivedDataPath macos/build`. Any other build shows errors on the screen instead. trimfuzz can only press what has `onAccessibilityTap`, without the new architecture: see its README.";

#[derive(Clone, Copy, PartialEq)]
enum System {
    Linux,
    Mac,
    Windows,
}

pub fn discover(root: &Path) -> Result<String> {
    let system = match std::env::consts::OS {
        "macos" => System::Mac,
        "windows" => System::Windows,
        _ => System::Linux,
    };
    Ok(discover_for(root, system))
}

fn discover_for(root: &Path, system: System) -> String {
    let files = project_files(root);
    let project = Project { root, system, files: &files };
    let mut found = String::new();
    for file in files.iter().filter(|f| f.file_name().is_some_and(|n| n == "package.json")) {
        let (Ok(text), Some(folder)) = (std::fs::read_to_string(file), file.parent()) else { continue };
        let Ok(package) = serde_json::from_str::<Value>(&text) else { continue };
        found.extend(project.electron(folder, &package));
        found.extend(project.react_native(folder, &package));
    }
    for file in files.iter().filter(|f| f.file_name().is_some_and(|n| n == "pubspec.yaml")) {
        found.extend(file.parent().and_then(|f| project.flutter(f)));
    }
    found
}

struct Project<'a> {
    root: &'a Path,
    system: System,
    files: &'a [PathBuf],
}

impl Project<'_> {
    /// From the folder of the config, and written the same way on every system.
    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(self.root).unwrap_or(path).to_string_lossy().replace('\\', "/")
    }

    /// The program and its arguments as a target, with a comment on the build that it needs.
    fn target(&self, folder: &Path, build: &str, program: &Path, args: &[&str], more: &str) -> String {
        let command: Vec<String> = std::iter::once(format!("./{}", self.relative(program))).chain(args.iter().map(|a| a.to_string())).collect();
        format!("{TEST_ACCOUNT}# {build}\n[[desktop]]\nname = {}\ncommand = {}\n{more}\n", json!(name(&self.relative(folder))), json!(command))
    }

    /// A `package.json` that uses Electron and names the script it starts with.
    fn electron(&self, folder: &Path, package: &Value) -> Option<String> {
        // Without `main` it is a library or a tool for Electron.
        if !uses(package, "electron") || !package["main"].is_string() {
            return None;
        }
        // In a workspace, the packages can be in a folder above.
        let installed = folder.ancestors().take_while(|f| f.starts_with(self.root)).find(|f| f.join("node_modules/electron").is_dir()).unwrap_or(folder);
        // From `getPlatformPath` in `install.js` of Electron.
        let program = installed.join("node_modules/electron/dist").join(match self.system {
            System::Linux => "electron",
            System::Mac => "Electron.app/Contents/MacOS/Electron",
            System::Windows => "electron.exe",
        });
        let app = Some(self.relative(folder)).filter(|f| !f.is_empty()).unwrap_or_else(|| ".".into());
        Some(self.target(folder, ELECTRON, &program, &[&app, "--force-renderer-accessibility", "--enable-logging=stderr", "--remote-debugging-port=0"], ""))
    }

    /// An app of Flutter has a folder for each system, with the name of the program.
    fn flutter(&self, folder: &Path) -> Option<String> {
        let (file, pattern) = match self.system {
            System::Linux => ("linux/CMakeLists.txt", &BINARY),
            System::Mac => ("macos/Runner/Configs/AppInfo.xcconfig", &PRODUCT),
            System::Windows => ("windows/CMakeLists.txt", &BINARY),
        };
        let program = named(&folder.join(file), pattern)?;
        let processor = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        let (system, program) = match self.system {
            System::Linux => ("linux", format!("build/linux/{processor}/debug/bundle/{program}")),
            System::Mac => ("macos", format!("build/macos/Build/Products/Debug/{program}.app/Contents/MacOS/{program}")),
            System::Windows => ("windows", format!("build/windows/{processor}/runner/Debug/{program}.exe")),
        };
        let build = format!("Build it first with `flutter build {system} --debug --dart-define=flutter.inspector.structuredErrors=false`. Any other build keeps errors out of the output.");
        Some(self.target(folder, &build, &folder.join(program), &[], ""))
    }

    fn react_native(&self, folder: &Path, package: &Value) -> Option<String> {
        match self.system {
            System::Windows if uses(package, "react-native-windows") => {
                let project = self.files.iter().find(|f| f.starts_with(folder.join("windows")) && f.extension().is_some_and(|e| e == "vcxproj"))?;
                let processor = if cfg!(target_arch = "aarch64") { "ARM64" } else { "x64" };
                let program = folder.join(format!("windows/{processor}/Release/{}.exe", project.file_stem()?.to_string_lossy()));
                Some(self.target(folder, REACT_NATIVE_WINDOWS, &program, &[], "fail_output = ['(?m)^\\[?\\w*Error: ']\n"))
            }
            System::Mac if uses(package, "react-native-macos") => {
                let project = self.files.iter().find(|f| f.starts_with(folder.join("macos")) && f.ends_with("project.pbxproj"))?;
                let name = named(project, &PRODUCT)?;
                Some(self.target(folder, REACT_NATIVE_MACOS, &folder.join(format!("macos/build/Build/Products/Release/{name}.app/Contents/MacOS/{name}")), &[], ""))
            }
            _ => None,
        }
    }
}

fn uses(package: &Value, dependency: &str) -> bool {
    ["dependencies", "devDependencies"].iter().any(|d| package[d].get(dependency).is_some())
}

/// The name that this file gives the program.
fn named(file: &Path, pattern: &Regex) -> Option<String> {
    Some(pattern.captures(&std::fs::read_to_string(file).ok()?)?[1].trim().to_string())
}

/// A name for the target of the app in this folder.
fn name(folder: &str) -> String {
    let name: String = format!("desktop-{folder}").chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    name.trim_end_matches('-').into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    /// The names and programs of the targets for this system. The files are as the frameworks' templates write them.
    fn found(system: System) -> (Vec<String>, String) {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("apps/shop/package.json", r#"{"main": "main.js", "devDependencies": {"electron": "40"}}"#);
        write("node_modules/electron/package.json", "{}");
        write("package.json", r#"{"main": "index.js", "dependencies": {"express": "5"}}"#);
        write("plugin/package.json", r#"{"devDependencies": {"electron": "40"}}"#);
        write("broken/package.json", "{");
        write("till/pubspec.yaml", "name: till\n");
        write("till/linux/CMakeLists.txt", "project(runner LANGUAGES CXX)\nset(BINARY_NAME \"cash\")\n");
        write("till/windows/CMakeLists.txt", "project(till LANGUAGES CXX)\r\nset(BINARY_NAME \"cash\")\r\n");
        write("till/macos/Runner/Configs/AppInfo.xcconfig", "// By default\nPRODUCT_NAME = cash desk\n\nPRODUCT_COPYRIGHT = a\n");
        write("other/linux/CMakeLists.txt", "set(BINARY_NAME \"other\")\n");
        write("native/package.json", r#"{"dependencies": {"react-native": "1", "react-native-windows": "1", "react-native-macos": "1"}}"#);
        write("native/windows/Shop/Shop.vcxproj", "<Project/>");
        write("native/macos/Shop.xcodeproj/project.pbxproj", "\t\t\t\tPRODUCT_BUNDLE_IDENTIFIER = \"a.$(PRODUCT_NAME:b)\";\n\t\t\t\tPRODUCT_NAME = Shop;\n");
        let text = discover_for(dir.path(), system);
        let config = Config::parse(&text, dir.path().into()).unwrap();
        (config.desktop.iter().map(|d| d.name.clone()).collect(), text)
    }

    #[test]
    fn finds_the_apps_of_each_framework_and_nothing_else() {
        let processor = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        let (names, text) = found(System::Linux);
        assert_eq!(names, ["desktop-apps-shop", "desktop-till"]);
        assert!(text.contains(r#"["./node_modules/electron/dist/electron","apps/shop","#), "{text}");
        assert!(text.contains(&format!(r#"["./till/build/linux/{processor}/debug/bundle/cash"]"#)), "{text}");
        let (names, text) = found(System::Mac);
        assert_eq!(names, ["desktop-apps-shop", "desktop-native", "desktop-till"]);
        assert!(text.contains(r#"["./node_modules/electron/dist/Electron.app/Contents/MacOS/Electron","apps/shop","#), "{text}");
        assert!(text.contains(r#"["./native/macos/build/Build/Products/Release/Shop.app/Contents/MacOS/Shop"]"#), "{text}");
        assert!(text.contains(r#"["./till/build/macos/Build/Products/Debug/cash desk.app/Contents/MacOS/cash desk"]"#), "{text}");
        let (names, text) = found(System::Windows);
        assert_eq!(names, ["desktop-apps-shop", "desktop-native", "desktop-till"]);
        assert!(text.contains(r#"["./node_modules/electron/dist/electron.exe","apps/shop","#), "{text}");
        assert!(text.contains(r#"/Release/Shop.exe"]"#) && text.contains(r"fail_output = ['(?m)^\[?\w*Error: ']"), "{text}");
        assert!(text.contains(&format!(r#"["./till/build/windows/{processor}/runner/Debug/cash.exe"]"#)), "{text}");
    }
}
