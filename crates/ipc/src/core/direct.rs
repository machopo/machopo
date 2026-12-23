//! What a host has given for one direct channel (`crate::endpoint::DirectEnd`): the
//! regions one of its peers writes and another reads, whose messages go
//! between the two without it. The host makes each region, numbers it for
//! both, and never looks at one again once both have it; what it keeps is
//! how much it gave, and what the reader's handles are made of till the
//! writer has mapped its own.
//!
//! The writer is trusted with nothing: what it asks for past its limits
//! isn't made, and what it says it mapped is something it was given, once.

use super::frame::BadMessage;
use super::region::{Given, LimitOf, Limits, class_len};

/// The most regions but the large ones that the writer may have been given
/// and not have said it mapped: till it says so, each keeps a handle open
/// at the host for the region's reader (a file descriptor on Linux). More
/// than a channel starts with, and those a writer that maps each as it
/// comes asks for meanwhile. The large ones are few enough by their own
/// limit, and are not counted here: neither kind takes the other's place.
pub const MAX_UNMAPPED: usize = 32;

/// A region to be made for a direct channel ([`Ledger::next`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Next {
    /// Its number, at both ends.
    pub number: u32,
    /// How long it is: a length regions are made at.
    pub len: usize,
    after: u32,
    given: Given,
}

/// A region given to its writer, which hasn't said it mapped it.
struct Unmapped<L> {
    number: u32,
    len: usize,
    /// What its reader's handle is made of.
    lane: L,
}

/// What a host has given for a direct channel, and may yet.
pub struct Ledger<L> {
    limits: Limits,
    given: Given,
    next: u32,
    unmapped: Vec<Unmapped<L>>,
}

impl<L> Ledger<L> {
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            given: Given { bytes: 0, large: 0 },
            next: 0,
            unmapped: Vec::new(),
        }
    }

    /// The region of `len` bytes or more to make next. `None` when there
    /// is to be none: none is that long, it would be past the limits, too
    /// many are yet to be mapped, or the numbers are spent. Nothing is
    /// counted till it is made ([`Ledger::made`]).
    pub fn next(&self, len: usize) -> Option<Next> {
        let class = class_len(len)?;
        let given = self.given.and(class, &self.limits)?;
        if self.limits.of(class) == Some(LimitOf::Bytes) && self.unmapped() >= MAX_UNMAPPED {
            return None;
        }
        Some(Next {
            number: self.next,
            len: class,
            after: self.next.checked_add(1)?,
            given,
        })
    }

    /// `next` was made, and its writer is told of it: `lane` is what its
    /// reader's handle is made of.
    pub fn made(&mut self, next: Next, lane: L) {
        self.given = next.given;
        self.next = next.after;
        self.unmapped.push(Unmapped {
            number: next.number,
            len: next.len,
            lane,
        });
    }

    /// The writer says it mapped the region `number`: how long it is, and
    /// what its reader's handle is made of. One it wasn't given, or said it
    /// mapped already, is its mistake.
    pub fn mapped(&mut self, number: u32) -> Result<(usize, L), BadMessage> {
        let i = self
            .unmapped
            .iter()
            .position(|region| region.number == number)
            .ok_or(BadMessage::UnknownRegion { number })?;
        let region = self.unmapped.swap_remove(i);
        Ok((region.len, region.lane))
    }

    /// The regions but the large ones that the writer has yet to map.
    fn unmapped(&self) -> usize {
        self.unmapped
            .iter()
            .filter(|region| self.limits.of(region.len) == Some(LimitOf::Bytes))
            .count()
    }

    /// What was given in all.
    pub const fn given(&self) -> Given {
        self.given
    }
}

#[cfg(test)]
mod tests {
    use super::super::region::{LargeRegions, MIN_REGION_LEN};
    use super::*;

    const MIN: usize = MIN_REGION_LEN;

    const LARGE: LargeRegions = LargeRegions {
        len: 8 * MIN,
        count: 2,
    };

