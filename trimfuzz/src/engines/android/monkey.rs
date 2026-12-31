//! What monkey is asked to do, and what it says about how that went.
//! Options: <https://developer.android.com/studio/test/other-testing-tools/monkey>. Output: AOSP `Monkey.java`.
use serde::{Deserialize, Serialize};

/// The share of each kind of event, in percent. Together they are 100, or monkey does not start.
///
/// monkey's own shares were made for phones with a trackball and keys. No system keys, which can call someone, and no "any
/// other event", which presses every key there is. Folding and permission changes stay at none too.
const SHARES: &[(&str, u8)] = &[
    ("--pct-touch", 60),
    ("--pct-motion", 20),
    ("--pct-pinchzoom", 3),
    ("--pct-rotation", 2),
    ("--pct-nav", 2),
    ("--pct-majornav", 8),
    ("--pct-appswitch", 5),
    ("--pct-trackball", 0),
    ("--pct-syskeys", 0),
    ("--pct-anyevent", 0),
    ("--pct-flip", 0),
];

/// The input of one round: all that monkey needs to make the same events again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Round {
    /// Never 0, which monkey takes for "any".
    pub seed: u32,
    pub events: u32,
    pub throttle_ms: u32,
}

/// Starts the line that tells which process monkey is.
pub const PROCESS: &str = "trimfuzz-process ";

impl Round {
    /// For the device's shell. The package holds nothing that means something to a shell: the config was checked.
    pub fn command(&self, package: &str) -> String {
        let shares: Vec<String> = SHARES.iter().map(|(option, share)| format!("{option} {share}")).collect();
        // monkey takes the place of the shell, and so its process number. It ignores the end of the connection, on purpose
        // (AOSP `cmds/monkey/monkey.sh`), so the number is what ends it.
        format!("echo {PROCESS}$$; exec monkey -p {package} -s {} --throttle {} {} -v {}", self.seed, self.throttle_ms, shares.join(" "), self.events)
    }

    /// Seconds that it takes at most, unless something is stuck. Each event can be followed by a pause, and a report about
    /// an app that does not respond takes long.
    pub fn seconds(&self) -> u64 {
        u64::from(self.events) * u64::from(self.throttle_ms) / 1000 + 90
    }
}

pub fn process(stdout: &str) -> Option<u32> {
    stdout.lines().find_map(|l| l.strip_prefix(PROCESS)).and_then(|n| n.trim().parse().ok())
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub events: u64,
    /// The app came to the front.
    pub entered: bool,
    /// How often monkey kept the device from leaving the app.
    pub kept_in: u64,
    /// Why it could not go on, when that is not a crash.
    pub error: Option<String>,
}

impl Report {
    pub fn read(output: &str, package: &str) -> Report {
        let mut report = Report::default();
        for line in output.lines().map(str::trim) {
            let number = |after: &str| line.split_once(after).and_then(|(_, n)| n.trim().parse::<u64>().ok());
            if let Some(n) = number("Events injected: ").or_else(|| number("// Sending event #")) {
                report.events = report.events.max(n);
            }
            let comes = line
                .strip_prefix("// activityResuming(")
                .and_then(|l| l.strip_suffix(')'))
                .or_else(|| line.strip_prefix("// Allowing start of ").and_then(|l| l.rsplit_once(" in package ")).map(|(_, p)| p));
            report.entered |= comes == Some(package);
            report.kept_in += u64::from(line.starts_with("// Rejecting start of "));
            // The first says most. The last ones only say that it ended.
            if report.error.is_none() && (line.starts_with("** Error") || line.starts_with("** No activities") || line.starts_with("** Failed")) {
                report.error = Some(line.trim_start_matches("** ").to_string());
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shares_are_a_whole() {
        assert_eq!(SHARES.iter().map(|(_, s)| u32::from(*s)).sum::<u32>(), 100);
    }

    /// Written after `Monkey.java`, not recorded.
    #[test]
    fn reads_how_a_round_went() {
        let text = "trimfuzz-process 4242\n:Monkey: seed=7 count=300\n:AllowPackage: com.acme.shop\n:Switch: #Intent;component=com.acme.shop/.Main;end\n    // Allowing start of Intent { cmp=com.acme.shop/.Main } in package com.acme.shop\n    // activityResuming(com.acme.shop)\n    // Rejecting start of Intent { act=android.intent.action.VIEW } in package com.android.chrome\n    // Sending event #100\nEvents injected: 143\n";
        assert_eq!(process(text), Some(4242));
        assert_eq!(Report::read(text, "com.acme.shop"), Report { events: 143, entered: true, kept_in: 1, error: None });
        let text = "** No activities found to run, monkey aborted.\n";
        assert_eq!(Report::read(text, "com.acme.shop"), Report { error: Some("No activities found to run, monkey aborted.".into()), ..Report::default() });
    }
}
