//! Finds the Electron apps in a project: a `package.json` that uses Electron and names the script it starts with. And those
//! of Flutter for Linux, which have a folder `linux` with the name of the program.
use crate::engines::android::discover::project_files;
use anyhow::Result;
use regex::Regex;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::LazyLock;

static BINARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*set\(BINARY_NAME "([^"]+)"\)"#).expect("a valid pattern"));

const TEST_ACCOUNT: &str = "# It presses every button it finds: make sure that the app uses a test account.\n";

pub fn discover(root: &Path) -> Result<String> {
    let files = project_files(root);
    let relative = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let mut found = String::new();
    for file in files.iter().filter(|f| f.file_name().is_some_and(|n| n == "package.json")) {
        let (Ok(text), Some(folder)) = (std::fs::read_to_string(file), file.parent()) else { continue };
        let Ok(package) = serde_json::from_str::<Value>(&text) else { continue };
        let uses = ["dependencies", "devDependencies"].iter().any(|d| package[d].get("electron").is_some());
        // Without `main` it is a library or a tool for Electron.
        if !uses || !package["main"].is_string() {
            continue;
        }
        // In a workspace, the packages can be in a folder above.
        let installed = folder.ancestors().take_while(|f| f.starts_with(root)).find(|f| f.join("node_modules/electron").is_dir()).unwrap_or(folder);
        let program = format!("./{}", relative(&installed.join("node_modules/electron/dist/electron")));
        let app = Some(relative(folder)).filter(|f| !f.is_empty()).unwrap_or_else(|| ".".into());
        found += &format!(
            "{TEST_ACCOUNT}\
             # Build it first: trimfuzz does not. Without the three options, its windows, its errors and the state of its pages cannot be seen.\n\
             [[desktop]]\nname = {}\ncommand = {}\n\n",
            json!(name(&app)),
            json!([program, app, "--force-renderer-accessibility", "--enable-logging=stderr", "--remote-debugging-port=0"]),
        );
    }
    for file in files.iter().filter(|f| f.ends_with("linux/CMakeLists.txt")) {
        let Some(folder) = file.parent().and_then(Path::parent).filter(|f| f.join("pubspec.yaml").is_file()) else { continue };
        let Some(program) = std::fs::read_to_string(file).ok().and_then(|text| Some(BINARY.captures(&text)?[1].to_string())) else { continue };
        let processor = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        found += &format!(
            "{TEST_ACCOUNT}\
             # Build it first with `flutter build linux --debug --dart-define=flutter.inspector.structuredErrors=false`. Any other build keeps errors out of the output.\n\
             [[desktop]]\nname = {}\ncommand = {}\n\n",
            json!(name(&relative(folder))),
            json!([format!("./{}", relative(&folder.join(format!("build/linux/{processor}/debug/bundle/{program}"))))]),
        );
    }
    Ok(found)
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

    #[test]
    fn finds_electron_and_flutter_apps_and_nothing_else() {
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
        write("other/linux/CMakeLists.txt", "set(BINARY_NAME \"other\")\n");
        let text = discover(dir.path()).unwrap();
        let config = Config::parse(&text, dir.path().into()).unwrap();
        assert_eq!(config.desktop.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["desktop-apps-shop", "desktop-till"]);
        assert!(text.contains(r#"["./node_modules/electron/dist/electron","apps/shop","#), "{text}");
        assert!(text.contains("\"./till/build/linux/") && text.contains("/debug/bundle/cash\"]"), "{text}");
    }
}
