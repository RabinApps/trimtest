//! The other half of this engine: a UI test in Swift, `runner/Fuzz.swift`, which Apple's XCUITest lets tap and type in any
//! app. It is built on this computer, once for each version of Xcode, and started for every session.
use super::super::tool::{spawn, wait, Running};
use super::simulator::{tool, Simulator};
use crate::store::hash;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SWIFT: &str = include_str!("runner/Fuzz.swift");
const PROJECT: &str = include_str!("runner/project.pbxproj");
const SCHEME: &str = include_str!("runner/TrimfuzzRunner.xcscheme");
/// The app that Xcode makes around the test, by its bundle id.
pub const RUNNER_APP: &str = "dev.trimtest.trimfuzz.runner.xctrunner";
const BUILD_TIME: Duration = Duration::from_secs(15 * 60);

/// One step in the app, as `Fuzz.swift` writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "type")]
    of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<Vec<f64>>,
}

impl Action {
    /// `tap button "Pay"`
    pub fn describe(&self) -> String {
        let words = [Some(self.kind.clone()), self.text.as_ref().map(|t| format!("{t:?} into")), self.of.clone(), self.name.as_ref().map(|n| format!("{n:?}"))];
        words.into_iter().flatten().collect::<Vec<_>>().join(" ")
    }
}

/// The steps as they are saved, one for each line.
pub fn to_lines(actions: &[Action]) -> Vec<u8> {
    actions.iter().map(|a| serde_json::to_string(a).expect("plain data") + "\n").collect::<String>().into_bytes()
}

pub fn from_lines(input: &[u8]) -> Result<Vec<Action>> {
    let text = std::str::from_utf8(input).context("a saved input that is not text")?;
    text.lines().map(|l| serde_json::from_str(l).with_context(|| format!("not a step: {l}"))).collect()
}

/// What the test is to do. `Fuzz.swift` reads it.
#[derive(Debug, Serialize)]
pub struct Plan<'a> {
    pub app: &'a str,
    /// The app was started already, and the test only brings it to the front.
    pub running: bool,
    pub trace: PathBuf,
    pub seed: u64,
    pub count: u32,
    pub seconds: f64,
    pub avoid: &'a [String],
    /// Without them, the test chooses.
    pub actions: Option<&'a [Action]>,
}

/// What the test has written so far.
#[derive(Debug, Default, PartialEq)]
pub struct Trace {
    pub started: bool,
    pub actions: Vec<Action>,
    /// Steps of a replay whose element was not there, by their place.
    pub missed: Vec<usize>,
    /// Times that a step led out of the app.
    pub left: u32,
    /// `done`, `gone`, `time`, or what went wrong.
    pub end: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Line {
    Started(bool),
    Do(Action),
    Missed(usize),
    Left(bool),
    End(String),
}

impl Trace {
    pub fn read(text: &str) -> Trace {
        let mut trace = Trace::default();
        // The last line may be half written.
        for line in text.lines().filter_map(|l| serde_json::from_str(l).ok()) {
            match line {
                Line::Started(yes) => trace.started = yes,
                Line::Do(action) => trace.actions.push(action),
                Line::Missed(at) => trace.missed.push(at),
                Line::Left(yes) => trace.left += u32::from(yes),
                Line::End(how) => trace.end = Some(how),
            }
        }
        trace
    }

