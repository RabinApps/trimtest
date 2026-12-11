//! `trimtest explain | head` closes the pipe early. That ends the command quietly, it does not panic (issue #63).
#![cfg(unix)]

use std::process::{Command, Stdio};

#[test]
fn a_reader_that_stops_early_does_not_cause_a_panic() {
    let d = tempfile::tempdir().unwrap();
    for args in [&["schema"][..], &["select"], &["explain", "nothing.rs"]] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trimtest")).args(args).current_dir(d.path()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }
}
