//! Shared helpers for the device-bound frameworks (Patrol, Maestro, Android instrumented tests).

/// Is an Android device or emulator attached (`adb devices`), or an iOS simulator booted (`xcrun simctl`)?
/// A missing tool counts as "no device": the selected tests are then reported as unrunnable rather than
/// silently dropped, and the runner's own error explains the rest.
pub fn device_available() -> bool {
    let out = |argv: &[&str]| -> String {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        trimtest_core::proc::command(&argv, std::path::Path::new(".")).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default()
    };
    adb_has_device(&out(&["adb", "devices"])) || out(&["xcrun", "simctl", "list", "devices", "booted"]).contains("(Booted)")
}

/// `adb devices` output has one `serial<TAB>state` line per device; only `device` is usable
/// (`offline` and `unauthorized` are not).
pub fn adb_has_device(output: &str) -> bool {
    output.lines().skip(1).any(|l| l.split_whitespace().nth(1) == Some("device"))
}

/// Backslash-escape regex metacharacters (runners that take test paths as patterns).
pub fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_ready_adb_device_counts() {
        assert!(adb_has_device("List of devices attached\nemulator-5554\tdevice\n\n"));
        assert!(!adb_has_device("List of devices attached\n\n"));
        assert!(!adb_has_device("List of devices attached\nABC123\tunauthorized\nXYZ\toffline\n"));
        assert!(!adb_has_device(""));
    }

    #[test]
    fn regex_metacharacters_in_paths_are_escaped() {
        assert_eq!(regex_escape("e2e/a(1).test.js"), "e2e/a\\(1\\)\\.test\\.js");
    }
}
