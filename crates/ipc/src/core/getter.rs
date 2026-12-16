//! The arithmetic of a pull of a getter, proved with Verus: which bytes of
//! the getter's a pull of `count` from `offset` is ([`part`]). Both ends
//! use it: the end that pulls before it asks, the end that is pulled from
//! before it slices what it was asked for, a request from a peer whose
//! numbers are anything. A mistake here is a slice past the end of the
//! bytes (a panic on the end that holds them) or a body longer than its
//! getter.
//!
//! What is inside `verus!` is what runs: a plain build erases the specs and
//! proofs and compiles the rest. `python3 scripts/test.py ipc verus` checks
//! the proofs (`cargo verus verify -p ipc`).

use vstd::prelude::*;

verus! {

/// The bytes of a getter of `len` that a pull of `count` from `offset`
/// is, as where they end: `None` when they aren't all of them the
/// getter's.
pub fn part(len: u64, offset: u64, count: u64) -> (end: Option<u64>)
    ensures
        match end {
            Some(end) => end == offset + count && end <= len,
            None => offset + count > len,
        },
{
    match offset.checked_add(count) {
        Some(end) if end <= len => Some(end),
        _ => None,
    }
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_is_all_of_it_the_getters_or_none() {
        assert_eq!(part(10, 0, 10), Some(10));
        assert_eq!(part(10, 3, 4), Some(7));
        assert_eq!(part(10, 10, 0), Some(10));
        assert_eq!(part(0, 0, 0), Some(0));
        assert_eq!(part(10, 0, 11), None);
        assert_eq!(part(10, 11, 0), None);
        assert_eq!(part(10, 6, 5), None);
        // Past what a `u64` holds.
        assert_eq!(part(u64::MAX, u64::MAX, 1), None);
        assert_eq!(part(u64::MAX, 1, u64::MAX), None);
        assert_eq!(part(u64::MAX, 1, u64::MAX - 1), Some(u64::MAX));
    }
}
