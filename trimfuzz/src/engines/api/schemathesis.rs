//! Gets and runs Schemathesis, which makes up the requests and compares the answers with the spec.
use super::host::{Answer, Host, Seen};
use super::http::to_hex;
use super::proxy::{Proxy, Record, Reported};
use super::secrets::variables;
use super::{Api, Spec};
use crate::engines::Options;
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use trimtest_core::proc::{self, Group};

/// The version that this was tested with, and the last day of the packages that it needs.
pub const VERSION: &str = "4.36.5";
const PACKAGES_UNTIL: &str = "2026-12-31T00:00:00Z";
const HELPER: &str = include_str!("helper.py");
/// The usual checks of Schemathesis that need no opinion: an answer either follows the spec or does not.
const CHECKS: &str = "not_a_server_error,status_code_conformance,content_type_conformance,response_headers_conformance,response_schema_conformance";
/// How long it may go on after its time, to finish a request and write its report.
const GRACE: Duration = Duration::from_secs(20);

/// The Python that has Schemathesis, or why there is none. The same for all targets.
static PYTHON: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// Downloads Schemathesis unless it is there already. The error waits until it is needed: most failures can be replayed
/// without it.
pub fn prepare() {
    PYTHON.get_or_init(|| download().map_err(|e| format!("{e:#}")));
}

fn download() -> Result<PathBuf> {
    // What was fetched before is used without asking anyone, so a second run works without a network, and at once.
    if let Ok(python) = python_with(&["--offline"], Duration::from_secs(60)) {
        return Ok(python);
    }
    python_with(&[], Duration::from_secs(600))
}

fn python_with(options: &[&str], limit: Duration) -> Result<PathBuf> {
    let package = format!("schemathesis=={VERSION}");
    let run = ["uv", "tool", "run", "--from", &package, "--exclude-newer", PACKAGES_UNTIL];
    let argv: Vec<String> = run.iter().chain(options).chain(&["python", "-c", "import schemathesis, sys; print(sys.executable)"]).map(|a| a.to_string()).collect();
    let out = match proc::output_with_timeout(&mut proc::command(&argv, &std::env::temp_dir()), limit) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("fuzzing an API needs `uv`, which fetches Schemathesis {VERSION}. To install it, see https://docs.astral.sh/uv/getting-started/installation/")
        }
        out => out.context("cannot run `uv`")?,
    };
    if !out.status.success() {
        bail!("`uv` could not get Schemathesis {VERSION}:\n{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

/// A folder for one run of Schemathesis. It holds no secret, and is deleted with this.
struct Workplace {
    folder: TempDir,
    python: PathBuf,
}

impl Workplace {
    fn new() -> Result<Workplace> {
        let python = match PYTHON.get() {
            Some(Ok(python)) => python.clone(),
            Some(Err(e)) => bail!("{e}"),
            None => bail!("Schemathesis was not prepared"),
        };
        let folder = tempfile::Builder::new().prefix("trimfuzz-api-").tempdir()?;
        std::fs::write(folder.path().join("trimfuzz_helper.py"), HELPER)?;
        // It also keeps Schemathesis from looking for a config in the folders above. Methods that the spec does not have
        // would test the framework, not the program.
        std::fs::write(folder.path().join("schemathesis.toml"), "hooks = \"trimfuzz_helper\"\n[phases.coverage]\nunexpected-methods = []\n")?;
        Ok(Workplace { folder, python })
    }

    fn command(&self, api: &Api, url: &str) -> Result<Command> {
        let mut command = Command::new(&self.python);
        command.current_dir(self.folder.path()).env("PYTHONPATH", self.folder.path()).env("PYTHONIOENCODING", "utf-8").env("TRIMFUZZ_URL", url).env("NO_PROXY", "*");
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command.env_remove(name).env_remove(name.to_lowercase());
        }
        for (name, _) in std::env::vars_os().filter(|(n, _)| n.to_string_lossy().starts_with("SCHEMATHESIS_")) {
            command.env_remove(name);
        }
        variables(&api.user).chain(variables(&api.other_user)).for_each(|v| {
            command.env_remove(v);
        });
        command.stdout(self.write("out")?).stderr(self.write("err")?).stdin(Stdio::null());
        Ok(command)
    }

    fn write(&self, name: &str) -> Result<File> {
        Ok(File::create(self.folder.path().join(name))?)
    }

    fn read(&self, name: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&std::fs::read(self.folder.path().join(name))?).into_owned())
    }

    /// Leaves the recorded requests for the helper, which sends them again and changes them.
    fn save_recorded(&self, api: &Api, root: &Path) -> Result<()> {
        if let Some(patterns) = &api.har {
            let accepted = super::har::read(root, patterns, &api.url)?.accepted();
            std::fs::write(self.folder.path().join("recorded.json"), accepted.to_string())?;
        }
        Ok(())
    }

    /// Where Schemathesis finds the spec: a file, or a URL that leads through the proxy.
    fn spec(&self, api: &Api, root: &Path, url: &str) -> Result<String> {
        Ok(match api.spec()? {
            Spec::File(file) => root.join(file).to_string_lossy().into_owned(),
            Spec::Url(path) | Spec::Graphql(path) => format!("{url}{path}"),
            Spec::Traffic(patterns) => {
                let file = self.folder.path().join("from-traffic.json");
                std::fs::write(&file, super::har::read(root, patterns, &api.url)?.spec().to_string())?;
                file.to_string_lossy().into_owned()
            }
        })
    }
}

