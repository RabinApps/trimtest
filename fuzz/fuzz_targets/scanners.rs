//! Source that is read without a grammar: SQL, Ruby, PHP, C and C++.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| trimtest_adapters::fuzzing::scanners(text));
