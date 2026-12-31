//! Reads a program's `--help` and proposes targets for it.
use regex::Regex;
use std::fmt::Write;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;
use trimtest_core::proc;

static FLAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)(?:^|[\s,\[|])(--?[A-Za-z][\w-]*)").expect("a valid pattern"));
/// Two spaces, a word, and two more before its description: how most tools list their subcommands.
static SUBCOMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^ {2,6}([a-z][a-z0-9-]+)(?:, \w+)*(?: {2,}|\t)\S").expect("a valid pattern"));

/// The flags and subcommands that a help text names, in order.
pub fn words(help: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let flags = FLAG.captures_iter(help).map(|c| c[1].to_string());
    for w in SUBCOMMAND.captures_iter(help).map(|c| c[1].to_string()).chain(flags) {
        if !words.contains(&w) {
            words.push(w);
        }
    }
    words
}

/// Config for a command, to be read and changed by a person before anything runs.
pub fn propose(command: &[String], help: &str) -> String {
    let name: String = Path::new(&command[0]).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name: String = std::iter::once(name).chain(command[1..].iter().cloned()).collect::<Vec<_>>().join("-");
    let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let list = |items: &[String]| serde_json::to_string(items).expect("strings");
    let mut out = String::new();
    let _ = write!(
        out,
        "[[target]]\nname = \"{name}-args\"\ncommand = {}\ninput = \"args\"\ndictionary = {}\n\n\
         # Keep this only if the program reads its standard input, and add example inputs.\n\
         [[target]]\nname = \"{name}-stdin\"\ncommand = {}\ninput = \"stdin\"\n# seeds = [\"examples/*\"]\n",
        list(command),
        list(&words(help)),
        list(command)
    );
    out
}

pub fn help_of(command: &[String], dir: &Path) -> anyhow::Result<String> {
    let argv: Vec<String> = command.iter().cloned().chain(["--help".to_string()]).collect();
    let out = proc::output_with_timeout(&mut proc::command(&argv, dir), Duration::from_secs(10))?;
    // Some tools print their help as an error.
    Ok([out.stdout, out.stderr].iter().map(|b| String::from_utf8_lossy(b)).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    const HELP: &str = "Usage: tool [OPTIONS] <COMMAND>\n\nCommands:\n  run     Run it\n  show-all  Show\n\nOptions:\n  -v, --verbose   Say more\n      --base <REF>  A well-known ref\n";

    #[test]
    fn finds_flags_and_subcommands_and_no_other_words() {
        assert_eq!(words(HELP), ["run", "show-all", "-v", "--verbose", "--base"]);
    }

    #[test]
    fn what_it_proposes_is_a_valid_config() {
        let text = propose(&["./bin/my tool.exe".into(), "run".into()], HELP);
        let c = Config::parse(&text, "/r".into()).unwrap();
        assert_eq!(c.targets[0].name, "mytool-run-args");
        assert_eq!(c.targets[0].dictionary.len(), 5);
    }
}
