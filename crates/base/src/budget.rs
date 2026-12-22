//! A budget of bytes, or of anything else that is counted, shared by the
//! threads that charge it: what is charged is a [`Charge`], which gives it
//! back as it is dropped, so nothing charged is given back twice or forgotten
//! while the charge lives. The budget remembers the most it had in use at
//! once, for a reader to compare with its limit.
//!
//! The browser keeps one for each thing it holds for a renderer (the blobs
//! it keeps, the sounds it plays): Chromium has no such budget for a renderer
//! (its loads stream, and its blobs have one limit for the browser,
//! `storage::BlobMemoryController`).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A limit, what is charged to it now, and the most that ever was at once.
pub struct Budget {
    limit: u64,
    used: AtomicU64,
    peak: AtomicU64,
}

/// What [`Budget::try_charge`] and [`Charge::grow`] fail with: the budget
/// hasn't room for that much.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverBudget;

impl fmt::Display for OverBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("over budget")
    }
}

impl std::error::Error for OverBudget {}

impl Budget {
    /// A budget of `limit`, with nothing charged.
    pub const fn new(limit: u64) -> Self {
        Self {
            limit,
            used: AtomicU64::new(0),
            peak: AtomicU64::new(0),
        }
    }

    pub const fn limit(&self) -> u64 {
        self.limit
    }

    /// What is charged now.
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }

    /// The most that was charged at once.
    pub fn peak(&self) -> u64 {
        self.peak.load(Ordering::Acquire)
    }

    /// Charges `amount`, if there is room for it: given back as the charge
    /// is dropped.
    pub fn try_charge(self: &Arc<Self>, amount: u64) -> Result<Charge, OverBudget> {
        self.take(amount)?;
        Ok(Charge {
            budget: Arc::clone(self),
            amount,
        })
    }

    /// A charge of nothing yet, to [`grow`](Charge::grow).
    pub fn empty_charge(self: &Arc<Self>) -> Charge {
        Charge {
            budget: Arc::clone(self),
            amount: 0,
        }
    }

    fn take(&self, amount: u64) -> Result<(), OverBudget> {
        let before = self
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(amount).filter(|&sum| sum <= self.limit)
            })
            .map_err(|_| OverBudget)?;
        // `before + amount` fit the limit, as the update just checked.
        if let Some(now) = before.checked_add(amount) {
            self.peak.fetch_max(now, Ordering::AcqRel);
        }
        Ok(())
    }

    fn give_back(&self, amount: u64) {
        // Never short: `amount` was taken by the charge giving it back, and
        // only that charge gives it back.
        let given = self
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_sub(amount)
            });
        debug_assert!(given.is_ok(), "gave back more than was charged");
    }
}

impl fmt::Debug for Budget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Budget")
            .field("limit", &self.limit)
            .field("used", &self.used())
            .field("peak", &self.peak())
            .finish()
    }
}

/// What is charged to a [`Budget`], until it is dropped.
#[must_use = "a charge dropped gives back what it charged at once"]
pub struct Charge {
    budget: Arc<Budget>,
    amount: u64,
}

impl Charge {
    /// What it has charged.
    pub const fn amount(&self) -> u64 {
        self.amount
    }

    /// Charges `more` too, if there is room for it (a body that comes a
    /// piece at a time); if not, charges what it did.
    pub fn grow(&mut self, more: u64) -> Result<(), OverBudget> {
        self.budget.take(more)?;
        match self.amount.checked_add(more) {
            Some(amount) => {
                self.amount = amount;
                Ok(())
            }
            // Can't be: both are in the budget at once, under its limit.
            None => {
                self.budget.give_back(more);
                Err(OverBudget)
            }
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.budget.give_back(self.amount);
    }
}

impl fmt::Debug for Charge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Charge")
            .field("amount", &self.amount)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_charge_is_given_back_as_it_is_dropped() {
        let budget = Arc::new(Budget::new(10));
        let charge = budget.try_charge(4).unwrap();
        assert_eq!((budget.used(), charge.amount()), (4, 4));
        drop(charge);
        assert_eq!((budget.used(), budget.peak()), (0, 4));
    }

