//! The iOS simulator, through Apple's own `simctl`.
use super::super::tool::{spawn, wait, Output, Running};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A simulator that has just started answers slowly.
const PATIENCE: Duration = Duration::from_secs(120);
const NEEDS_A_MAC: &str = "Fuzzing an iOS app needs a Mac with Xcode: https://developer.apple.com/xcode/";

#[derive(Deserialize)]
struct List {
    /// By the system that they run.
    devices: BTreeMap<String, Vec<Listed>>,
}

#[derive(Debug, Clone, Deserialize)]
struct Listed {
    udid: String,
    name: String,
    state: String,
}

pub struct Simulator {
    pub udid: String,
    pub name: String,
}

/// Where an installed app is on this computer.
pub struct Installed {
    /// The name of its program, which its log and its crash reports carry.
    pub program: String,
    /// Flutter reports errors in Dart only in the log.
    pub flutter: bool,
    /// Capacitor only prints the errors in its web view. That does not reach the log.
    pub capacitor: bool,
}

impl Simulator {
    /// The one with this name or udid, or the only one that runs.
    pub fn find(wanted: Option<&str>) -> Result<Simulator> {
        let out = tool("xcrun", &["simctl", "list", "devices", "--json"]).context(NEEDS_A_MAC)?;
        if !out.ok {
            bail!("cannot list the simulators. {NEEDS_A_MAC}\n{}", out.end());
        }
        let list: List = serde_json::from_str(&out.stdout).context("the list of simulators")?;
        // Other systems, such as watchOS, have simulators too.
        let all = list.devices.into_iter().filter(|(system, _)| system.contains(".iOS-")).flat_map(|(_, d)| d).collect();
        choose(all, wanted).map(|s| Simulator { udid: s.udid, name: s.name })
    }

    pub fn install(&self, app: &Path) -> Result<()> {
        if !app.is_dir() {
            bail!("there is no app at {}. Build the app for the simulator first", app.display());
        }
        let out = self.simctl("install", &[&app.to_string_lossy()])?;
        if !out.ok {
            bail!("cannot install {}:\n{}", app.display(), out.end());
        }
        Ok(())
    }

    pub fn uninstall(&self, bundle_id: &str) -> Result<()> {
        let out = self.simctl("uninstall", &[bundle_id])?;
        if !out.ok {
            bail!("cannot remove {bundle_id} from {}:\n{}", self.name, out.end());
        }
        Ok(())
    }

    /// `None` when the app is not there.
    pub fn installed(&self, bundle_id: &str) -> Result<Option<Installed>> {
        let out = self.simctl("get_app_container", &[bundle_id, "app"])?;
        if !out.ok {
            return Ok(None);
        }
        let folder = PathBuf::from(out.stdout.trim());
        let info = folder.join("Info.plist");
        let program = tool("plutil", &["-extract", "CFBundleExecutable", "raw", "-o", "-", &info.to_string_lossy()])?;
        if !program.ok {
            bail!("cannot read {}:\n{}", info.display(), program.end());
        }
        Ok(Some(Installed { program: program.stdout.trim().into(), flutter: folder.join("Frameworks/Flutter.framework").exists(), capacitor: folder.join("capacitor.config.json").exists() }))
    }

    /// Starts an app, and keeps what it prints until it ends. It prints to a terminal, because to a file it would print
    /// late, and what it still held back would be lost at its end.
    pub fn launch(&self, bundle_id: &str) -> Result<Running> {
        let args = ["simctl", "launch", "--console-pty", "--terminate-running-process", &self.udid, bundle_id];
        spawn("xcrun", &args.map(String::from), &[])
    }

    /// Ends an app. That it does not run is fine.
    pub fn terminate(&self, bundle_id: &str) -> Result<()> {
        self.simctl("terminate", &[bundle_id]).map(|_| ())
    }

