//! Makes values for columns and arguments, as text. The database turns the text into the type.
use super::schema::Hints;
use crate::rng::Rng;
use regex_syntax::hir::{Class, Hir, HirKind};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    Bool,
    /// Its size in bits.
    Int(u32),
    /// The number of digits, and how many of them come after the point.
    Number(Option<(u32, u32)>),
    Float,
    /// The most characters it holds.
    Text(Option<usize>),
    Enum(Vec<String>),
    List(Box<Type>),
    Row(Vec<Type>),
    /// `true` for a multirange, which is a list of them.
    Range(Box<Type>, bool),
    Uuid,
    Json,
    Date,
    Timestamp,
    Time,
    Interval,
    Bytes,
    /// Its size, and whether that is only a maximum.
    Bits(usize, bool),
    /// A type with fixed examples, by its name.
    Sample(String),
    /// We cannot make a value of it.
    Unknown,
}

/// How a value is to be chosen.
pub struct Wish<'a> {
    /// What conditions say about it.
    pub hints: &'a [&'a Hints],
    /// Percent of the values that are valid but unusual.
    pub awkward: usize,
    /// The longest text.
    pub max_len: usize,
}

const ORDINARY: &[&str] = &["alpha", "beta two", "Gamma", "a-slug", "user@example.com", "https://example.com/a", "+15555550100", "2026-01-31", "42", "en", "US", "#a1b2c3", "a_b", "example.com"];
const AWKWARD: &[&str] = &[
    "",
    " ",
    "0",
    "-1",
    "null",
    "NaN",
    "'",
    "\"",
    "\\",
    "%",
    "_",
    "a,b",
    "a@",
    "@",
    "{}",
    "[]",
    "{",
    "é",
    "\u{202e}abc",
    "🦀",
    "İ",
    "ß",
    "a\nb",
    "\t",
    "1e400",
    "2147483648",
    "9999-99-99",
    "true",
    "$1",
    "x'y;--",
    "00",
    "../..",
];
const KEYS: &[&str] = &["id", "name", "a"];

/// `None` when we cannot make a value of this type.
pub fn value(kind: &Type, wish: &Wish, rng: &mut Rng) -> Option<String> {
    let odd = rng.below(100) < wish.awkward;
    Some(match kind {
        Type::Bool => ["true", "false"][rng.below(2)].into(),
        Type::Int(bits) => int(*bits, odd, wish, rng).to_string(),
        Type::Number(size) => number(*size, odd, wish, rng),
        Type::Float => match odd {
            true => rng.pick(&["NaN", "Infinity", "-Infinity", "1e300", "-1e-300", "0", "-1"])?.to_string(),
            false => format!("{}.{}", int(16, false, wish, rng), rng.below(100)),
        },
        Type::Text(most) => {
            let text = text(odd, wish, rng);
            text.chars().take(most.unwrap_or(wish.max_len)).collect()
        }
        Type::Enum(labels) => rng.pick(labels)?.clone(),
        Type::List(of) => list(of, odd, wish, rng)?,
        Type::Row(fields) => {
            let cells: Option<Vec<String>> = fields.iter().map(|f| Some(if rng.below(4) == 0 { String::new() } else { quote(&value(f, wish, rng)?) })).collect();
            format!("({})", cells?.join(","))
        }
        Type::Range(of, many) => range(of, *many, wish, rng)?,
        Type::Uuid => uuid(odd, rng),
        Type::Json => json(odd, wish, rng),
        Type::Date => date(odd, wish, rng),
        Type::Timestamp => match odd {
            true => date(true, wish, rng),
            false => format!("{} {:02}:{:02}:00+00", date(false, wish, rng), rng.below(24), rng.below(60)),
        },
        Type::Time => format!("{:02}:{:02}:00", rng.below(24), rng.below(60)),
        Type::Interval => rng.pick(if odd { &["0", "-1 day", "100 years", "-1 month", "1 microsecond"] } else { &["1 day", "1 hour", "7 days", "1 month", "30 seconds"] })?.to_string(),
        Type::Bytes => format!("\\x{}", (0..rng.below(if odd { 200 } else { 16 })).map(|_| format!("{:02x}", rng.below(256))).collect::<String>()),
        Type::Bits(size, varying) => (0..if *varying { rng.below(size + 1) } else { *size }).map(|_| ["0", "1"][rng.below(2)]).collect(),
        Type::Sample(name) => rng.pick(samples(name))?.to_string(),
        Type::Unknown => return None,
    })
}

