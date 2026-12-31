//! Manifests, project files and runner configuration.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| trimtest_adapters::fuzzing::projects(text));
