//! Shrinks an input for as long as it fails the same way.
use std::time::Instant;

/// Removes ever smaller parts, of bytes or of anything else. `still_fails` runs the program, so it is called as little as
/// possible.
pub fn minimize<T: Clone>(input: Vec<T>, deadline: Instant, mut still_fails: impl FnMut(&[T]) -> anyhow::Result<bool>) -> anyhow::Result<Vec<T>> {
    let mut best = input;
    let mut size = best.len().div_ceil(2);
    while size > 1 {
        without(&mut best, size, size, deadline, &mut still_fails)?;
        size /= 2;
    }
    // Two neighbours can need each other, like a click to another page and the way back, so pairs go too. They are tried
    // at every place, because the pairs above start only at every second one.
    while without(&mut best, 1, 1, deadline, &mut still_fails)? || without(&mut best, 2, 1, deadline, &mut still_fails)? {}
    Ok(best)
}

/// Tries to do without each part of this size, `step` apart, and says whether any was removed.
fn without<T: Clone>(best: &mut Vec<T>, size: usize, step: usize, deadline: Instant, still_fails: &mut impl FnMut(&[T]) -> anyhow::Result<bool>) -> anyhow::Result<bool> {
    let mut shrunk = false;
    // From the end, so that a removal does not move what is still to be tried.
    let mut end = best.len();
    while end > 0 && Instant::now() < deadline {
        let start = end.saturating_sub(size);
        let shorter = [&best[..start], &best[end..]].concat();
        if still_fails(&shorter)? {
            *best = shorter;
            shrunk = true;
            end = start;
        } else {
            end = end.saturating_sub(step);
        }
    }
    Ok(shrunk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn keeps_only_what_the_failure_needs() {
        let input = [vec![b'a'; 5000], b"X".to_vec(), vec![b'b'; 3000], b"Y".to_vec()].concat();
        let mut runs = 0;
        let least = minimize(input, Instant::now() + Duration::from_secs(60), |i| {
            runs += 1;
            Ok(i.contains(&b'X') && i.contains(&b'Y'))
        });
        assert_eq!(least.unwrap(), b"XY");
        assert!(runs < 200, "{runs}");
    }

    #[test]
    fn removes_neighbours_that_need_each_other() {
        // `(` and `)` can only go together, and are not where pairs counted from the end would find them.
        let balanced = |i: &[u8]| i.iter().filter(|c| **c == b'(').count() == i.iter().filter(|c| **c == b')').count();
        let least = minimize(b"b()w".to_vec(), Instant::now() + Duration::from_secs(60), |i| Ok(balanced(i) && i.starts_with(b"b") && i.ends_with(b"w")));
        assert_eq!(least.unwrap(), b"bw");
    }

    #[test]
    fn stops_at_the_deadline_with_what_it_has() {
        let least = minimize(b"abc".to_vec(), Instant::now(), |_| Ok(true)).unwrap();
        assert_eq!(least, b"abc");
    }
}