fn samples(name: &str) -> &'static [&'static str] {
    match name {
        "inet" => &["192.0.2.1", "192.0.2.0/24", "::1", "0.0.0.0"],
        "cidr" => &["192.0.2.0/24", "2001:db8::/32", "0.0.0.0/0"],
        "macaddr" => &["08:00:2b:01:02:03"],
        "macaddr8" => &["08:00:2b:01:02:03:04:05"],
        "point" => &["(0,0)", "(1.5,-2)", "(1e300,1e300)"],
        "box" => &["((0,0),(1,1))"],
        "line" => &["{1,-1,0}"],
        "lseg" | "path" | "polygon" => &["((0,0),(1,1))"],
        "circle" => &["<(0,0),1>", "<(0,0),0>"],
        "tsvector" => &["", "'a':1 'word':2"],
        "tsquery" => &["", "'a' & 'word'"],
        "xml" => &["<a/>", "<a><b>1</b></a>"],
        "ltree" => &["a", "a.b.c"],
        "hstore" => &["", "a=>1", "a=>NULL,b=>\"x y\""],
        _ => &[],
    }
}

fn int(bits: u32, odd: bool, wish: &Wish, rng: &mut Rng) -> i64 {
    let (least, most) = (i64::MIN >> (64 - bits), i64::MAX >> (64 - bits));
    let hinted: Vec<i64> = wish.hints.iter().flat_map(|h| h.numbers.iter().copied().chain(h.words.iter().filter_map(|w| w.trim().parse().ok()))).collect();
    let n = match (odd, rng.pick(&hinted)) {
        (true, _) => *rng.pick(&[0, -1, 1, least, most, 100, 32768]).unwrap_or(&0),
        (_, Some(n)) if rng.below(3) != 0 => match rng.below(6) {
            0 => n.saturating_add(1),
            1 => n.saturating_sub(1),
            2 => n.saturating_neg(),
            _ => *n,
        },
        _ => rng.below(200) as i64 - if rng.below(5) == 0 { 100 } else { 0 },
    };
    n.clamp(least, most)
}

fn number(size: Option<(u32, u32)>, odd: bool, wish: &Wish, rng: &mut Rng) -> String {
    let (digits, after) = size.unwrap_or((12, 4));
    if odd && size.is_none() {
        return rng.pick(&["NaN", "1e30", "-1e30", "0.000000001", "0", "-1"]).map(|s| s.to_string()).unwrap_or_default();
    }
    let most = 10i64.checked_pow(digits.saturating_sub(after)).map_or(i64::MAX, |n| n - 1);
    let whole = int(64, odd, wish, rng).clamp(-most, most);
    // Usually a whole number, because a limit in a condition usually is one.
    if after == 0 || rng.below(3) != 0 {
        whole.to_string()
    } else {
        format!("{whole}.{}", rng.below(10))
    }
}

fn text(odd: bool, wish: &Wish, rng: &mut Rng) -> String {
    if odd {
        return match rng.below(12) {
            // Long, but not longer than a run can bear.
            0 => "x".repeat(wish.max_len.min(1 << (4 + rng.below(13)))),
            _ => rng.pick(AWKWARD).map(|s| s.to_string()).unwrap_or_default(),
        };
    }
    // Not always what the conditions say: two of them can disagree.
    if rng.below(8) != 0 {
        if let Some(text) = hinted(wish, rng) {
            return text;
        }
    }
    let word = rng.pick(ORDINARY).copied().unwrap_or_default();
    // A number makes it unlike the others, for columns that must be unique.
    match rng.below(3) {
        0 => word.into(),
        _ if word.contains('@') => format!("{}{word}", letters(8, rng)),
        _ => format!("{word}{}", rng.below(1_000_000)),
    }
}

/// A text that a condition seems to ask for.
fn hinted(wish: &Wish, rng: &mut Rng) -> Option<String> {
    let hints: Vec<&&Hints> = wish.hints.iter().filter(|h| !(h.words.is_empty() && h.patterns.is_empty() && h.numbers.is_empty())).collect();
    let hints = rng.pick(&hints)?;
    if let Some(pattern) = rng.pick(&hints.patterns) {
        return matching(pattern, rng);
    }
    if hints.numbers.is_empty() || (!hints.words.is_empty() && rng.below(4) != 0) {
        return rng.pick(&hints.words).cloned();
    }
    // A number beside a text is nearly always a length.
    let length = usize::try_from(*rng.pick(&hints.numbers)?).ok().filter(|n| *n <= wish.max_len)?;
    let length = match rng.below(4) {
        0 => length + 1,
        1 => length.saturating_sub(1),
        _ => length,
    };
    Some(match rng.below(3) {
        0 => letters(length, rng),
        1 => letters(length, rng).to_uppercase(),
        _ => (0..length).map(|_| char::from(b'0' + rng.below(10) as u8)).collect(),
    })
}

