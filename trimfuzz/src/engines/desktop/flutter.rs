//! Sees and uses a Flutter app on Linux, on the bus for assistive technology.
//!
//! xa11y 0.17 cannot: it asks every element where it is, and a Flutter app then waits 25 seconds for an answer from itself
//! (`atk_component_get_extents` on the socket that holds its content). It also leaves out the names that Flutter gives its
//! actions. So only what a step needs is read here.
use super::step::{Element, Kind, Step};
use serde::de::DeserializeOwned;
use std::time::{Duration, Instant};
use zbus::blocking::{connection::Builder, Connection};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Type};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
/// Bits of the states of an element, from `atspi-constants.h`.
const EDITABLE: u32 = 7;
const ENABLED: u32 = 8;
const FOCUSED: u32 = 12;
const SENSITIVE: u32 = 24;
const VISIBLE: u32 = 30;
/// How long a field may take to get the cursor.
const FOCUS: Duration = Duration::from_secs(1);
/// More than Flutter has for one element.
const ACTIONS: i32 = 40;
/// More than any window should have.
const ELEMENTS: usize = 5000;

/// The name of a program on the bus, and the path of something in it.
type Place = (String, OwnedObjectPath);

pub struct Flutter {
    bus: Connection,
    root: Place,
}

/// An element, and the number of each of its actions.
pub struct Handle {
    bus: Connection,
    place: Place,
    actions: Vec<(Kind, i32)>,
}

impl Flutter {
    /// The app of this process, which has this name on the bus. `None` when it is not made with Flutter.
    pub fn of(process: u32, name: &str, answer: Duration) -> Option<Flutter> {
        std::fs::read_to_string(format!("/proc/{process}/maps")).ok().filter(|m| m.contains("libflutter_linux_gtk.so"))?;
        let session = Builder::session().ok()?.method_timeout(answer).build().ok()?;
        let address: String = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &()).ok()?.body().deserialize().ok()?;
        let bus = Builder::address(address.as_str()).ok()?.method_timeout(answer).build().ok()?;
        Some(Flutter { bus, root: (name.to_string(), OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root").ok()?) })
    }

    /// Everything that a person could use now. What is behind a dialog is not there: Flutter leaves it out.
    pub fn look(&self) -> zbus::Result<Vec<(Element, Handle)>> {
        let mut found = Vec::new();
        let mut next = vec![self.root.clone()];
        let mut seen = 0;
        while let Some(place) = next.pop() {
            seen += 1;
            if seen > ELEMENTS {
                break;
            }
            // Something can go away while the rest is read. An app that does not answer is another matter.
            match self.element(&place) {
                Err(e) if silent(&e) || place == self.root => return Err(e),
                Err(_) => continue,
                Ok(element) => found.extend(element),
            }
            let children: Vec<Place> = match ask(&self.bus, &place, ACCESSIBLE, "GetChildren", &()) {
                Err(e) if silent(&e) || place == self.root => return Err(e),
                children => children.unwrap_or_default(),
            };
            // In the order of the screen, because the last one is taken first.
            next.extend(children.into_iter().rev());
        }
        Ok(found)
    }

    /// `None` when nothing can be done with it.
    fn element(&self, place: &Place) -> zbus::Result<Option<(Element, Handle)>> {
        let states: Vec<u32> = ask(&self.bus, place, ACCESSIBLE, "GetState", &())?;
        let is = |bit: u32| states.first().is_some_and(|s| s & (1 << bit) != 0);
        // Many widgets, such as a tab, do not say whether they are enabled. Only one that does is `SENSITIVE`.
        if (is(SENSITIVE) && !is(ENABLED)) || !is(VISIBLE) {
            return Ok(None);
        }
        let mut actions = self.actions(place)?;
        if is(EDITABLE) {
            // A tap only puts the cursor there, which is a part of typing.
            actions.retain(|a| a.0 == Kind::Press);
            actions.iter_mut().for_each(|a| a.0 = Kind::Type);
        }
        if actions.is_empty() {
            return Ok(None);
        }
        let role: String = ask(&self.bus, place, ACCESSIBLE, "GetRoleName", &())?;
        let name: OwnedValue = ask(&self.bus, place, "org.freedesktop.DBus.Properties", "Get", &(ACCESSIBLE, "Name"))?;
        let element =
            Element { role: role.trim_start_matches("push ").replace(' ', "_"), name: String::try_from(name).unwrap_or_default(), kinds: actions.iter().map(|a| a.0).collect(), range: (0.0, 0.0) };
        Ok(Some((element, Handle { bus: self.bus.clone(), place: place.clone(), actions })))
    }

    fn actions(&self, place: &Place) -> zbus::Result<Vec<(Kind, i32)>> {
        let mut all = Vec::new();
        for number in 0..ACTIONS {
            // The first number without a name is the end, and an element without actions has no such interface.
            match ask::<String>(&self.bus, place, ACTION, "GetName", &(number,)) {
                Err(e) if silent(&e) => return Err(e),
                Ok(name) if !name.is_empty() => all.extend(kind(&name).map(|k| (k, number))),
                _ => break,
            }
        }
        Ok(all)
    }
}

impl Handle {
    /// Like every step, it shows its effect when the app is looked at again.
    pub fn act(&self, step: &Step) {
        let Some((kind, number)) = self.actions.iter().find(|a| a.0 == step.kind) else { return };
        let done = ask::<bool>(&self.bus, &self.place, ACTION, "DoAction", &(number,));
        if *kind == Kind::Type && done.is_ok() {
            // Flutter takes a text only for the field that has the cursor.
            let limit = Instant::now() + FOCUS;
            while !self.has_cursor() && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = ask::<bool>(&self.bus, &self.place, EDITABLE_TEXT, "SetTextContents", &(step.text.as_deref().unwrap_or_default(),));
        }
    }

    fn has_cursor(&self) -> bool {
        ask::<Vec<u32>>(&self.bus, &self.place, ACCESSIBLE, "GetState", &()).is_ok_and(|s| s.first().is_some_and(|s| s & (1 << FOCUSED) != 0))
    }
}

fn ask<T: DeserializeOwned + Type>(bus: &Connection, (app, path): &Place, interface: &str, method: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) -> zbus::Result<T> {
    bus.call_method(Some(app.as_str()), path, Some(interface), method, body)?.body().deserialize()
}

/// Whether the app did not answer in time.
pub fn silent(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::InputOutput(e) if e.kind() == std::io::ErrorKind::TimedOut)
}

/// From the name of an action in `fl_accessible_node.cc`, in the source of Flutter.
fn kind(action: &str) -> Option<Kind> {
    match action {
        "Tap" => Some(Kind::Press),
        "Increase" => Some(Kind::Increment),
        "Decrease" => Some(Kind::Decrement),
        _ => None,
    }
}
