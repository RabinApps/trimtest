//! One step in a desktop app, and how the next one is chosen.
use crate::rng::Rng;
use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::LazyLock;

/// What a person could type. Long and odd on purpose.
const TEXTS: &[&str] = &["", "0", "-1", "1.5", "99999999999999999999", "a", "Jo O'Brien", "a@b.c", "2026-02-30", "<b>x</b>", "%s%n", "../../x", "\"", "é😀漢字", " ", "\u{202e}abc"];
const LONG: usize = 5000;

/// Elements that most often end the app. Used rarely from the start, like those that did end an earlier session.
static ENDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^_?(close|quit|exit|minimi[sz]e|maximi[sz]e)\b").expect("a valid pattern"));
const RARELY: usize = 20;

/// What can be done with an element.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Press,
    Toggle,
    Select,
    Expand,
    Collapse,
    ShowMenu,
    Increment,
    Decrement,
    /// Replaces the text.
    Type,
    /// Moves a slider, for example.
    Set,
}

impl Kind {
    /// From the name that xa11y gives an action.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub fn of(action: &str) -> Option<Kind> {
        let kind = match action {
            "press" => Kind::Press,
            "toggle" => Kind::Toggle,
            "select" => Kind::Select,
            "expand" => Kind::Expand,
            "collapse" => Kind::Collapse,
            "show_menu" => Kind::ShowMenu,
            "increment" => Kind::Increment,
            "decrement" => Kind::Decrement,
            _ => return None,
        };
        Some(kind)
    }

    fn words(self) -> &'static str {
        match self {
            Kind::Press => "press",
            Kind::Toggle => "toggle",
            Kind::Select => "select",
            Kind::Expand => "expand",
            Kind::Collapse => "collapse",
            Kind::ShowMenu => "open the menu of",
            Kind::Increment => "increment",
            Kind::Decrement => "decrement",
            Kind::Type => "type into",
            Kind::Set => "set",
        }
    }
}

/// An element that something can be done with.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub role: String,
    pub name: String,
    pub kinds: Vec<Kind>,
    /// The numbers that it takes.
    pub range: (f64, f64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub kind: Kind,
    pub role: String,
    pub name: String,
    /// Which one, of those with this role and name.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub nth: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Step {
    /// `press button "Pay"`, without the numbers in the name: they can be a count or a date.
    pub fn describe(&self) -> String {
        let name: String = self.name.chars().take(60).map(|c| if c.is_ascii_digit() { '_' } else { c }).collect();
        format!("{} {} {name:?}", self.kind.words(), self.role)
    }

    /// The place of its element among these.
    pub fn find(&self, elements: &[Element]) -> Option<usize> {
        let same = elements.iter().enumerate().filter(|(_, e)| e.role == self.role && e.name == self.name);
        same.map(|(at, e)| (at, e.kinds.contains(&self.kind))).nth(self.nth).filter(|(_, can)| *can).map(|(at, _)| at)
    }
}

/// Chooses a step, and the place of its element. `None` when there is nothing to do. `ended` are the role and name of the
/// elements after which a session could not go on: using them as often as others would keep every session short.
pub fn choose(elements: &[Element], avoid: &[Regex], ended: &HashSet<(String, String)>, rng: &mut Rng) -> Option<(usize, Step)> {
    let allowed = |e: &Element| !e.kinds.is_empty() && !avoid.iter().any(|a| a.is_match(&e.name));
    let ends = |e: &Element| ENDS.is_match(&e.name) || ended.contains(&(e.role.clone(), e.name.clone()));
    let (rare, mut often): (Vec<usize>, Vec<usize>) = (0..elements.len()).filter(|at| allowed(&elements[*at])).partition(|at| ends(&elements[*at]));
    if often.is_empty() || (!rare.is_empty() && rng.below(RARELY) == 0) {
        often = rare;
    }
    // Half of the time the role comes first, or a list of a thousand rows would hide the one button beside it.
    if rng.below(2) == 0 {
        let mut roles: Vec<&str> = often.iter().map(|at| elements[*at].role.as_str()).collect();
        roles.sort_unstable();
        roles.dedup();
        let role = rng.pick(&roles)?.to_string();
        often.retain(|at| elements[*at].role == role);
    }
    let at = *rng.pick(&often)?;
    let Element { role, name, kinds, range } = &elements[at];
    let kind = *rng.pick(kinds)?;
    let nth = elements[..at].iter().filter(|e| (&e.role, &e.name) == (role, name)).count();
    let text = (kind == Kind::Type).then(|| match rng.below(TEXTS.len() + 1) {
        n if n < TEXTS.len() => TEXTS[n].to_string(),
        _ => "x".repeat(LONG),
    });
    let value = (kind == Kind::Set).then(|| match rng.below(4) {
        0 => range.0,
        1 => range.1,
        // In whole percents, so that the saved number is the same one.
        _ => range.0 + (range.1 - range.0) * rng.below(101) as f64 / 100.0,
    });
    Some((at, Step { kind, role: role.clone(), name: name.clone(), nth, text, value }))
}