/// Fuzzes the server for `time`.
pub fn fuzz(host: &mut Host, api: &Api, root: &Path, options: &Options, time: Duration, log: BufWriter<File>) -> Result<Record> {
    let work = Workplace::new()?;
    work.save_recorded(api, root)?;
    let patience = host.timeout();
    let mut proxy = Proxy::new(host, Some(log))?;
    let deadline = Instant::now() + time;
    // Left alone, Schemathesis comes to requests that use earlier answers last, which on a slow server is never. They get
    // half of the time. What they do not need goes to more single requests.
    let turns: &[(&str, u32)] = match api.spec()? {
        Spec::Graphql(_) => &[("examples,coverage,fuzzing", 1)],
        _ => &[("examples,coverage,fuzzing", 2), ("stateful", 1), ("fuzzing", 1)],
    };
    for (seed, (phases, share)) in (options.seed..).zip(turns) {
        let left = deadline.saturating_duration_since(Instant::now()) / *share;
        if seed > options.seed && left < Duration::from_secs(2) {
            break;
        }
        let mut command = run(&work, api, root, &proxy.url()?, patience)?;
        command.args(["--phases", phases, "--seed", &seed.to_string(), "--max-time", &left.as_secs().max(1).to_string()]);
        let mut program = Group::spawn(&mut command).context("cannot start Schemathesis")?;
        let status = proxy.serve(&mut program, Instant::now() + left + GRACE)?;
        if proxy.record.lost || proxy.is_stopped() {
            break;
        }
        if *phases == "stateful" && work.read("out")?.contains("Stateful (not applicable)") {
            proxy.record.alone = true;
            continue;
        }
        let record = &proxy.record;
        // 1 means that it found something. A run without a request is not a pass, whatever it says.
        let failed = status.is_some_and(|s| !matches!(s.code(), Some(0 | 1)));
        if failed || record.sent + record.refused == 0 {
            bail!("Schemathesis sent nothing useful:\n{}\n{}", tail(&work.read("out")?), tail(&work.read("err")?));
        }
    }
    let mut record = proxy.record;
    record.spec.operations.retain(|o| !api.exclude.contains(&o.label));
    Ok(record)
}

/// The command that fuzzes, without the phases and the time.
fn run(work: &Workplace, api: &Api, root: &Path, url: &str, patience: Duration) -> Result<Command> {
    let mut command = work.command(api, url)?;
    command.args(["-m", "schemathesis.cli", "--config-file", "schemathesis.toml", "run"]).arg(work.spec(api, root, url)?);
    let checks = if matches!(api.spec()?, Spec::Traffic(_)) { "not_a_server_error" } else { CHECKS };
    command.args(["--checks", checks]);
    // The proxy decides when a request took too long. This is for the proxy itself, which may have to start the server.
    command.args(["--request-timeout", &(patience.as_secs() + 600).to_string(), "--generation-database", "none", "--no-color", "--warnings", "off"]);
    match (api.base_path(), api.spec()?) {
        (_, Spec::Graphql(path)) => drop(command.args(["--url", &format!("{url}{path}")])),
        // The spec says where its paths begin.
        ("", Spec::File(_) | Spec::Url(_)) => drop(command.args(["--origin", url])),
        (base, _) => drop(command.args(["--url", &format!("{url}{base}")])),
    }
    for name in &api.exclude {
        command.args(["--exclude-name", name]);
    }
    Ok(command)
}

/// The failures that the spec sees in one answer.
pub fn judge(host: &mut Host, api: &Api, root: &Path, operation: &str, seen: &Seen) -> Result<Vec<Reported>> {
    let Answer::Got(response) = &seen.answer else { return Ok(Vec::new()) };
    let work = Workplace::new()?;
    let mut proxy = Proxy::new(host, None)?;
    let url = proxy.url()?;
    let question = json!({
        "graphql": matches!(api.spec()?, Spec::Graphql(_)),
        "spec": work.spec(api, root, &url)?,
        "operation": operation,
        "request": { "method": seen.request.method, "body": to_hex(&seen.request.body) },
        "answer": { "status": response.status, "headers": response.headers, "body": to_hex(&response.body) },
    });
    std::fs::write(work.folder.path().join("question"), question.to_string())?;
    let mut command = work.command(api, &url)?;
    command.arg("trimfuzz_helper.py").env("TRIMFUZZ_JUDGE", "1").stdin(File::open(work.folder.path().join("question"))?);
    let mut program = Group::spawn(&mut command).context("cannot start Schemathesis")?;
    let status = proxy.serve(&mut program, Instant::now() + Duration::from_secs(120))?;
    if !status.is_some_and(|s| s.success()) {
        bail!("Schemathesis could not judge the answer:\n{}", tail(&work.read("err")?));
    }
    // A hook of the project's own could print something before it.
    let out = work.read("out")?;
    serde_json::from_str(out.lines().last().unwrap_or_default()).context("the answer of Schemathesis")
}

fn tail(text: &str) -> String {
    let skip = text.trim().chars().count().saturating_sub(3000);
    text.trim().chars().skip(skip).collect()
}