    /// The process of an app that runs. Its processes have the numbers that they have on this computer.
    pub fn process(&self, bundle_id: &str) -> Result<Option<u32>> {
        let out = self.simctl("spawn", &["launchctl", "list"])?;
        // `4321  0  UIKitApplication:com.acme.shop[8f1c][rb-legacy]`, with `-` for one that does not run.
        let label = format!("UIKitApplication:{bundle_id}[");
        let line = out.stdout.lines().find(|l| l.split_whitespace().nth(2).is_some_and(|n| n.starts_with(&label)));
        Ok(line.and_then(|l| l.split_whitespace().next()?.parse().ok()))
    }

    /// What a program wrote to the log since this moment, in seconds since 1970. One JSON object for each line.
    pub fn log(&self, program: &str, since: u64) -> Result<Output> {
        let predicate = format!("process == \"{}\"", program.replace('\\', "\\\\").replace('"', "\\\""));
        self.simctl("spawn", &["log", "show", "--style", "ndjson", "--start", &format!("@{since}"), "--predicate", &predicate])
    }

    fn simctl(&self, what: &str, args: &[&str]) -> Result<Output> {
        tool("xcrun", &[&["simctl", what, &self.udid], args].concat())
    }
}

/// Runs one of Apple's tools until it ends.
pub fn tool(program: &str, args: &[&str]) -> Result<Output> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    wait(spawn(program, &args, &[])?, PATIENCE).with_context(|| format!("{program} {}", args.join(" ")))
}

fn choose(all: Vec<Listed>, wanted: Option<&str>) -> Result<Listed> {
    let running = |s: &&Listed| s.state == "Booted";
    let shown = |some: &[&Listed]| some.iter().map(|s| format!("\n  {} ({})", s.name, s.udid)).collect::<String>();
    let of_name: Vec<&Listed> = all.iter().filter(|s| wanted.is_none_or(|w| s.udid.eq_ignore_ascii_case(w) || s.name == w)).collect();
    let ready: Vec<&Listed> = of_name.iter().filter(|s| running(s)).copied().collect();
    match (ready[..].first(), ready.len(), wanted) {
        (Some(one), 1, _) => Ok((*one).clone()),
        (Some(_), _, _) => bail!("several simulators run. Name one by its id in `simulator`:{}", shown(&ready)),
        (None, _, _) if of_name.is_empty() => match wanted {
            Some(w) => bail!("there is no simulator `{w}`. `xcrun simctl list devices` shows those there are"),
            None => bail!("there is no iOS simulator. Xcode installs them under Settings, Components"),
        },
        (None, _, Some(w)) => bail!("the simulator `{w}` does not run. Start it with `xcrun simctl boot \"{}\"`", of_name[0].udid),
        (None, _, None) => bail!("no simulator runs. Start one, for example with `xcrun simctl boot \"{}\"`", of_name[of_name.len() - 1].name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(udid: &str, name: &str, state: &str) -> Listed {
        Listed { udid: udid.into(), name: name.into(), state: state.into() }
    }

    #[test]
    fn takes_the_one_that_is_meant_and_never_guesses() {
        let two = || vec![listed("A", "iPhone 17", "Booted"), listed("B", "iPhone 18", "Shutdown")];
        let error = |all, wanted| choose(all, wanted).unwrap_err().to_string();
        assert_eq!(choose(two(), None).unwrap().udid, "A");
        assert_eq!(choose(two(), Some("iPhone 17")).unwrap().udid, "A");
        assert_eq!(choose(two(), Some("a")).unwrap().udid, "A");
        assert!(error(two(), Some("iPhone 18")).contains("simctl boot \"B\""));
        assert!(error(two(), Some("iPad")).contains("there is no simulator `iPad`"));
        assert!(error(vec![listed("B", "iPhone 18", "Shutdown")], None).contains("simctl boot \"iPhone 18\""));
        assert!(error(vec![], None).contains("Components"));
        let same = vec![listed("A", "iPhone 17", "Booted"), listed("C", "iPhone 17", "Booted")];
        assert!(error(same, Some("iPhone 17")).contains("(C)"));
    }
}
