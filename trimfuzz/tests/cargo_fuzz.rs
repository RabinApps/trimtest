//! trimfuzz must find the bugs planted in tests/fixtures/cargo_fuzz, through nothing but a trimfuzz.toml.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

const CONFIG: &str = "[limits]\ntimeout = 2\nmemory_mb = 700\nmax_input = 2000\n[[cargo_fuzz]]\nname = \"planted\"\nfolder = \"fuzz\"\nseeds = [\"seeds/{target}/*\"]\n";

/// A copy of the fixture, or `None` when cargo-fuzz is missing. All tests share it, because building takes most of the
/// time, so each test has fuzz targets of its own.
fn project() -> Option<&'static Path> {
    static PROJECT: OnceLock<Option<PathBuf>> = OnceLock::new();
    let project = PROJECT.get_or_init(|| {
        if !Command::new("cargo").args(["+nightly", "fuzz", "--version"]).output().is_ok_and(|o| o.status.success()) {
            assert!(std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref() != Ok("1"), "`cargo +nightly fuzz` does not work here");
            return None;
        }
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cargo_fuzz");
        copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cargo_fuzz"), &root);
        std::fs::write(root.join("trimfuzz.toml"), CONFIG).unwrap();
        Some(root)
    });
    if project.is_none() {
        eprintln!("skipped: needs nightly Rust and cargo-fuzz");
    }
    project.as_deref()
}

/// Writes only what changed, so that cargo builds only that again.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let (source, dest) = (entry.as_ref().unwrap().path(), to.join(entry.unwrap().file_name()));
        if source.is_dir() {
            copy(&source, &dest);
        } else if std::fs::read(&dest).ok() != Some(std::fs::read(&source).unwrap()) {
            std::fs::copy(source, dest).unwrap();
        }
    }
}

fn command(root: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
    c.current_dir(root).args(args);
    if !cfg!(target_os = "linux") {
        c.arg("--allow-network");
    }
    c
}