    #[test]
    fn an_empty_charge_grows() {
        let budget = Arc::new(Budget::new(10));
        let mut charge = budget.empty_charge();
        assert_eq!(budget.used(), 0);
        charge.grow(6).unwrap();
        assert_eq!((charge.amount(), budget.used(), budget.peak()), (6, 6, 6));
        drop(charge);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn what_has_no_room_isnt_charged() {
        let budget = Arc::new(Budget::new(10));
        let _held = budget.try_charge(7).unwrap();
        assert_eq!(budget.try_charge(4).unwrap_err(), OverBudget);
        let mut charge = budget.try_charge(3).unwrap();
        assert_eq!(charge.grow(1), Err(OverBudget));
        assert_eq!((charge.amount(), budget.used()), (3, 10));
    }

    #[test]
    fn a_sum_past_the_largest_number_is_over() {
        let budget = Arc::new(Budget::new(u64::MAX));
        let mut charge = budget.try_charge(u64::MAX).unwrap();
        assert_eq!(budget.try_charge(1).unwrap_err(), OverBudget);
        assert_eq!(charge.grow(1), Err(OverBudget));
        drop(charge);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn a_charge_kept_from_dropping_stays_charged() {
        let budget = Arc::new(Budget::new(10));
        std::mem::forget(budget.try_charge(6).unwrap());
        assert_eq!(budget.used(), 6);
    }

    #[derive(Debug, Clone, Copy)]
    enum Op {
        Charge(u64),
        Grow(usize, u64),
        Drop(usize),
    }

    /// Every sequence of a few charges, growths and drops, of amounts
    /// around the limit, against a model: a list of what each charge has.
    #[test]
    fn every_short_sequence_matches_the_model() {
        const LIMIT: u64 = 3;
        const AMOUNTS: [u64; 5] = [0, 1, 2, 3, 4];
        const DEPTH: usize = 5;

        fn ops_after(live: &[Option<u64>]) -> Vec<Op> {
            let mut ops: Vec<Op> = AMOUNTS.iter().map(|&n| Op::Charge(n)).collect();
            for (i, held) in live.iter().enumerate() {
                if held.is_some() {
                    ops.extend(AMOUNTS.iter().map(|&n| Op::Grow(i, n)));
                    ops.push(Op::Drop(i));
                }
            }
            ops
        }

        fn apply(model: &mut Vec<Option<u64>>, op: Op) {
            let used: u64 = model.iter().flatten().sum();
            match op {
                Op::Charge(n) => model.push((used + n <= LIMIT).then_some(n)),
                Op::Grow(i, n) => {
                    if used + n <= LIMIT {
                        model[i] = model[i].map(|held| held + n);
                    }
                }
                Op::Drop(i) => model[i] = None,
            }
        }

        fn replay(ops: &[Op]) {
            let budget = Arc::new(Budget::new(LIMIT));
            let mut charges: Vec<Option<Charge>> = Vec::new();
            let mut model: Vec<Option<u64>> = Vec::new();
            let mut peak = 0;
            for &op in ops {
                match op {
                    Op::Charge(n) => {
                        charges.push(budget.try_charge(n).ok());
                    }
                    Op::Grow(i, n) => {
                        let charge = charges[i].as_mut().unwrap();
                        let before = charge.amount();
                        if charge.grow(n).is_err() {
                            assert_eq!(charge.amount(), before, "{ops:?}");
                        }
                    }
                    Op::Drop(i) => charges[i] = None,
                }
                apply(&mut model, op);
                let used: u64 = model.iter().flatten().sum();
                peak = peak.max(used);
                let held: Vec<Option<u64>> = charges
                    .iter()
                    .map(|charge| charge.as_ref().map(Charge::amount))
                    .collect();
                assert_eq!(held, model, "{ops:?}");
                assert_eq!((budget.used(), budget.peak()), (used, peak), "{ops:?}");
            }
            drop(charges);
            assert_eq!(budget.used(), 0, "{ops:?}");
        }

        fn walk(ops: &mut Vec<Op>, model: &[Option<u64>], sequences: &mut usize) {
            if ops.len() == DEPTH {
                replay(ops);
                *sequences += 1;
                return;
            }
            for op in ops_after(model) {
                let mut next = model.to_vec();
                apply(&mut next, op);
                ops.push(op);
                walk(ops, &next, sequences);
                ops.pop();
            }
        }

        let mut sequences = 0;
        walk(&mut Vec::new(), &[], &mut sequences);
        assert!(sequences > 100_000, "{sequences}");
    }

    /// Threads charging, growing and dropping at once: never over the
    /// limit, and nothing left once every charge is dropped.
    #[test]
    fn threads_at_once_stay_within_the_limit() {
        const LIMIT: u64 = 100;
        let budget = Arc::new(Budget::new(LIMIT));
        let threads: Vec<_> = (0..8u64)
            .map(|seed| {
                let budget = Arc::clone(&budget);
                std::thread::spawn(move || {
                    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
                    let mut next = move || {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        state
                    };
                    let mut held: Vec<Charge> = Vec::new();
                    for _ in 0..20_000 {
                        match next() % 4 {
                            0 | 1 => {
                                if let Ok(charge) = budget.try_charge(next() % 30) {
                                    held.push(charge);
                                }
                            }
                            2 => {
                                if let Some(charge) = held.last_mut() {
                                    let _ = charge.grow(next() % 10);
                                }
                            }
                            _ => {
                                if !held.is_empty() {
                                    let at = (next() as usize) % held.len();
                                    drop(held.swap_remove(at));
                                }
                            }
                        }
                        assert!(budget.used() <= LIMIT);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(budget.used(), 0);
        assert!(budget.peak() <= LIMIT && budget.peak() > 0);
    }
}