/// The steps as they are saved, one for each line.
pub fn to_lines(steps: &[Step]) -> Vec<u8> {
    steps.iter().map(|s| serde_json::to_string(s).expect("plain data") + "\n").collect::<String>().into_bytes()
}

pub fn from_lines(input: &[u8]) -> Result<Vec<Step>> {
    let text = std::str::from_utf8(input).context("a saved input that is not text")?;
    text.lines().map(|l| serde_json::from_str(l).with_context(|| format!("not a step: {l}"))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(role: &str, name: &str, kind: Kind) -> Element {
        Element { role: role.into(), name: name.into(), kinds: vec![kind], range: (0.0, 10.0) }
    }

    #[test]
    fn a_step_finds_its_element_again() {
        let screen = [element("button", "Add", Kind::Press), element("text_field", "", Kind::Type), element("button", "Add", Kind::Press), element("slider", "Size", Kind::Set)];
        let mut rng = Rng::new(1);
        let mut used = [0; 4];
        for _ in 0..400 {
            let (at, step) = choose(&screen, &[], &HashSet::new(), &mut rng).unwrap();
            used[at] += 1;
            let saved = from_lines(&to_lines(std::slice::from_ref(&step))).unwrap();
            assert_eq!(saved, [step]);
            assert_eq!(saved[0].find(&screen), Some(at));
            assert!(saved[0].find(&screen[..at]).is_none());
        }
        assert!(used.iter().all(|n| *n > 20), "{used:?}");
    }

    #[test]
    fn leaves_alone_what_it_is_told_to_and_rarely_ends_the_app() {
        let screen = [element("button", "Delete account", Kind::Press), element("button", "Close", Kind::Press), element("button", "Add", Kind::Press)];
        let avoid = [Regex::new("(?i)delete").unwrap()];
        let mut rng = Rng::new(1);
        let chosen: Vec<usize> = (0..1000).map(|_| choose(&screen, &avoid, &HashSet::new(), &mut rng).unwrap().0).collect();
        assert!(!chosen.contains(&0));
        let closed = chosen.iter().filter(|at| **at == 1).count();
        assert!((10..120).contains(&closed), "{closed}");
        assert!(choose(&screen[..1], &avoid, &HashSet::new(), &mut rng).is_none());
        assert_eq!(choose(&screen[..2], &avoid, &HashSet::new(), &mut rng).unwrap().0, 1);
        // One that ended a session before is used as rarely.
        let ended = HashSet::from([("button".to_string(), "Add".to_string())]);
        let screen = [&screen[2..], &[element("button", "Pay", Kind::Press)]].concat();
        let added = (0..1000).filter(|_| choose(&screen, &avoid, &ended, &mut rng).unwrap().0 == 0).count();
        assert!((10..120).contains(&added), "{added}");
    }

    #[test]
    fn a_name_with_a_count_stays_the_same_failure() {
        let step = |name: &str| Step { kind: Kind::Press, role: "button".into(), name: name.into(), nth: 0, text: None, value: None }.describe();
        assert_eq!(step("Pay 12"), r#"press button "Pay __""#);
        assert_eq!(step("Pay 12"), step("Pay 99"));
    }
}
