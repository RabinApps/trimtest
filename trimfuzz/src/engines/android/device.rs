//! One device or emulator, and what trimfuzz changes on it for as long as it fuzzes.
use super::super::tool::{Output, Running};
use super::adb::Adb;
use anyhow::{bail, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const COMMAND: Duration = Duration::from_secs(60);
const INSTALL: Duration = Duration::from_secs(300);
const OFFLINE: Duration = Duration::from_secs(20);
/// How long a stopped monkey may take to say which process it is.
const NAME_ITSELF: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct Device {
    adb: Adb,
    pub serial: String,
}

/// `adb` calls an emulator `emulator-<port>` (<https://developer.android.com/tools/adb#devicestatus>).
fn is_emulator(serial: &str) -> bool {
    serial.starts_with("emulator-")
}

/// Picks the device to use from what `adb devices` printed.
fn choose(devices: &str, serial: Option<&str>, allow_physical: bool) -> Result<String> {
    let all: Vec<(&str, &str)> = devices.lines().filter_map(|l| l.split_once('\t')).map(|(serial, state)| (serial.trim(), state.trim())).collect();
    let listed = || all.iter().map(|(serial, state)| format!("{serial} ({state})")).collect::<Vec<_>>().join(", ");
    let ready: Vec<&str> = all.iter().filter(|(_, state)| *state == "device").map(|(serial, _)| *serial).collect();
    let chosen = match serial {
        Some(wanted) => match ready.iter().find(|s| **s == wanted) {
            Some(found) => found,
            None => bail!("device {wanted} is not ready. adb lists: {}", if all.is_empty() { "none".into() } else { listed() }),
        },
        None => {
            let (emulators, physical): (Vec<&str>, Vec<&str>) = ready.iter().partition(|s| is_emulator(s));
            // A device that is not allowed is still chosen here, so that the error below names it.
            match if emulators.is_empty() { &physical[..] } else { &emulators[..] } {
                [] if all.is_empty() => bail!("no device is connected. Start an emulator: `emulator -avd <name>`, or use Android Studio"),
                [] => bail!("no device is ready. adb lists: {}", listed()),
                [one] => return allowed(one, allow_physical),
                more => bail!("there are several devices: {}. Say which one with `serial`", more.join(", ")),
            }
        }
    };
    allowed(chosen, allow_physical)
}

fn allowed(serial: &str, allow_physical: bool) -> Result<String> {
    if !is_emulator(serial) && !allow_physical {
        bail!(
            "{serial} looks like a real device, not an emulator. Random taps can call, buy, send and delete. \
             Use an emulator, or set `allow_physical = true` for a device that holds nothing of value"
        );
    }
    Ok(serial.to_string())
}

impl Device {
    pub fn find(serial: Option<&str>, allow_physical: bool) -> Result<Device> {
        let adb = Adb::start()?;
        let devices = adb.run(&["devices"], COMMAND)?;
        if !devices.ok {
            bail!("`adb devices` failed:\n{}", devices.end());
        }
        let device = Device { serial: choose(&devices.stdout, serial, allow_physical)?, adb };
        if device.shell("getprop sys.boot_completed")?.stdout.trim() != "1" {
            bail!("{} is still starting. Try again in a moment", device.serial);
        }
        Ok(device)
    }

    pub fn is_emulator(&self) -> bool {
        is_emulator(&self.serial)
    }

    /// Runs a line in the device's shell.
    pub fn shell(&self, line: &str) -> Result<Output> {
        self.adb.run(&["-s", &self.serial, "shell", line], COMMAND)
    }

    /// Keeps the app's data when it is there already, and also takes an app that is marked as only for tests.
    pub fn install(&self, apk: &Path) -> Result<()> {
        if !apk.is_file() {
            bail!("`apk`: there is no file {}. Build the app first", apk.display());
        }
        let out = self.adb.run(&["-s", &self.serial, "install", "-r", "-t", &apk.to_string_lossy()], INSTALL)?;
        // Old versions of adb say that it failed and end well.
        if !out.ok || !out.stdout.contains("Success") {
            bail!("cannot install {}:\n{}", apk.display(), out.end());
        }
        Ok(())
    }

    pub fn has(&self, package: &str) -> Result<bool> {
        Ok(self.shell(&format!("pm path {package}"))?.stdout.contains("package:"))
    }

    /// Starts monkey. It is ended on the device when the result is dropped.
    pub fn monkey(&self, command: &str) -> Result<Monkey<'_>> {
        Ok(Monkey { device: self, running: self.adb.spawn(&["-s", &self.serial, "shell", command])? })
    }

    /// The device's log from the line that holds `mark`, or from `since` when the mark has been pushed out of the log.
    pub fn log(&self, mark: &str, since: &str) -> Result<String> {
        let out = self.adb.run(&["-s", &self.serial, "logcat", "-d", "-v", "threadtime", "-b", "main,system,crash", "-T", since], COMMAND)?;
        if !out.ok {
            bail!("cannot read the log of {}:\n{}", self.serial, out.end());
        }
        Ok(out.stdout.split_once(mark).map_or(out.stdout.as_str(), |(_, after)| after).to_string())
    }
}

pub struct Monkey<'a> {
    device: &'a Device,
    running: Running,
}

