//! A minimal mock adapter for unit tests.
//!
//! The `select.rs` tests stay adapter-free: this file (compiled only for tests, see the
//! `#[cfg(test)] mod mock;` in `lib.rs`) provides the smallest `Adapter` implementation
//! the selection pipeline needs to exercise the source-mention link rules.

use crate::{Adapter, Command, Extracted, Index};

pub struct Mock;

impl Adapter for Mock {
    fn name(&self) -> String {
        "mock".into()
    }
    fn root(&self) -> &str {
        ""
    }
    fn owns(&self, rel: &str) -> bool {
        rel.ends_with(".py")
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        crate::hash_str(src)
    }
    fn extract(&self, rel: &str, _src: &str) -> Extracted {
        Extracted { imports: vec![], provides: vec![], is_test: rel.starts_with("test_"), reads: vec![] }
    }
    fn resolve(&self, _from: &str, _spec: &str, _idx: &Index) -> Vec<String> {
        vec![]
    }
    fn full_run_triggers(&self) -> Vec<String> {
        vec![]
    }
    fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
        vec![]
    }
}
