//! Coverage reports, source maps and the addresses in them.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| trimtest_adapters::fuzzing::reports(text));
