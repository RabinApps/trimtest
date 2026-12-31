#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| planted_fuzz::overflow(data));