fn text(o: &Output) -> String {
    format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// One fuzz target, without what an earlier test run left.
struct Target {
    root: &'static Path,
    name: String,
}

impl Target {
    fn new(bin: &str) -> Option<Target> {
        let t = Target { root: project()?, name: format!("planted-{bin}") };
        let _ = std::fs::remove_dir_all(t.store());
        Some(t)
    }

    fn store(&self) -> PathBuf {
        self.root.join(".trimfuzz").join(&self.name)
    }

    fn run(&self, args: &[&str]) -> Output {
        command(self.root, args).output().unwrap()
    }

    fn fuzz(&self, seed: &str, time: &str) -> Value {
        let out = self.run(&["fuzz", &self.name, "--json", "--seed", seed, "--jobs", "2", "--time", time]);
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        let failed = !summary[0]["failures"].as_array().unwrap().is_empty();
        assert_eq!(out.status.code(), Some(i32::from(failed)), "{}", text(&out));
        summary[0].clone()
    }

    /// Fuzzes until there are this many failures. A slow computer gets more rounds.
    fn finds(&self, count: usize) -> Vec<Value> {
        let mut summary = Value::Null;
        for seed in ["1", "2", "3", "4", "5"] {
            summary = self.fuzz(seed, "8");
            let failures = self.saved();
            assert!(failures.len() <= count, "one bug is counted twice: {failures:#?}");
            if failures.len() == count {
                assert!(failures.iter().all(|f| f["repeats"] == true), "{failures:#?}");
                return failures;
            }
        }
        panic!("{summary:#}")
    }

    fn saved(&self) -> Vec<Value> {
        let report: Value = serde_json::from_slice(&self.run(&["report", "--format", "json"]).stdout).unwrap();
        report.as_array().unwrap().iter().filter(|f| f["target"] == self.name.as_str()).cloned().collect()
    }

    fn input(&self, failure: &Value) -> Vec<u8> {
        std::fs::read(self.store().join("failures").join(failure["id"].as_str().unwrap()).join("input")).unwrap()
    }

    /// Runs the failure again with the command that it names.
    fn replays(&self, failure: &Value) {
        let replay = failure["replay"].as_str().unwrap();
        let out = self.run(&replay.split(' ').skip(1).collect::<Vec<_>>());
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(String::from_utf8_lossy(&out.stdout).contains(failure["signature"].as_str().unwrap()), "{}", text(&out));
    }

    fn shrinks_to(&self, failure: &Value, least: &[u8]) {
        let out = self.run(&["minimize", &self.name, failure["id"].as_str().unwrap()]);
        assert!(out.status.success(), "{}", text(&out));
        assert_eq!(self.input(failure), least);
        self.replays(failure);
    }
}

fn line_of(code: &str) -> String {
    let source = include_str!("fixtures/cargo_fuzz/fuzz/src/lib.rs");
    format!("src/lib.rs:{}", source.lines().position(|l| l.contains(code)).unwrap() + 1)
}

#[test]
fn finds_a_second_panic_after_the_first_and_counts_each_once() {
    let Some(t) = Target::new("panics") else { return };
    let failures = t.finds(2);
    for (message, least) in [("panic!(\"first", b"a!"), ("panic!(\"second", b"b?")] {
        let signature = format!("panicked at {}", line_of(message));
        let failure = failures.iter().find(|f| f["signature"] == signature.as_str()).unwrap_or_else(|| panic!("{signature}: {failures:#?}"));
        assert_eq!(failure["kind"], "uncaught");
        t.shrinks_to(failure, least);
    }
    let again = t.fuzz("9", "8");
    assert!(again["failures"].as_array().unwrap().iter().all(|f| f["new"] == false), "{again:#}");
}

#[test]
fn finds_a_read_after_the_end_of_an_allocation() {
    let Some(t) = Target::new("bounds") else { return };
    let failure = &t.finds(1)[0];
    assert_eq!(failure["kind"], "sanitizer");
    // The place shows that the stack was turned into places in the code.
    assert_eq!(failure["signature"], format!("heap-buffer-overflow in fuzz/{}", line_of("copy.as_ptr()")));
    let id = failure["id"].as_str().unwrap();
    assert!(t.run(&["minimize", &t.name, id]).status.success());
    let least = t.input(failure);
    assert!(least.len() == 2 && least[0] == b'L' && least[1] > 2, "{least:?}");
    t.replays(failure);
}

#[test]
fn finds_a_hang() {
    let Some(t) = Target::new("hang") else { return };
    let failure = &t.finds(1)[0];
    assert_eq!(failure["kind"], "hang");
    t.shrinks_to(failure, b"zz");
}

/// libFuzzer's own time limit cannot work here, so this shows that trimfuzz has one too, and that the input is not lost.
#[cfg(unix)]
#[test]
fn ends_a_target_whose_own_time_limit_does_not_work() {
    let Some(t) = Target::new("deaf") else { return };
    std::fs::write(t.root.join("deaf.toml"), CONFIG.replace("timeout = 2", "timeout = 1")).unwrap();
    let mut out = t.run(&["--config", "deaf.toml", "fuzz", &t.name, "--time", "5", "--jobs", "1"]);
    for _ in 0..3 {
        if out.status.code() == Some(1) {
            break;
        }
        out = t.run(&["--config", "deaf.toml", "fuzz", &t.name, "--time", "20", "--jobs", "1"]);
    }
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let failure = &t.saved()[0];
    assert_eq!((&failure["kind"], &failure["repeats"]), (&"hang".into(), &true.into()));
    assert!(t.input(failure).starts_with(b"zz"));
}

#[test]
fn finds_runaway_memory() {
    let Some(t) = Target::new("memory") else { return };
    let failure = &t.finds(1)[0];
    assert_eq!(failure["kind"], "memory");
    // Not only once by luck: the input must be saved each time.
    let summary = t.fuzz("7", "6");
    assert!(summary["failures"][0]["times"].as_u64().unwrap() > 0 && !summary["notes"].to_string().contains("could not be saved"), "{summary:#}");
    t.shrinks_to(failure, b"mm");
}

#[test]
fn finds_a_stack_overflow_and_an_abort() {
    let Some(t) = Target::new("overflow") else { return };
    let failure = &t.finds(1)[0];
    assert_eq!((&failure["kind"], &failure["signature"]), (&"sanitizer".into(), &"stack-overflow".into()));
    t.replays(failure);
    let t = Target::new("aborts").unwrap();
    let failure = &t.finds(1)[0];
    assert_eq!((&failure["kind"], &failure["signature"]), (&"crash".into(), &format!("deadly signal in fuzz/{}", line_of("process::abort")).into()));
    t.replays(failure);
}

#[test]
fn a_target_without_a_bug_has_no_failures_and_says_how_much_it_reached() {
    let Some(t) = Target::new("clean") else { return };
    let summary = t.fuzz("1", "4");
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    assert!(summary["runs"].as_u64().unwrap() > 1000, "{summary:#}");
    assert!(summary["notes"].to_string().contains("code edges"), "{summary:#}");
    assert!(summary["notes"].to_string().contains("no example inputs"), "{summary:#}");
    // Four seconds, and not many more: the time limit works.
    assert!(summary["seconds"].as_f64().unwrap() < 15.0, "{summary:#}");
}

#[test]
fn a_target_that_always_fails_ends_early_and_one_that_needs_many_inputs_says_so() {
    let Some(t) = Target::new("always") else { return };
    let started = std::time::Instant::now();
    let summary = t.fuzz("1", "600");
    assert!(started.elapsed().as_secs() < 500);
    assert_eq!(summary["failures"].as_array().unwrap().len(), 1, "{summary:#}");
    assert!(summary["notes"].to_string().contains("empty input"), "{summary:#}");
    let summary = Target::new("state").unwrap().fuzz("1", "3");
    assert_eq!(summary["failures"][0]["repeats"], false, "{summary:#}");
}

#[test]
fn reads_what_the_project_kept_without_changing_it() {
    let Some(t) = Target::new("seeded") else { return };
    let kept = [("fuzz/corpus/seeded/a", "needle-0123456789"), ("fuzz/artifacts/seeded/crash-1", "Needle-9876543210"), ("seeds/seeded/b", "fine")];
    for (file, content) in kept {
        let file = t.root.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    // No fuzzer guesses these inputs, and both must be found: the first one that fails must not hide the other.
    t.finds(2);
    for (file, content) in kept {
        assert_eq!(std::fs::read_to_string(t.root.join(file)).unwrap(), content);
        assert_eq!(std::fs::read_dir(t.root.join(file).parent().unwrap()).unwrap().count(), 1, "{file}");
    }
}

#[cfg(unix)]
#[test]
fn a_signal_stops_the_run_and_the_target() {
    let Some(t) = Target::new("sleeps") else { return };
    let child = command(t.root, &["fuzz", &t.name, "--time", "300", "--jobs", "1"]).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let pid = t.root.join("pid");
    let _ = std::fs::remove_file(&pid);
    // It writes its process id as soon as it runs. Building it takes a while.
    let started = std::time::Instant::now();
    while !std::fs::read_to_string(&pid).is_ok_and(|p| p.ends_with('\n')) {
        assert!(started.elapsed().as_secs() < 600, "it did not start");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let stopped = std::time::Instant::now();
    Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(stopped.elapsed().as_secs() < 20);
    assert!(String::from_utf8_lossy(&out.stdout).contains("planted-sleeps: "), "{}", text(&out));
    assert!(!trimtest_core::proc::pid_alive(std::fs::read_to_string(pid).unwrap().trim().parse().unwrap()));
}

#[test]
fn a_table_stands_for_all_its_targets() {
    let dir = tempfile::tempdir().unwrap();
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cargo_fuzz"), dir.path());
    let found = command(dir.path(), &["discover"]).output().unwrap();
    assert!(found.status.success(), "{}", text(&found));
    let config = String::from_utf8(found.stdout).unwrap();
    assert!(config.contains("[[cargo_fuzz]]") && config.contains("folder = \"fuzz\"") && config.contains("panics"), "{config}");
    // Neither discovering nor reporting builds anything.
    std::fs::write(dir.path().join("trimfuzz.toml"), &config).unwrap();
    let report = command(dir.path(), &["report"]).output().unwrap();
    assert!(report.status.success(), "{}", text(&report));
    assert!(!dir.path().join(".trimfuzz/.build").exists());
    let several = command(dir.path(), &["replay", "fuzz"]).output().unwrap();
    assert_eq!(several.status.code(), Some(2));
    assert!(text(&several).contains("Name one of them") && text(&several).contains("fuzz-panics"), "{}", text(&several));
}

#[test]
fn a_target_that_does_not_build_is_an_error_and_the_others_still_run() {
    let Some(root) = project() else { return };
    // A table of its own, so that this broken crate does not disturb the other tests.
    let source = root.join("broken/targets/hang.rs");
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cargo_fuzz/fuzz"), &root.join("broken"));
    std::fs::write(source, "this is not Rust").unwrap();
    std::fs::write(root.join("broken.toml"), "[[cargo_fuzz]]\nname = \"broken\"\nfolder = \"broken\"\ntargets = [\"hang\", \"always\"]\n").unwrap();
    let out = command(root, &["--config", "broken.toml", "fuzz", "--time", "2", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not build `hang`"), "{}", text(&out));
    let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
    assert_eq!(summary.as_array().unwrap().len(), 1, "{summary:#}");
    assert_eq!(summary[0]["target"], "broken-always");
}

#[test]
fn a_config_that_cannot_work_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cargo_fuzz"), dir.path());
    let command_target = "[[target]]\nname = \"a\"\ncommand = [\"x\"]\ninput = \"stdin\"\n";
    for (config, why) in [
        ("[[cargo_fuzz]]\nname = \"a\"\ntargets = [\"nothing\"]\n".into(), "no fuzz target `nothing`"),
        ("[[cargo_fuzz]]\nname = \"a\"\ntargets = []\n".into(), "`targets` is empty"),
        ("[[cargo_fuzz]]\nname = \"a\"\nfolder = \"elsewhere\"\n".into(), "cannot read"),
        ("[[cargo_fuzz]]\nname = \"a\"\ntoolchain = \"+nightly\"\n".into(), "`toolchain`"),
        ("[[cargo_fuzz]]\nname = \"a\"\nlimits = { runs_per_second = 5 }\n".into(), "`runs_per_second`"),
        ("[[cargo_fuzz]]\nname = \"a\"\nlimits = { timeout = 0 }\n".into(), "`timeout`"),
        ("[[cargo_fuzz]]\nname = \"a\"\n[[cargo_fuzz]]\nname = \"A\"\n".into(), "two `cargo_fuzz` tables"),
        (format!("{command_target}[[cargo_fuzz]]\nname = \"a\"\n"), "also stands for others"),
    ] {
        std::fs::write(dir.path().join("trimfuzz.toml"), &config).unwrap();
        let out = command(dir.path(), &["report"]).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{config}{}", text(&out));
        assert!(text(&out).contains(why), "{config}{}", text(&out));
    }
}