    fn ledger(bytes: usize) -> Ledger<&'static str> {
        Ledger::new(Limits {
            bytes,
            large: Some(LARGE),
        })
    }

    fn give(ledger: &mut Ledger<&'static str>, len: usize) -> Option<(u32, usize)> {
        let next = ledger.next(len)?;
        ledger.made(next, "lane");
        Some((next.number, next.len))
    }

    #[test]
    fn regions_are_given_up_to_each_limit_and_numbered_in_turn() {
        let mut ledger = ledger(4 * MIN);
        assert_eq!(give(&mut ledger, 1), Some((0, MIN)));
        assert_eq!(give(&mut ledger, MIN + 1), Some((1, 2 * MIN)));
        assert_eq!(give(&mut ledger, 2 * MIN), None, "past the bytes there are");
        // The large ones are counted apart.
        assert_eq!(give(&mut ledger, 5 * MIN), Some((2, 8 * MIN)));
        assert_eq!(give(&mut ledger, 8 * MIN), Some((3, 8 * MIN)));
        assert_eq!(give(&mut ledger, 8 * MIN), None, "past how many there are");
        assert_eq!(give(&mut ledger, MIN), Some((4, MIN)));
        assert_eq!(give(&mut ledger, MIN), None);
        assert_eq!(give(&mut ledger, 9 * MIN), None, "longer than any");
        assert_eq!(
            ledger.given(),
            Given {
                bytes: 4 * MIN,
                large: 2
            }
        );
        // Mapped, they are the writer's all the same: no more is made.
        assert_eq!(ledger.mapped(1), Ok((2 * MIN, "lane")));
        assert_eq!(give(&mut ledger, MIN), None);
    }

    #[test]
    fn a_region_that_wasnt_made_counts_for_nothing() {
        let mut ledger = ledger(MIN);
        let next = ledger.next(MIN).unwrap();
        assert_eq!(ledger.next(MIN), Some(next));
        assert_eq!(ledger.given(), Given::default());
        assert_eq!(
            ledger.mapped(next.number),
            Err(BadMessage::UnknownRegion { number: 0 })
        );
        assert_eq!(give(&mut ledger, MIN), Some((0, MIN)));
    }

    #[test]
    fn a_region_is_mapped_once_and_only_one_given() {
        let mut ledger = ledger(4 * MIN);
        give(&mut ledger, MIN);
        give(&mut ledger, 2 * MIN);
        assert_eq!(
            ledger.mapped(2),
            Err(BadMessage::UnknownRegion { number: 2 })
        );
        assert_eq!(ledger.mapped(1), Ok((2 * MIN, "lane")));
        assert_eq!(
            ledger.mapped(1),
            Err(BadMessage::UnknownRegion { number: 1 })
        );
        assert_eq!(ledger.mapped(0), Ok((MIN, "lane")));
    }

    #[test]
    fn one_that_maps_nothing_is_given_no_more_and_the_large_ones_are_apart() {
        let mut ledger = ledger(1 << 30);
        for number in 0..MAX_UNMAPPED {
            assert_eq!(give(&mut ledger, MIN), Some((number as u32, MIN)));
        }
        assert_eq!(give(&mut ledger, MIN), None);
        // A video's isn't kept from it by the tiles on their way, nor
        // counted with them.
        assert!(give(&mut ledger, 8 * MIN).is_some());
        assert!(ledger.mapped(7).is_ok());
        assert!(give(&mut ledger, MIN).is_some());
        assert_eq!(give(&mut ledger, MIN), None);
        assert!(give(&mut ledger, 8 * MIN).is_some());
    }

    #[test]
    fn numbers_spent_give_no_more() {
        let mut ledger = ledger(1 << 30);
        ledger.next = u32::MAX - 1;
        assert_eq!(give(&mut ledger, MIN), Some((u32::MAX - 1, MIN)));
        assert_eq!(give(&mut ledger, MIN), None);
    }
}