fn letters(length: usize, rng: &mut Rng) -> String {
    (0..length).map(|_| char::from(b'a' + rng.below(26) as u8)).collect()
}

/// A text that matches a regular expression. `None` for one that Rust reads differently than the database.
pub fn matching(pattern: &str, rng: &mut Rng) -> Option<String> {
    let hir = regex_syntax::Parser::new().parse(pattern).ok()?;
    let mut out = String::new();
    write_match(&hir, &mut out, rng);
    Some(out)
}

fn write_match(hir: &Hir, out: &mut String, rng: &mut Rng) {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => {}
        HirKind::Literal(l) => out.push_str(&String::from_utf8_lossy(&l.0)),
        HirKind::Class(Class::Unicode(class)) => {
            // Something that can be typed, when there is any.
            let printable: Vec<char> = (' '..='~').filter(|c| class.iter().any(|r| r.start() <= *c && *c <= r.end())).collect();
            out.extend(rng.pick(&printable).copied().or_else(|| class.iter().next().map(|r| r.start())));
        }
        HirKind::Class(Class::Bytes(_)) => {}
        HirKind::Repetition(r) => {
            let most = r.max.unwrap_or(u32::MAX).min(r.min.saturating_add(6));
            for _ in 0..(r.min as usize + rng.below((most - r.min) as usize + 1)).min(10_000) {
                write_match(&r.sub, out, rng);
            }
        }
        HirKind::Capture(c) => write_match(&c.sub, out, rng),
        HirKind::Concat(all) => all.iter().for_each(|h| write_match(h, out, rng)),
        HirKind::Alternation(any) => {
            if let Some(h) = rng.pick(any) {
                write_match(h, out, rng);
            }
        }
    }
}

fn list(of: &Type, odd: bool, wish: &Wish, rng: &mut Rng) -> Option<String> {
    let count = if odd { rng.below(2) * 20 } else { 1 + rng.below(3) };
    // The numbers in its conditions count its items. The words are what the items may be.
    let items: Option<Vec<String>> = (0..count)
        .map(|_| match rng.below(20) {
            0 if odd => Some("NULL".into()),
            _ => value(of, wish, rng).map(|v| quote(&v)),
        })
        .collect();
    Some(format!("{{{}}}", items?.join(",")))
}

/// An item of an array or a row, as Postgres reads it.
fn quote(item: &str) -> String {
    format!("\"{}\"", item.replace('\\', "\\\\").replace('"', "\\\""))
}

fn range(of: &Type, many: bool, wish: &Wish, rng: &mut Rng) -> Option<String> {
    let mut ends = [value(of, wish, rng)?, value(of, wish, rng)?];
    // Both are written the same way, so for dates the order of the texts is that of the values.
    match (ends[0].parse::<f64>(), ends[1].parse::<f64>()) {
        (Ok(a), Ok(b)) if a > b => ends.reverse(),
        (Ok(_), Ok(_)) => {}
        _ => ends.sort(),
    }
    let range = match rng.below(6) {
        0 => "empty".to_string(),
        1 => format!("[{},)", quote(&ends[0])),
        _ => format!("[{},{})", quote(&ends[0]), quote(&ends[1])),
    };
    Some(if many { format!("{{{}}}", if range == "empty" { "" } else { &range }) } else { range })
}

fn uuid(odd: bool, rng: &mut Rng) -> String {
    if odd && rng.below(2) == 0 {
        return "00000000-0000-0000-0000-000000000000".into();
    }
    let (a, b) = (rng.number(), rng.number());
    format!("{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}", a >> 32, (a >> 16) & 0xffff, a & 0xfff, b >> 52, b & 0xffff_ffff_ffff)
}

