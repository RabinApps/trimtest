//! `trimtest.toml`.
#![no_main]
use libfuzzer_sys::fuzz_target;
use trimtest_core::config::Config;

fuzz_target!(|text: &str| {
    for windows in [false, true] {
        if let Ok(mut config) = toml::from_str::<Config>(text) {
            config.normalize_separators(windows);
            let _ = config.validate();
        }
    }
});
