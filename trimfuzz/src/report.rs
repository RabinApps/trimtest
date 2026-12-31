//! Shows saved failures as text, JSON, a web page, or SARIF for code scanning.
use crate::store::Saved;
use clap::ValueEnum;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Text,
    Json,
    /// One page without scripts or outside files
    Html,
    /// SARIF 2.1.0, which GitHub code scanning and many editors read
    Sarif,
}

/// `config` is the config file as the user named it, and `text` what it holds.
pub fn render(failures: &[Saved], format: Format, config: &str, text: &str) -> String {
    match format {
        Format::Text => plain(failures),
        Format::Json => pretty(&json!(failures)),
        Format::Html => page(failures),
        Format::Sarif => pretty(&sarif(failures, config, text)),
    }
}

fn pretty(value: &Value) -> String {
    format!("{value:#}\n")
}

fn plain(failures: &[Saved]) -> String {
    let lines = failures.iter().map(|f| line(f, &f.target));
    std::iter::once(format!("{} saved failures\n", failures.len())).chain(lines).collect()
}

/// One failure in two lines, with a note about it.
pub fn line(f: &Saved, note: &str) -> String {
    let once = if f.repeats { "" } else { ", did not repeat" };
    format!("  {} ({note}{once}): {}\n    {} bytes, {} ms. Run it again: {}\n", f.id, f.failure.signature, f.size, f.ms, f.replay)
}

/// Results are placed in the config, at the target: a failure of a running program seldom names a line of its source.
fn sarif(failures: &[Saved], config: &str, text: &str) -> Value {
    let line_of = |target: &str| {
        let quoted = |l: &str| l.contains(&format!("\"{target}\"")) || l.contains(&format!("'{target}'"));
        text.lines().position(quoted).map_or(1, |n| n + 1)
    };
    let rules: BTreeMap<&str, Value> = failures.iter().map(|f| f.failure.kind.name()).map(|k| (k, json!({ "id": k, "shortDescription": { "text": format!("trimfuzz: {k}") } }))).collect();
    let results: Vec<Value> = failures
        .iter()
        .map(|f| {
            json!({
                "ruleId": f.failure.kind.name(),
                // One that did not repeat may not be the program's fault.
                "level": if f.repeats { "error" } else { "warning" },
                "message": { "text": format!("{}: {}. Run it again: {}", f.target, f.failure.signature, f.replay) },
                "locations": [{ "physicalLocation": { "artifactLocation": { "uri": config.replace('\\', "/") }, "region": { "startLine": line_of(&f.target) } } }],
                "partialFingerprints": { "trimfuzz/v1": format!("{}/{}", f.target, f.id) },
            })
        })
        .collect();
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": { "name": "trimfuzz", "version": env!("CARGO_PKG_VERSION"), "informationUri": env!("CARGO_PKG_REPOSITORY"), "rules": rules.into_values().collect::<Vec<_>>() } },
            "results": results,
        }],
    })
}

const STYLE: &str = "
:root { color-scheme: light dark; }
body { font: 16px/1.5 system-ui, sans-serif; max-width: 60rem; margin: 2rem auto; padding: 0 1rem; }
details { border: 1px solid #8886; border-radius: 8px; margin: .75rem 0; padding: .75rem 1rem; }
summary { cursor: pointer; overflow-wrap: anywhere; }
code, pre { font: 14px/1.5 ui-monospace, monospace; }
pre { overflow-x: auto; background: #8882; border-radius: 6px; padding: .75rem; }";

fn page(failures: &[Saved]) -> String {
    let title = match failures.len() {
        0 => "No saved failures".to_string(),
        1 => "1 saved failure".to_string(),
        n => format!("{n} saved failures"),
    };
    let mut out = format!("<!doctype html>\n<html lang=\"en\">\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width\">\n<title>trimfuzz: {title}</title>\n<style>{STYLE}\n</style>\n<h1>{title}</h1>\n");
    let mut target = "";
    for f in failures {
        if f.target != target {
            target = &f.target;
            let _ = writeln!(out, "<h2>{}</h2>", escaped(target));
        }
        let _ = writeln!(
            out,
            "<details>\n<summary><strong>{}</strong>: {}{}</summary>\n<p>{} bytes, {} ms. Run it again:</p>\n<pre>{}</pre>\n<p>What it wrote:</p>\n<pre>{}</pre>\n</details>",
            f.failure.kind.name(),
            escaped(&f.failure.signature),
            if f.repeats { "" } else { " (did not repeat)" },
            f.size,
            f.ms,
            escaped(&f.replay),
            escaped(&f.output)
        );
    }
    out + "</html>\n"
}

/// A program's output can hold the input we gave it, and so any markup.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::{Failure, Kind};

    fn failure() -> Saved {
        let failure = Failure { kind: Kind::Uncaught, signature: "panicked at <b>.rs:1".into() };
        Saved { id: "uncaught-1".into(), target: "two".into(), failure, repeats: true, size: 3, ms: 4, output: "<script>alert(1)</script>".into(), replay: "trimfuzz replay two uncaught-1".into() }
    }

    #[test]
    fn a_page_shows_what_a_program_wrote_and_never_runs_it() {
        let page = render(&[failure()], Format::Html, "", "");
        assert!(page.contains("&lt;script&gt;alert(1)") && page.contains("&lt;b&gt;"), "{page}");
        assert!(!page.contains("<script") && !page.contains("<b>"), "{page}");
    }

    #[test]
    fn sarif_points_at_the_target_in_the_config() {
        let config = "[[target]]\nname = \"one\"\n[[target]]\nname = \"two\"\n";
        let sarif: Value = serde_json::from_str(&render(&[failure()], Format::Sarif, "a\\trimfuzz.toml", config)).unwrap();
        let run = &sarif["runs"][0];
        assert_eq!(run["results"][0]["ruleId"], run["tool"]["driver"]["rules"][0]["id"]);
        let place = &run["results"][0]["locations"][0]["physicalLocation"];
        assert_eq!((&place["artifactLocation"]["uri"], &place["region"]["startLine"]), (&json!("a/trimfuzz.toml"), &json!(4)));
    }
}
