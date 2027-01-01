//! Sees and uses an app the way a screen reader does, through the crate xa11y. Nothing here moves the mouse or presses a
//! key, so a step can only reach the app itself and never another window.
use super::step::{Element, Kind, Step};
use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::time::Duration;
use xa11y::{capture::CaptureOptions, App, AppExt, Error, Role};

/// Longer than any screen that answers needs.
const READ: Duration = Duration::from_secs(3);

/// An element on the screen, to act on.
pub enum Handle {
    Seen(Box<xa11y::Element>),
    #[cfg(target_os = "linux")]
    Flutter(super::flutter::Handle),
}

pub struct Screen {
    app: App,
    #[cfg(target_os = "linux")]
    flutter: Option<super::flutter::Flutter>,
}

pub enum Look {
    Elements(Vec<(Element, Handle)>),
    /// The app does not answer.
    Silent,
    /// The app has no window any more, or is just ending.
    Gone,
}

/// Whether apps can be seen here at all. It must not start a thread: the network is cut off only after it.
pub fn ready() -> Result<()> {
    if !cfg!(target_os = "linux") {
        // On a Mac this says which permission is missing.
        return xa11y::provider().map(|_| ()).context("cannot see the apps on this screen");
    }
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if !set("DISPLAY") && !set("WAYLAND_DISPLAY") {
        bail!("there is no screen: neither DISPLAY nor WAYLAND_DISPLAY is set. Without one, run trimfuzz with `xvfb-run -a`");
    }
    if !set("DBUS_SESSION_BUS_ADDRESS") {
        bail!("there is no session bus, through which apps are seen: DBUS_SESSION_BUS_ADDRESS is not set. Run trimfuzz with `dbus-run-session --`");
    }
    Ok(())
}

impl Screen {
    /// The app of one of these processes, or why it is not there yet.
    pub fn open(processes: &[u32]) -> Result<Result<Screen, String>> {
        let apps = match App::list() {
            // A window does not answer. It can be one that is still starting, or on Windows one of another app.
            Err(e) if silent(&e) => return Ok(Err(e.to_string())),
            apps => apps.context("cannot see the apps on this screen. On Linux this needs the package at-spi2-core")?,
        };
        for app in apps.into_iter().filter(|a| a.pid.is_some_and(|p| processes.contains(&p))) {
            if app.children().is_ok_and(|c| !c.is_empty()) {
                #[cfg(target_os = "macos")]
                app.pid.into_iter().for_each(super::flutter_mac::describe);
                return Ok(Ok(Screen {
                    #[cfg(target_os = "linux")]
                    flutter: app.pid.zip(app.data.raw.get("bus_name").and_then(|n| n.as_str())).and_then(|(process, name)| super::flutter::Flutter::of(process, name, READ)),
                    app,
                }));
            }
        }
        Ok(Err("An Electron app needs the argument --force-renderer-accessibility".into()))
    }

    /// The process that shows it, which need not be the one that was started.
    pub fn process(&self) -> Option<u32> {
        self.app.pid
    }

    /// Everything that a person could use now.
    pub fn look(&self) -> Look {
        #[cfg(target_os = "linux")]
        if let Some(flutter) = &self.flutter {
            return match flutter.look() {
                Ok(all) => Look::Elements(all.into_iter().map(|(e, h)| (e, Handle::Flutter(h))).collect()),
                Err(e) if super::flutter::silent(&e) => Look::Silent,
                Err(_) => Look::Gone,
            };
        }
        let all = match self.app.capture(&CaptureOptions::new().timeout(READ)) {
            Ok(all) => all,
            Err(e) if silent(&e) => return Look::Silent,
            Err(_) => return Look::Gone,
        };
        let root = all.root();
        if let Some(failed) = root.errors.first() {
            return if silent(&failed.error) { Look::Silent } else { Look::Gone };
        }
        // Cut off before it said anything.
        if all.truncated.by_time && all.nodes.len() == 1 {
            return Look::Silent;
        }
        if root.children.is_empty() {
            return Look::Gone;
        }
        // A person cannot use what is behind a dialog that asks for an answer first. The newest one comes last.
        let modal = all.nodes.iter().rposition(|n| n.data().states.modal && n.data().states.visible);
        let within = modal.map_or_else(|| (0..all.nodes.len()).collect(), |at| all.subtree(at));
        // The menu bar of a Mac belongs to the app, and in it is the menu that shuts down the computer.
        let menu_bar: HashSet<usize> =
            if cfg!(target_os = "macos") { all.nodes.iter().filter(|n| n.data().role == Role::MenuBar).flat_map(|n| all.subtree(n.index)).collect() } else { HashSet::new() };
        let found = within.into_iter().filter(|at| !menu_bar.contains(at)).filter_map(|at| element(&all.nodes[at].element).map(|e| (e, Handle::Seen(Box::new(all.nodes[at].element.clone())))));
        Look::Elements(found.collect())
    }
}

