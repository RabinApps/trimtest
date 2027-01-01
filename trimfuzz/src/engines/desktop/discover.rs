//! Finds the Electron apps in a project: a `package.json` that uses Electron and names the script it starts with.
use crate::engines::android::discover::project_files;
use anyhow::Result;
use serde_json::{json, Value};
use std::path::Path;

pub fn discover(root: &Path) -> Result<String> {
    let mut found = String::new();
    for file in project_files(root).iter().filter(|f| f.file_name().is_some_and(|n| n == "package.json")) {
        let (Ok(text), Some(folder)) = (std::fs::read_to_string(file), file.parent()) else { continue };
        let Ok(package) = serde_json::from_str::<Value>(&text) else { continue };
        let uses = ["dependencies", "devDependencies"].iter().any(|d| package[d].get("electron").is_some());
        // Without `main` it is a library or a tool for Electron.
        if !uses || !package["main"].is_string() {
            continue;
        }
        let relative = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
        // In a workspace, the packages can be in a folder above.
        let installed = folder.ancestors().take_while(|f| f.starts_with(root)).find(|f| f.join("node_modules/electron").is_dir()).unwrap_or(folder);
        let program = format!("./{}", relative(&installed.join("node_modules/electron/dist/electron")));
        let app = Some(relative(folder)).filter(|f| !f.is_empty()).unwrap_or_else(|| ".".into());
        let name: String = format!("desktop-{app}").chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        found += &format!(
            "# Only on Linux and Windows so far. It presses every button it finds: make sure that the app uses a test account.\n\
             # Build it first: trimfuzz does not. Without the two options, its windows and its errors cannot be seen.\n\
             [[desktop]]\nname = {}\ncommand = {}\n\n",
            json!(name.trim_end_matches('-')),
            json!([program, app, "--force-renderer-accessibility", "--enable-logging=stderr"]),
        );
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn finds_electron_apps_and_nothing_else() {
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
        let text = discover(dir.path()).unwrap();
        let config = Config::parse(&text, dir.path().into()).unwrap();
        assert_eq!(config.desktop.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["desktop-apps-shop"]);
        assert!(text.contains(r#"["./node_modules/electron/dist/electron","apps/shop","#), "{text}");
    }
}
