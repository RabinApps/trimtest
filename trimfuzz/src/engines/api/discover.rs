//! Looks for descriptions of an API in a project, without running anything.
use anyhow::Result;
use std::fmt::Write;
use std::io::Read;
use std::path::Path;

/// The start of a file is enough to know it by. Large specs have megabytes.
const START: u64 = 64 * 1024;
/// A list longer than this helps nobody.
const MOST: usize = 20;

#[derive(Debug, PartialEq)]
enum Found {
    OpenApi,
    Graphql,
}

/// Config for each OpenAPI and GraphQL file, to be completed by a person.
pub fn discover(root: &Path) -> Result<String> {
    let mut out = String::new();
    let mut graphql = Vec::new();
    let mut count = 0;
    // Files that git ignores are built or downloaded, and hidden folders belong to tools.
    for entry in ignore::WalkBuilder::new(root).require_git(false).sort_by_file_path(Path::cmp).filter_entry(|e| e.file_name() != "node_modules").build() {
        // A folder that cannot be read is not a reason to hide what is in the others.
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if !entry.file_type().is_some_and(|t| t.is_file()) || count >= MOST {
            continue;
        }
        let shown = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        match kind_of(path) {
            Some(Found::OpenApi) => {
                count += 1;
                let name = name_from(&shown);
                let _ = write!(out, "[[api]]\nname = \"{name}\"\nspec = {}\n{REST}\n", serde_json::to_string(&shown)?);
            }
            Some(Found::Graphql) => graphql.push(shown),
            None => {}
        }
    }
    // One schema is often spread over many files, and it is one endpoint.
    if !graphql.is_empty() {
        let files = graphql.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        let _ = write!(out, "# From {files}{}. The server must allow introspection.\n[[api]]\nname = \"graphql\"\ngraphql = \"/graphql\"\n{REST}\n", if graphql.len() > 5 { ", ..." } else { "" });
    }
    Ok(out)
}

/// What only a person knows. The command fails until it is changed, so nothing runs by accident.
const REST: &str = "url = \"http://127.0.0.1:8080\" # change this to where the server listens
server = { command = [\"change-this\"] } # how to start it, best with an empty test database
# user = { Authorization = \"Bearer ${API_TOKEN}\" } # sign-in, from an environment variable
# exclude = [\"POST /logout\"] # what must not be called
";

fn kind_of(path: &Path) -> Option<Found> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "json" | "yaml" | "yml" | "graphql" | "graphqls" | "gql") {
        return None;
    }
    let mut start = Vec::new();
    std::fs::File::open(path).ok()?.take(START).read_to_end(&mut start).ok()?;
    let start = String::from_utf8_lossy(&start);
    if extension.starts_with('g') {
        // Other files hold only the queries of a client.
        let schema = start.lines().any(|l| ["type Query", "type Mutation", "extend type Query", "extend type Mutation", "schema {"].iter().any(|s| l.starts_with(s)));
        return schema.then_some(Found::Graphql);
    }
    let versioned = |line: &str| {
        let line = line.trim_start_matches(['{', ' ', '\t']).replace(['"', '\'', ' '], "");
        line.starts_with("openapi:3") || line.starts_with("swagger:2")
    };
    // At the top of the file: a spec can be quoted inside another file, further in.
    let top = |l: &str| l.len() - l.trim_start().len() <= if extension == "json" { 4 } else { 0 };
    let yes = start.lines().any(|l| top(l) && versioned(l)) || (extension == "json" && start.lines().count() <= 1 && (start.contains("\"openapi\":\"3") || start.contains("\"swagger\":\"2")));
    yes.then_some(Found::OpenApi)
}

fn name_from(path: &str) -> String {
    let stem = path.rsplit_once('.').map_or(path, |(s, _)| s);
    stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>().trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn finds_specs_and_proposes_a_valid_config() {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in [
            ("api/shop.v1.yaml", "# ours\nopenapi: 3.0.3\npaths: {}\n"),
            ("old.json", "{\n  \"swagger\": \"2.0\"\n}"),
            ("flat.json", "{\"info\":{},\"openapi\":\"3.1.0\"}"),
            ("schema.graphql", "type Query {\n  a: Int\n}"),
            ("client.graphql", "query A { a }"),
            ("other.yaml", "tools:\n  openapi: 3.0\n"),
            ("node_modules/x/openapi.yaml", "openapi: 3.0.3\n"),
            ("build/openapi.yaml", "openapi: 3.0.3\n"),
            (".gitignore", "build\n"),
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let text = discover(dir.path()).unwrap();
        let config = Config::parse(&text, "/r".into()).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        let names: Vec<&str> = config.apis.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["api-shop-v1", "flat", "old", "graphql"]);
    }

    #[test]
    fn nothing_found_is_an_empty_text() {
        assert_eq!(discover(tempfile::tempdir().unwrap().path()).unwrap(), "");
    }
}