/// Whether the app did not answer, or not in time. A Mac says the same about an app that is just ending, which shows soon after.
fn silent(error: &Error) -> bool {
    /// What the system says about it and the crate passes on as it is: `kAXErrorCannotComplete` on a Mac, and `ERROR_TIMEOUT` and
    /// `UIA_E_TIMEOUT` on Windows.
    const TIMEOUTS: &[i32] = if cfg!(target_os = "macos") {
        &[-25204]
    } else if cfg!(windows) {
        &[0x8007_05b4_u32 as i32, 0x8013_1505_u32 as i32]
    } else {
        &[]
    };
    match error {
        Error::Timeout { .. } => true,
        Error::Platform { code, .. } => TIMEOUTS.iter().any(|t| i64::from(*t) == *code),
        _ => false,
    }
}

/// `None` when nothing can be done with it.
fn element(element: &xa11y::Element) -> Option<Element> {
    let data = element.data();
    if !data.states.enabled || !data.states.visible {
        return None;
    }
    let mut kinds: Vec<Kind> = data.actions.iter().filter_map(|a| Kind::of(a)).collect();
    // Some apps offer one thing by two names.
    if kinds.contains(&Kind::Press) {
        kinds.retain(|k| *k != Kind::Toggle);
    }
    if data.states.editable && matches!(data.role, Role::TextField | Role::TextArea | Role::ComboBox) {
        kinds.push(Kind::Type);
    }
    let range = (data.min_value.unwrap_or(0.0), data.max_value.unwrap_or(0.0));
    if matches!(data.role, Role::Slider | Role::SpinButton) && range.0 < range.1 && (range.1 - range.0).is_finite() {
        kinds.push(Kind::Set);
    }
    let name = data.name.clone().or_else(|| data.placeholder.clone()).unwrap_or_default();
    (!kinds.is_empty()).then(|| Element { role: data.role.to_snake_case().into(), name, kinds, range })
}

/// Does the step. Whether it worked shows when the app is looked at again: one that just crashed gives an error here, and
/// so does one that took the element away a moment ago.
pub fn act(handle: &Handle, step: &Step) {
    #[cfg_attr(not(target_os = "linux"), expect(clippy::infallible_destructuring_match, reason = "Linux has one more"))]
    let element = match handle {
        Handle::Seen(element) => element,
        #[cfg(target_os = "linux")]
        Handle::Flutter(handle) => return handle.act(step),
    };
    let _ = match step.kind {
        Kind::Press => element.press(),
        Kind::Toggle => element.toggle(),
        Kind::Select => element.select(),
        Kind::Expand => element.expand(),
        Kind::Collapse => element.collapse(),
        Kind::ShowMenu => element.show_menu(),
        Kind::Increment => element.increment(),
        Kind::Decrement => element.decrement(),
        Kind::Type => element.set_value(step.text.as_deref().unwrap_or_default()),
        Kind::Set => element.set_numeric_value(step.value.unwrap_or_default()),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_when_an_app_did_not_answer() {
        assert!(silent(&Error::timeout(READ)));
        // `ERROR_TIMEOUT` and `UIA_E_TIMEOUT` of Windows, and `kAXErrorCannotComplete` of a Mac. Elsewhere these numbers mean nothing.
        for (code, system) in [(-2_147_023_436, "windows"), (-2_146_233_083, "windows"), (-25204, "macos")] {
            assert_eq!(silent(&Error::platform(code, "")), std::env::consts::OS == system, "{code}");
        }
        // `UIA_E_ELEMENTNOTAVAILABLE`: the window is gone.
        assert!(!silent(&Error::platform(-2_147_220_991, "")));
    }
}
