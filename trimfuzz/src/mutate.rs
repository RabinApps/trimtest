//! Makes a new input from an old one. The same parents, dictionary and seed always give the same bytes, which is how the
//! log can name every input without storing it.
use crate::rng::Rng;

/// Bytes and words that programs often get wrong.
const AWKWARD: &[&[u8]] = &[
    b"",
    b"\0",
    b"%",
    b"%\xc3\xa9",
    b"%zz",
    b"\\",
    b"\"",
    b"'",
    b"`",
    b"\r\n",
    b"\xff",
    b"\xc3",
    b"\xef\xbb\xbf",
    "é".as_bytes(),
    "\u{202e}".as_bytes(),
    "🦀".as_bytes(),
    b"0",
    b"-1",
    b"255",
    b"65536",
    b"2147483648",
    b"-9223372036854775808",
    b"18446744073709551616",
    b"1e999",
    b"NaN",
    b"../",
    b"${",
    b"{{",
    b"/*",
    b"<!--",
    b"$(",
    b"--",
];

const PAIRS: &[(&str, &str)] = &[("(", ")"), ("[", "]"), ("{", "}"), ("<", ">"), ("\"", "\""), ("${", "}"), ("/*", "*/"), ("<a>", "</a>"), ("{\"a\":", "}")];

/// How far around a random place we look for words, so that a large input costs no more than a small one.
const WINDOW: usize = 4096;

pub struct Sources<'a> {
    pub parent: &'a [u8],
    /// Another input, to take parts from.
    pub other: &'a [u8],
    pub dictionary: &'a [String],
    pub max_len: usize,
}

pub fn mutate(from: &Sources, seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let mut data = from.parent.to_vec();
    // Mostly a few changes, sometimes many.
    let most = 1usize << rng.below(6);
    for _ in 0..1 + rng.below(most) {
        one(&mut data, from, &mut rng);
        data.truncate(from.max_len);
    }
    data
}

fn one(data: &mut Vec<u8>, from: &Sources, rng: &mut Rng) {
    match rng.below(12) {
        0 => {
            if let Some(b) = pick_mut(data, rng) {
                *b ^= 1 << rng.below(8);
            }
        }
        1 => {
            let at = rng.below(data.len() + 1);
            // Often more than one: many bugs need two of them side by side, which rarely happens by itself in a long input.
            let words: Vec<&[u8]> = (0..1 + rng.below(3)).filter_map(|_| rng.pick(AWKWARD).copied()).collect();
            insert(data, at, &words.concat());
        }
        2 => {
            let (start, end) = range(data.len(), rng);
            data.drain(start..end);
        }
        3 => data.truncate(rng.below(data.len() + 1)),
        4 => {
            let words = words_near(data, rng);
            if let Some(&(start, end)) = rng.pick(&words) {
                data.drain(start..end);
            }
        }
        5 => {
            // A word put in the place of another.
            let words = words_near(data, rng);
            if let (Some(&(a, b)), Some(&(c, d))) = (rng.pick(&words), rng.pick(&words)) {
                let word = data[c..d].to_vec();
                data.splice(a..b, word);
            }
        }
        6 | 7 => repeat(data, from.max_len, rng),
        8 => nest(data, from.max_len, rng),
        9 => {
            let (start, end) = range(from.other.len(), rng);
            let at = rng.below(data.len() + 1);
            insert(data, at, &from.other[start..end]);
        }
        10 => {
            // The start of this one and the end of the other.
            data.truncate(rng.below(data.len() + 1));
            data.extend_from_slice(&from.other[rng.below(from.other.len() + 1)..]);
        }
        _ => {
            let at = rng.below(data.len() + 1);
            match rng.pick(from.dictionary) {
                Some(word) => insert(data, at, word.as_bytes()),
                None => insert(data, at, b"\n"),
            }
        }
    }
}

/// Up to six words in a row, many times over. This is what finds deep recursion, and work that grows faster than its input.
fn repeat(data: &mut Vec<u8>, max_len: usize, rng: &mut Rng) {
    let words = words_near(data, rng);
    if words.is_empty() {
        return;
    }
    let first = rng.below(words.len());
    let last = (first + rng.below(6)).min(words.len() - 1);
    let part = data[words[first].0..words[last].1].to_vec();
    let room = max_len.saturating_sub(data.len()) / part.len().max(1);
    let times = (1usize << rng.below(18)).min(room);
    insert(data, words[last].1, &part.repeat(times));
}

fn nest(data: &mut Vec<u8>, max_len: usize, rng: &mut Rng) {
    let (open, close) = rng.pick(PAIRS).copied().unwrap_or(("(", ")"));
    let room = max_len.saturating_sub(data.len()) / (open.len() + close.len());
    let times = (1usize << rng.below(18)).min(room);
    let (start, end) = range(data.len(), rng);
    // Sometimes never closed.
    if rng.below(4) != 0 {
        insert(data, end, close.repeat(times).as_bytes());
    }
    insert(data, start, open.repeat(times).as_bytes());
}

fn insert(data: &mut Vec<u8>, at: usize, part: &[u8]) {
    data.splice(at..at, part.iter().copied());
}

fn pick_mut<'a>(data: &'a mut [u8], rng: &mut Rng) -> Option<&'a mut u8> {
    let i = rng.below(data.len());
    data.get_mut(i)
}

/// A random part, short far more often than long.
fn range(len: usize, rng: &mut Rng) -> (usize, usize) {
    let start = rng.below(len + 1);
    let most = 1usize << rng.below(12);
    let size = rng.below(most + 1);
    (start, (start + size).min(len))
}

/// The words around a random place: runs of letters and digits, runs of spaces, and single signs.
fn words_near(data: &[u8], rng: &mut Rng) -> Vec<(usize, usize)> {
    let start = if data.len() <= WINDOW { 0 } else { rng.below(data.len() - WINDOW + 1) };
    let end = (start + WINDOW).min(data.len());
    let kind = |b: u8| match b {
        b if b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 => 1,
        b if b.is_ascii_whitespace() => 2,
        _ => 0,
    };
    let mut words: Vec<(usize, usize)> = Vec::new();
    for i in start..end {
        match words.last_mut() {
            Some(w) if kind(data[i]) != 0 && kind(data[i]) == kind(data[i - 1]) => w.1 = i + 1,
            _ => words.push((i, i + 1)),
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn the_same_seed_gives_the_same_input_within_the_limit(parent: Vec<u8>, other: Vec<u8>, seed: u64, max_len in 1usize..5000) {
            let dictionary = vec!["--flag".to_string()];
            let from = Sources { parent: &parent, other: &other, dictionary: &dictionary, max_len };
            let a = mutate(&from, seed);
            prop_assert!(a.len() <= max_len);
            prop_assert_eq!(a, mutate(&from, seed));
        }
    }

    #[test]
    fn repeats_a_term_often_enough_to_matter() {
        let from = Sources { parent: b"x=1+1", other: b"", dictionary: &[], max_len: 200_000 };
        let longest = (0..2000).map(|s| mutate(&from, s)).filter(|d| d.windows(4).filter(|w| w == b"+1+1").count() > 20_000).count();
        assert!(longest > 0);
    }
}
