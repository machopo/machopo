//! The arithmetic of a ring, proved with Verus: where a pipe's bytes are
//! in the region that carries them (Chromium's `RingBuffer` in
//! `mojo/core/ipcz_driver/ring_buffer.cc`, whose positions each end keeps
//! for itself too). Byte `k` of a pipe is at `k % len` of a ring of `len`
//! bytes ([`place`]); a run of the pipe's bytes is at most two runs of the
//! ring, to its end and then from its start ([`runs`]); and bytes written
//! while others are yet to be read go where none of those are, so long as
//! the two fit the ring together ([`write_runs`]). A mistake here is a
//! write over bytes the reader hasn't read, or a read of bytes not yet
//! written, and shows to no test that doesn't hit that length at that
//! position.
//!
//! What is inside `verus!` is what runs: a plain build erases the specs and
//! proofs and compiles the rest. `python3 scripts/test.py ipc verus` checks
//! the proofs (`cargo verus verify -p ipc`).

use vstd::prelude::*;

verus! {

/// Where byte `k` of a pipe is in a ring of `len` bytes.
pub open spec fn place(len: int, k: int) -> int {
    k % len
}

/// Where some bytes of a pipe are in a ring: the first `first` of them
/// from `at`, up to the ring's end at most, and the `second` after them
/// from the ring's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runs {
    pub at: u64,
    pub first: u64,
    pub second: u64,
}

/// `runs` are where bytes `from .. from + count` of a pipe are in a ring
/// of `len` bytes, byte by byte.
pub open spec fn are_runs_of(runs: Runs, len: int, from: int, count: int) -> bool {
    &&& 0 < len
    &&& count <= len
    &&& runs.at == place(len, from)
    &&& runs.first + runs.second == count
    &&& runs.at + runs.first <= len
    &&& runs.second > 0 ==> runs.at + runs.first == len
    &&& forall|i: int|
        0 <= i < count ==> #[trigger] place(len, from + i) == if i < runs.first {
            runs.at + i
        } else {
            i - runs.first
        }
}

/// Of `len` bytes of a pipe in a row, no two are at one place of a ring of
/// `len` bytes.
proof fn lemma_apart(len: int, a: int, b: int)
    requires
        0 < len,
        a < b < a + len,
    ensures
        place(len, a) != place(len, b),
{
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(a, len);
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(b, len);
    let qa = a / len;
    let qb = b / len;
    let ra = a % len;
    let rb = b % len;
    if ra == rb {
        // Then `b - a` is `len` times `qb - qa`: no multiple of `len` is
        // strictly between 0 and `len`.
        assert(b - a == len * (qb - qa)) by (nonlinear_arith)
            requires
                a == len * qa + ra,
                b == len * qb + rb,
                ra == rb,
        ;
        if qb - qa >= 1 {
            assert(len * (qb - qa) >= len) by (nonlinear_arith)
                requires
                    qb - qa >= 1,
                    0 < len,
            ;
        } else {
            assert(len * (qb - qa) <= 0) by (nonlinear_arith)
                requires
                    qb - qa <= 0,
                    0 < len,
            ;
        }
    }
}

/// Where bytes `from .. from + count` of a pipe are in a ring of `len`
/// bytes. `None` for no ring, or for more bytes than it holds.
pub fn runs(len: u64, from: u64, count: u64) -> (runs: Option<Runs>)
    ensures
        match runs {
            Some(r) => are_runs_of(r, len as int, from as int, count as int),
            None => len == 0 || count > len,
        },
{
    if len == 0 || count > len {
        return None;
    }
    #[expect(clippy::arithmetic_side_effects, reason = "Verus proves it: len > 0")]
    let at = from % len;
    #[expect(clippy::arithmetic_side_effects, reason = "Verus proves it: at < len")]
    let to_end = len - at;
    let first = if count <= to_end {
        count
    } else {
        to_end
    };
    #[expect(clippy::arithmetic_side_effects, reason = "Verus proves it: first <= count")]
    let second = count - first;
    let r = Runs { at, first, second };
    proof {
        let l = len as int;
        let f = from as int;
        let q = f / l;
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(f, l);
        assert(f == q * l + at) by (nonlinear_arith)
            requires
                f == l * q + at,
        ;
        assert forall|i: int| 0 <= i < count implies #[trigger] place(l, f + i) == if i < first {
            at + i
        } else {
            i - first
        } by {
            if i < first {
                // Short of the ring's end: the same lap.
                vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse_mod(f + i, l, q, at + i);
            } else {
                // Past it (then `first` is all there was to the end): the
                // next lap, from the start.
                assert((q + 1) * l == q * l + l) by (nonlinear_arith);
                vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse_mod(f + i, l, q + 1, i - first);
            }
        }
    }
    Some(r)
}

