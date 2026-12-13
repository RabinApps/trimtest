//! `trimtest run --budget` at the process level: the CI refusal and the argument checks happen before any project
//! is read, so these need no test runner installed.
use std::process::Command;

fn tm(d: &std::path::Path, args: &[&str], ci: Option<&str>) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_trimtest"));
    c.arg("--root").arg(d).args(args).env_remove("CI");
    if let Some(v) = ci {
        c.env("CI", v);
    }
    c.output().unwrap()
}

fn err(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn budget_under_ci_without_ack_exits_2_before_anything_runs() {
    let d = tempfile::tempdir().unwrap();
    let o = tm(d.path(), &["run", "--budget", "10m"], Some("true"));
    assert_eq!(o.status.code(), Some(2), "{}", err(&o));
    assert!(err(&o).contains("--budget-ack"), "{}", err(&o));
    assert!(!d.path().join(".trimtest").exists(), "a refused run must not write anything");
}

#[test]
fn budget_under_ci_with_ack_gets_past_the_refusal() {
    let d = tempfile::tempdir().unwrap();
    let o = tm(d.path(), &["run", "--budget", "10m", "--budget-ack"], Some("true"));
    assert!(!err(&o).contains("refused under CI"), "{}", err(&o));
}

#[test]
fn budget_outside_ci_needs_no_ack() {
    let d = tempfile::tempdir().unwrap();
    let o = tm(d.path(), &["run", "--budget", "10m"], None);
    assert!(!err(&o).contains("refused under CI"), "{}", err(&o));
}

#[test]
fn a_zero_or_garbage_budget_is_a_usage_error() {
    let d = tempfile::tempdir().unwrap();
    for bad in ["0", "soon"] {
        let o = tm(d.path(), &["run", "--budget", bad], None);
        assert_eq!(o.status.code(), Some(2), "{bad}: {}", err(&o));
        assert!(err(&o).contains("--budget"), "{bad}: {}", err(&o));
    }
}

#[test]
fn budget_ack_means_nothing_without_a_budget() {
    let d = tempfile::tempdir().unwrap();
    let o = tm(d.path(), &["run", "--budget-ack"], Some("true"));
    assert_eq!(o.status.code(), Some(2), "{}", err(&o));
}