impl Monkey<'_> {
    /// Waits for its end, and ends it when asked to stop or at `deadline`. `true` when it came to its own end.
    pub fn wait(&mut self, deadline: Instant, stop: &AtomicBool) -> Result<bool> {
        while self.running.ended()?.is_none() {
            if stop.load(Ordering::SeqCst) || Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(true)
    }

    /// Ends it if it still runs, and gives what it wrote.
    pub fn end(&mut self) -> Result<Output> {
        let started = Instant::now();
        let process = loop {
            let process = super::monkey::process(&self.running.output(true)?.stdout);
            if process.is_some() || self.running.ended()?.is_some() || started.elapsed() > NAME_ITSELF {
                break process;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // On the device first: without the connection, monkey would go on. Its number may belong to another process by
        // now, so look at the name.
        if let Some(p) = process {
            self.device.shell(&format!("if grep -q monkey /proc/{p}/cmdline 2>/dev/null; then kill -9 {p}; fi"))?;
        }
        self.running.kill_if_running()?;
        self.running.output(true)
    }
}

impl Drop for Monkey<'_> {
    fn drop(&mut self) {
        if !matches!(self.running.ended(), Ok(Some(_))) {
            let _ = self.end();
        }
    }
}

/// Keeps the device offline and the app in front. Everything is put back when this is dropped.
pub struct Fence<'a> {
    device: &'a Device,
    offline: bool,
    /// Commands that set the screen's rotation to what it was. monkey locks it, and leaves it locked when it is ended.
    rotation: Vec<String>,
    /// The bars could not be locked, on an older Android.
    pub open_bars: bool,
}

impl<'a> Fence<'a> {
    pub fn put_up(device: &'a Device, offline: bool, stop: &AtomicBool) -> Result<Fence<'a>> {
        let mut fence = Fence { device, offline: false, rotation: Vec::new(), open_bars: true };
        if offline {
            fence.go_offline(stop)?;
        }
        for setting in ["accelerometer_rotation", "user_rotation"] {
            let value = device.shell(&format!("settings get system {setting}"))?.stdout;
            if let Ok(value) = value.trim().parse::<u8>() {
                fence.rotation.push(format!("settings put system {setting} {value}"));
            }
        }
        // AOSP `StatusBarShellCommand.java`. A swipe from the top would reach the quick settings, and with them the network.
        fence.open_bars = !device.shell("cmd statusbar send-disable-flag statusbar-expansion home recents search")?.ok;
        Ok(fence)
    }

    /// The network that trimfuzz cut off is this computer's. The device has its own.
    fn go_offline(&mut self, stop: &AtomicBool) -> Result<()> {
        const ALLOW: &str = "If the app may use the network, for example because it talks only to a test server, pass --allow-network";
        let device = self.device;
        let mut wait = OFFLINE;
        // Over a network, this would also end the connection to the device.
        if device.serial.contains(':') || device.serial.contains("._tcp") {
            bail!("{} is connected over a network, so trimfuzz cannot take it offline. {ALLOW}", device.serial);
        }
        if device.shell("settings get global airplane_mode_on")?.stdout.trim() != "1" {
            // Before the command, which can work and still report an error.
            self.offline = true;
            // From Android 11 on: AOSP `ConnectivityService.java`, `ShellCmd`.
            if !device.shell("cmd connectivity airplane-mode enable")?.ok {
                wait = Duration::ZERO;
            }
        }
        let started = Instant::now();
        while !device.shell("dumpsys connectivity")?.stdout.lines().any(|l| l.trim() == "Active default network: none") {
            if stop.load(Ordering::SeqCst) {
                bail!("stopped");
            }
            if started.elapsed() > wait {
                bail!("{} does not go offline with airplane mode, which needs Android 11 or newer. {ALLOW}", device.serial);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(())
    }
}

impl Drop for Fence<'_> {
    fn drop(&mut self) {
        let put_back = |line: &str| {
            if !self.device.shell(line).is_ok_and(|o| o.ok) {
                eprintln!("trimfuzz: could not put back a setting of {}. Run: adb -s {} shell {line}", self.device.serial, self.device.serial);
            }
        };
        if !self.open_bars {
            put_back("cmd statusbar send-disable-flag none");
        }
        self.rotation.iter().for_each(|line| put_back(line));
        if self.offline {
            put_back("cmd connectivity airplane-mode disable");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_an_emulator_and_refuses_a_real_device() {
        let devices = |lines: &str| format!("List of devices attached\n{lines}\n");
        let pick = |lines: &str, serial, physical| choose(&devices(lines), serial, physical).map_err(|e| e.to_string());
        assert_eq!(pick("R58M123\tdevice\nemulator-5554\tdevice\n", None, true).unwrap(), "emulator-5554");
        assert_eq!(pick("R58M123\tdevice\n", None, true).unwrap(), "R58M123");
        assert_eq!(pick("emulator-5554\tdevice\nemulator-5556\tdevice\n", Some("emulator-5556"), false).unwrap(), "emulator-5556");
        for (lines, serial, why) in [
            ("", None, "no device is connected"),
            ("R58M123\tdevice\n", None, "allow_physical"),
            ("R58M123\tdevice\nemulator-5554\tdevice\n", Some("R58M123"), "allow_physical"),
            ("R58M123\tunauthorized\n", None, "R58M123 (unauthorized)"),
            ("emulator-5554\toffline\nR58M123\tdevice\n", Some("emulator-5554"), "emulator-5554 (offline)"),
            ("emulator-5554\tdevice\nemulator-5556\tdevice\n", None, "`serial`"),
        ] {
            let e = pick(lines, serial, false).unwrap_err();
            assert!(e.contains(why), "{lines}: {e}");
        }
    }
}