fn json(odd: bool, wish: &Wish, rng: &mut Rng) -> String {
    let words: Vec<&str> = wish.hints.iter().flat_map(|h| &h.words).map(String::as_str).collect();
    let scalar = |rng: &mut Rng| -> serde_json::Value {
        match rng.below(7) {
            0 => serde_json::Value::Null,
            1 => (rng.below(100) as i64 - 10).into(),
            2 => (rng.below(2) == 0).into(),
            3 if odd => rng.pick(AWKWARD).copied().unwrap_or_default().into(),
            4 if !words.is_empty() => (*rng.pick(&words).expect("not empty")).into(),
            _ => rng.pick(ORDINARY).copied().unwrap_or_default().into(),
        }
    };
    let list = |rng: &mut Rng| (0..rng.below(4)).map(|_| scalar(rng)).collect::<Vec<_>>();
    let made = match if odd { rng.below(6) } else { 5 } {
        0 => scalar(rng),
        1 | 2 => list(rng).into(),
        // `jsonb_typeof(x) = 'array'` leaves a word that says what it must be.
        _ if words.contains(&"array") && rng.below(3) != 0 => list(rng).into(),
        _ => {
            // What a function looks for in it.
            let keys = words.iter().chain(KEYS).filter(|k| !k.is_empty() && k.len() < 64).copied().collect::<Vec<_>>();
            let picked: Vec<&str> = (0..rng.below(5)).filter_map(|_| rng.pick(&keys).copied()).collect();
            serde_json::Value::Object(picked.into_iter().map(|k| (k.to_string(), if rng.below(6) == 0 { list(rng).into() } else { scalar(rng) })).collect())
        }
    };
    // Postgres does not take this in `jsonb`.
    made.to_string().replace("\\u0000", "")
}

/// Close to today, because conditions often compare with the present, or a date that a condition names.
fn date(odd: bool, wish: &Wish, rng: &mut Rng) -> String {
    let is_date = |w: &&str| w.len() == 10 && w.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
    let named: Vec<&str> = wish.hints.iter().flat_map(|h| &h.words).filter_map(|w| w.get(..10)).filter(is_date).collect();
    if let Some(date) = rng.pick(&named).filter(|_| rng.below(3) != 0) {
        return date.to_string();
    }
    if odd {
        return rng.pick(&["0001-01-01", "9999-12-31", "2024-02-29", "1970-01-01", "1969-12-31", "2100-01-01"]).copied().unwrap_or("2024-02-29").into();
    }
    let today = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86_400);
    let distance = *rng.pick(&[0, 1, 7, 30, 400]).unwrap_or(&0);
    civil(today + if rng.below(2) == 0 { distance } else { -distance })
}

/// The date that comes this many days after 1970-01-01.
fn civil(days: i64) -> String {
    // Years that start in March put the leap day last. Howard Hinnant's `civil_from_days`.
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let rest = day - (365 * year + year / 4 - year / 100);
    let month = (5 * rest + 2) / 153;
    let (d, m) = (rest - (153 * month + 2) / 5 + 1, if month < 10 { month + 3 } else { month - 9 });
    format!("{:04}-{m:02}-{d:02}", year + era * 400 + i64::from(m <= 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_matches_the_pattern_it_was_made_from() {
        let mut rng = Rng::new(1);
        for p in ["^[a-z0-9_]+$", "^https://.*$", r"^\d{4}-(a|bc)?x$", "^[A-Z]{2}$", r"^[^@\s]+@[^@\s]+\.[^@\s]+$"] {
            for _ in 0..50 {
                let text = matching(p, &mut rng).unwrap();
                assert!(regex::Regex::new(p).unwrap().is_match(&text), "{p}: {text:?}");
            }
        }
        assert_eq!(matching("(?<=a)b", &mut rng), None);
    }

    #[test]
    fn dates_are_right() {
        assert_eq!([0, -1, 59, 11_016, 20_453].map(civil), ["1970-01-01", "1969-12-31", "1970-03-01", "2000-02-29", "2025-12-31"]);
    }

    #[test]
    fn hints_decide_most_values() {
        let hints = Hints::of("CHECK (status = ANY (ARRAY['open'::text, 'closed'::text]))");
        let wish = Wish { hints: &[&hints], awkward: 0, max_len: 100 };
        let mut rng = Rng::new(1);
        let good = (0..100).filter(|_| ["open", "closed"].contains(&value(&Type::Text(None), &wish, &mut rng).unwrap().as_str())).count();
        assert!(good > 70, "{good}");
        let lists = (0..100).filter(|_| value(&Type::List(Box::new(Type::Text(None))), &wish, &mut rng).unwrap().contains("\"open\"")).count();
        assert!(lists > 30, "{lists}");
    }
}
