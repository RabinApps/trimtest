//! Shrinks an input for as long as it fails the same way.
use std::time::Instant;

/// Removes ever smaller parts, of bytes or of anything else. `still_fails` runs the program, so it is called as little as
/// possible.
/// Removes ever smaller parts. `still_fails` runs the program, so it is called as little as possible.
pub fn minimize<T: Clone>(input: Vec<T>, deadline: Instant, mut still_fails: impl FnMut(&[T]) -> anyhow::Result<bool>) -> anyhow::Result<Vec<T>> {
    let mut best = input;
    let mut size = best.len().div_ceil(2);
    while size > 0 && !best.is_empty() {
        let mut shrunk = false;
        // From the end, so that a removal does not move what is still to be tried.
        let mut end = best.len();
        while end > 0 {
            if Instant::now() >= deadline {
                return Ok(best);
            }
            let start = end.saturating_sub(size);
            let shorter = [&best[..start], &best[end..]].concat();
            if still_fails(&shorter)? {
                best = shorter;
                shrunk = true;
            }
            end = start;
        }
        // At the smallest size, go on until nothing more can go.
        if size > 1 || !shrunk {
            size /= 2;
        }
    }
    Ok(best)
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
    fn stops_at_the_deadline_with_what_it_has() {
        let least = minimize(b"abc".to_vec(), Instant::now(), |_| Ok(true)).unwrap();
        assert_eq!(least, b"abc");
    }
}