    /// The steps that were done.
    pub fn done(&self) -> Vec<Action> {
        self.actions.iter().enumerate().filter(|(at, _)| !self.missed.contains(at)).map(|(_, a)| a.clone()).collect()
    }
}

/// The built test: the file that tells xcodebuild how to start it.
pub struct Runner(PathBuf);

impl Runner {
    pub fn build(simulator: &Simulator) -> Result<Runner> {
        let version = tool("xcodebuild", &["-version"])?;
        if !version.ok {
            bail!("xcodebuild does not work. Install Xcode, not only its command line tools, and open it once:\n{}", version.end());
        }
        let key = hash([SWIFT, PROJECT, SCHEME, &version.stdout].join("\0").as_bytes());
        let cache = cache()?;
        let built = cache.join(format!("ios-runner-{}", &key[..16]));
        if let Some(run) = test_run(&built) {
            return Ok(Runner(run));
        }
        eprintln!("building the test that taps in the app, which takes a minute the first time");
        fs::create_dir_all(&cache).with_context(|| format!("cannot make {}", cache.display()))?;
        let work = tempfile::Builder::new().prefix("ios-build-").tempdir_in(&cache)?;
        let project = work.path().join("TrimfuzzRunner.xcodeproj");
        let schemes = project.join("xcshareddata/xcschemes");
        fs::create_dir_all(&schemes)?;
        fs::write(work.path().join("Fuzz.swift"), SWIFT)?;
        fs::write(project.join("project.pbxproj"), PROJECT)?;
        fs::write(schemes.join("TrimfuzzRunner.xcscheme"), SCHEME)?;
        let args = [
            "build-for-testing".into(),
            "-project".into(),
            text(&project),
            "-scheme".into(),
            "TrimfuzzRunner".into(),
            "-destination".into(),
            destination(simulator),
            "-derivedDataPath".into(),
            text(&work.path().join("out")),
        ];
        let out = wait(spawn("xcodebuild", &args, &[])?, BUILD_TIME)?;
        let products = work.path().join("out/Build/Products");
        if !out.ok || test_run(&products).is_none() {
            let errors: Vec<&str> = out.stdout.lines().chain(out.stderr.lines()).filter(|l| l.contains("error:")).take(8).collect();
            bail!("xcodebuild cannot build the test that taps in the app:\n{}", if errors.is_empty() { out.end() } else { errors.join("\n") });
        }
        // At once, so that a build that is cut off is not taken for a whole one. Another trimfuzz may have been faster.
        if let Err(e) = fs::rename(&products, &built) {
            test_run(&built).with_context(|| format!("cannot write {}: {e}", built.display()))?;
        }
        test_run(&built).map(Runner).context("the test was built and is gone")
    }

    /// Starts one session. `folder` takes what xcodebuild leaves behind.
    pub fn start(&self, simulator: &Simulator, plan: &Path, folder: &Path) -> Result<Running> {
        let args = [
            "test-without-building".into(),
            "-xctestrun".into(),
            text(&self.0),
            "-destination".into(),
            destination(simulator),
            "-derivedDataPath".into(),
            text(folder),
            // It would test on a copy of the simulator, which does not have the app.
            "-parallel-testing-enabled".into(),
            "NO".into(),
        ];
        // xcodebuild takes the prefix off and passes the rest to the test.
        spawn("xcodebuild", &args, &[("TEST_RUNNER_TRIMFUZZ_PLAN", text(plan))])
    }
}

fn cache() -> Result<PathBuf> {
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME") {
        return Ok(PathBuf::from(cache).join("trimfuzz"));
    }
    Ok(super::home()?.join("Library/Caches/trimfuzz"))
}

fn test_run(folder: &Path) -> Option<PathBuf> {
    fs::read_dir(folder).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "xctestrun"))
}

fn destination(simulator: &Simulator) -> String {
    format!("platform=iOS Simulator,id={}", simulator.udid)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_test_writes() {
        let text = concat!(
            "{\"started\":true}\n",
            "{\"do\":{\"kind\":\"tap\",\"name\":\"Pay\",\"type\":\"button\"}}\n{\"missed\":0}\n",
            "{\"left\":true}\n",
            "{\"do\":{\"from\":[0,0.5],\"kind\":\"swipe\",\"to\":[0.9,0.5]}}\n",
            "{\"do\":{\"kind\":\"type\",\"name\":\"\",\"nth\":2,\"text\":\"a\\\"\",\"type\":\"text field\"}}\n",
            "{\"end\":\"gone\"}\n{\"do\":{\"ki"
        );
        let trace = Trace::read(text);
        assert_eq!((trace.started, trace.left, trace.end.as_deref(), &trace.missed[..]), (true, 1, Some("gone"), &[0][..]));
        let done = trace.done();
        assert_eq!(done.iter().map(Action::describe).collect::<Vec<_>>(), ["swipe", "type \"a\\\"\" into text field \"\""]);
        assert_eq!(from_lines(&to_lines(&done)).unwrap(), done);
    }
}