/// Where `count` bytes go that follow byte `sent` of a pipe, in a ring of
/// `len` bytes whose last `unread` bytes the reader is yet to read: none
/// of them where an unread byte is. `None` for no ring, or when they don't
/// fit beside the unread ones (or more are unread than were sent, or than
/// the ring holds).
pub fn write_runs(len: u64, sent: u64, unread: u64, count: u64) -> (runs: Option<Runs>)
    ensures
        match runs {
            Some(r) => {
                &&& are_runs_of(r, len as int, sent as int, count as int)
                &&& unread + count <= len
                &&& forall|i: int, j: int|
                    0 <= i < count && 0 <= j < unread ==> #[trigger] place(len as int, sent + i)
                        != #[trigger] place(len as int, sent - unread + j)
            },
            None => len == 0 || unread > sent || unread > len || count + unread > len,
        },
{
    if unread > sent || unread > len {
        return None;
    }
    #[expect(clippy::arithmetic_side_effects, reason = "Verus proves it: unread <= len")]
    let free = len - unread;
    if count > free {
        return None;
    }
    let r = runs(len, sent, count)?;
    proof {
        let l = len as int;
        assert forall|i: int, j: int| 0 <= i < count && 0 <= j < unread implies #[trigger] place(
            l,
            sent + i,
        ) != #[trigger] place(l, sent - unread + j) by {
            // Byte `sent - unread + j` comes before byte `sent + i`, and
            // the two are less than the ring's length apart.
            lemma_apart(l, sent - unread + j, sent + i);
        }
    }
    Some(r)
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_short_of_the_end_are_one_run() {
        assert_eq!(
            runs(16, 3, 5),
            Some(Runs {
                at: 3,
                first: 5,
                second: 0
            })
        );
        // A lap later, the same place.
        assert_eq!(runs(16, 16 + 3, 5).map(|r| r.at), Some(3));
        // Up to the end exactly is still one.
        assert_eq!(
            runs(16, 11, 5),
            Some(Runs {
                at: 11,
                first: 5,
                second: 0
            })
        );
    }

    #[test]
    fn bytes_past_the_end_go_on_from_the_start() {
        assert_eq!(
            runs(16, 13, 5),
            Some(Runs {
                at: 13,
                first: 3,
                second: 2
            })
        );
        // The whole ring from anywhere: up to the end, and the rest.
        assert_eq!(
            runs(16, 37, 16),
            Some(Runs {
                at: 5,
                first: 11,
                second: 5
            })
        );
    }

    #[test]
    fn more_than_the_ring_or_no_ring_has_no_runs() {
        assert_eq!(runs(16, 0, 17), None);
        assert_eq!(runs(0, 0, 0), None);
        assert_eq!(runs(16, 4, 0).map(|r| r.first + r.second), Some(0));
    }

    #[test]
    fn a_write_fits_only_beside_what_is_unread() {
        // 10 of 16 unread: 6 more fit, 7 don't.
        assert!(write_runs(16, 40, 10, 6).is_some());
        assert_eq!(write_runs(16, 40, 10, 7), None);
        // Nothing unread: the whole ring.
        assert!(write_runs(16, 40, 0, 16).is_some());
        // More unread than sent, or than the ring holds, is no state a
        // pipe is in.
        assert_eq!(write_runs(16, 3, 4, 0), None);
        assert_eq!(write_runs(16, 40, 17, 0), None);
        // Where they go is where `runs` says the bytes are.
        assert_eq!(write_runs(16, 40, 10, 6), runs(16, 40, 6));
    }

    /// A pipe's bytes through a ring, written as room allows and read in
    /// other pieces, come out as they went in.
    #[test]
    fn bytes_written_and_read_in_pieces_come_out_whole() {
        const LEN: u64 = 64;
        let source: Vec<u8> = (0..5000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        let mut ring = [0u8; LEN as usize];
        let (mut sent, mut read) = (0u64, 0u64);
        let mut out = Vec::new();
        let mut step = 1u64;
        while read < source.len() as u64 {
            step = step * 31 % 97 + 1;
            let unread = sent - read;
            let left = source.len() as u64 - sent;
            let count = (step % (LEN - unread + 1)).min(left);
            let r = write_runs(LEN, sent, unread, count).unwrap();
            let from = sent as usize;
            let first = r.first as usize;
            let at = r.at as usize;
            ring[at..at + first].copy_from_slice(&source[from..from + first]);
            ring[..r.second as usize].copy_from_slice(&source[from + first..from + count as usize]);
            sent += count;
            let take = (step * 3 % 41).min(sent - read);
            let r = runs(LEN, read, take).unwrap();
            out.extend_from_slice(&ring[r.at as usize..(r.at + r.first) as usize]);
            out.extend_from_slice(&ring[..r.second as usize]);
            read += take;
        }
        assert_eq!(out, source);
    }
}
