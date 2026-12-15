//! Monotonic barrier-epoch retirement tracking for cross-process object IDs.
//!
//! When the browser retires or revokes an object (a frame token, a Viz embed
//! grant, a WebSocket ID, or a MessagePort ID), messages referencing that ID
//! from a well-behaved renderer may still be in flight on the shared control
//! channel. [`RetiredSet`] keeps retired keys alongside a monotonic `epoch`
//! until the peer acknowledges applying the retirement (`ack(epoch)`), at
//! which point every entry retired at or before `epoch` is deterministically
//! reclaimed.
//!
//! Never evicts unacknowledged entries: hitting [`MAX_RETIRED_ENTRIES`] returns
//! [`RetiredOverflow`] so callers can terminate a wedged or compromised peer
//! withholding acks while churning objects instead of breaking the
//! no-false-bad-message invariant.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// Default hard cap on simultaneously unacknowledged retired keys per renderer
/// per subsystem (~2 MiB worst case for 16-byte tokens). Well-behaved peers
/// acknowledge retirements promptly and keep the live set small; exceeding this
/// cap indicates a wedged or compromised peer withholding acks while churning.
pub const MAX_RETIRED_ENTRIES: usize = 65_536;

/// Returned by [`RetiredSet::ack`] when a peer reports an `epoch` greater than
/// the highest epoch issued by this set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAck {
    pub acked: u64,
    pub current: u64,
}

/// Returned by [`RetiredSet::try_retire`] / [`RetiredSet::try_retire_with`]
/// when inserting a new unacknowledged entry would exceed capacity (or exhaust
/// the 64-bit epoch counter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetiredOverflow {
    pub len: usize,
    pub capacity: usize,
}

/// Tracks retired object keys `K` (with optional metadata `V`) until the peer
/// acknowledges the monotonic retirement barrier `epoch`.
#[derive(Debug, Clone)]
pub struct RetiredSet<K, V = ()> {
    current_epoch: u64,
    acked_epoch: u64,
    capacity: usize,
    entries: HashMap<K, (u64, V)>,
    by_epoch: VecDeque<(u64, K)>,
}

impl<K, V> Default for RetiredSet<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> RetiredSet<K, V> {
    /// Creates an empty set bounded by [`MAX_RETIRED_ENTRIES`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(MAX_RETIRED_ENTRIES)
    }

    /// Creates an empty set bounded by `capacity` distinct unacknowledged keys.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            current_epoch: 0,
            acked_epoch: 0,
            capacity,
            entries: HashMap::new(),
            by_epoch: VecDeque::new(),
        }
    }

    /// Highest epoch issued by this set (`0` before any retirement).
    #[must_use]
    pub const fn current_epoch(&self) -> u64 {
        self.current_epoch
    }

    /// Highest epoch acknowledged by the peer (`0` before any ack).
    #[must_use]
    pub const fn acked_epoch(&self) -> u64 {
        self.acked_epoch
    }

    /// Number of distinct keys currently retained awaiting peer ack.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no retired keys are awaiting peer ack.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Configured maximum number of distinct unacknowledged keys.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Drops all tracked keys and resets epochs (e.g. when a peer exits).
    pub fn clear(&mut self) {
        self.current_epoch = 0;
        self.acked_epoch = 0;
        self.entries.clear();
        self.by_epoch.clear();
    }
}

impl<K: Eq + Hash + Clone> RetiredSet<K, ()> {
    /// Retires `key` at a fresh monotonic epoch and returns that epoch to send
    /// to the peer as an ack barrier.
    pub fn try_retire(&mut self, key: K) -> Result<u64, RetiredOverflow> {
        self.try_retire_with(key, ())
    }
}

impl<K: Eq + Hash + Clone, V> RetiredSet<K, V> {
    /// Retires `key` with associated `value` at a fresh monotonic epoch and
    /// returns that epoch to send to the peer.
    pub fn try_retire_with(&mut self, key: K, value: V) -> Result<u64, RetiredOverflow> {
        let is_new = !self.entries.contains_key(&key);
        if is_new && self.entries.len() >= self.capacity {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        }
        let Some(epoch) = self.current_epoch.checked_add(1) else {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        };
        self.current_epoch = epoch;
        self.insert_at(epoch, key, value);
        Ok(epoch)
    }

    /// Retires `key` with associated `value` at a caller-supplied monotonic
    /// `epoch` (`>= current_epoch`, e.g. a per-renderer epoch shared across
    /// tabs). Returns [`RetiredOverflow`] if inserting a new key would exceed
    /// `capacity` or `epoch < current_epoch`.
    pub fn try_retire_at_with(
        &mut self,
        epoch: u64,
        key: K,
        value: V,
    ) -> Result<(), RetiredOverflow> {
        let is_new = !self.entries.contains_key(&key);
        if is_new && self.entries.len() >= self.capacity {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        }
        if epoch < self.current_epoch {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        }
        self.current_epoch = epoch;
        self.insert_at(epoch, key, value);
        Ok(())
    }

    /// Retires every `(key, value)` in `items` at a single shared monotonic
    /// epoch (or returns `Ok(None)` when `items` is empty). Either all new keys
    /// fit within `capacity` or none are inserted.
    pub fn try_retire_batch_with<I>(&mut self, items: I) -> Result<Option<u64>, RetiredOverflow>
    where
        I: IntoIterator<Item = (K, V)>,
    {
        let items: Vec<(K, V)> = items.into_iter().collect();
        if items.is_empty() {
            return Ok(None);
        }
        let mut additional = 0usize;
        for (idx, (key, _)) in items.iter().enumerate() {
            let duplicate_in_batch = items
                .get(..idx)
                .is_some_and(|prev| prev.iter().any(|(k, _)| k == key));
            if !duplicate_in_batch && !self.entries.contains_key(key) {
                additional = additional.saturating_add(1);
            }
        }
        if self.entries.len().saturating_add(additional) > self.capacity {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        }
        let Some(epoch) = self.current_epoch.checked_add(1) else {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        };
        self.current_epoch = epoch;
        for (key, value) in items {
            self.insert_at(epoch, key, value);
        }
        Ok(Some(epoch))
    }

    /// Retires every `(key, value)` in `items` at a caller-supplied monotonic
    /// `epoch` (`>= current_epoch`). Either all new keys fit within `capacity`
    /// or none are inserted.
    pub fn try_retire_batch_at_with<I>(
        &mut self,
        epoch: u64,
        items: I,
    ) -> Result<bool, RetiredOverflow>
    where
        I: IntoIterator<Item = (K, V)>,
    {
        let items: Vec<(K, V)> = items.into_iter().collect();
        if items.is_empty() {
            return Ok(false);
        }
        if epoch < self.current_epoch {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        }
        let mut additional = 0usize;
        for (idx, (key, _)) in items.iter().enumerate() {
            let duplicate_in_batch = items
                .get(..idx)
                .is_some_and(|prev| prev.iter().any(|(k, _)| k == key));
            if !duplicate_in_batch && !self.entries.contains_key(key) {
                additional = additional.saturating_add(1);
            }
        }
        if self.entries.len().saturating_add(additional) > self.capacity {
            return Err(RetiredOverflow {
                len: self.entries.len(),
                capacity: self.capacity,
            });
        }
        self.current_epoch = epoch;
        for (key, value) in items {
            self.insert_at(epoch, key, value);
        }
        Ok(true)
    }

    fn insert_at(&mut self, epoch: u64, key: K, value: V) {
        self.entries.insert(key.clone(), (epoch, value));
        self.by_epoch.push_back((epoch, key));
        // Compact superseded queue entries if the same key is repeatedly retired
        // without intervening acks, bounding queue memory to `2 * capacity`.
        if self.by_epoch.len() > self.capacity.saturating_mul(2) {
            let entries = &self.entries;
            self.by_epoch
                .retain(|(e, k)| entries.get(k).is_some_and(|(latest, _)| *latest == *e));
        }
    }

    /// Whether `key` is currently retained in the unacknowledged retired set.
    #[must_use]
    pub fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    /// Returns the metadata stored for retired `key`, if present.
    #[must_use]
    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|(_, v)| v)
    }

    /// Removes `key` early when the caller knows the key is being re-issued or
    /// its peer-side state is gone (e.g. renderer exit). Returns its stored
    /// metadata if present.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.entries.remove(key).map(|(_, v)| v)
    }

    /// Iterates over all distinct keys currently retained awaiting peer ack.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.keys()
    }

    /// Acknowledges that the peer has applied all retirements up to `epoch` and
    /// reclaims every entry whose latest retirement epoch is `<= epoch`.
    ///
    /// Rejects forged epochs strictly greater than [`Self::current_epoch`];
    /// older or duplicate acks (`epoch <= acked_epoch`) are harmless no-ops.
    pub fn ack(&mut self, epoch: u64) -> Result<usize, InvalidAck> {
        if epoch > self.current_epoch {
            return Err(InvalidAck {
                acked: epoch,
                current: self.current_epoch,
            });
        }
        Ok(self.reclaim_through(epoch, None))
    }

    /// Like [`Self::ack`], returning the reclaimed keys so callers maintaining
    /// secondary lookup indices stay in sync.
    pub fn ack_reclaimed(&mut self, epoch: u64) -> Result<Vec<K>, InvalidAck> {
        if epoch > self.current_epoch {
            return Err(InvalidAck {
                acked: epoch,
                current: self.current_epoch,
            });
        }
        let mut reclaimed = Vec::new();
        let _ = self.reclaim_through(epoch, Some(&mut reclaimed));
        Ok(reclaimed)
    }

    /// Reclaims every entry with latest retirement epoch `<= epoch` after an
    /// outer per-renderer coordinator has already validated that `epoch` does
    /// not exceed the renderer's global issued epoch.
    pub fn ack_up_to(&mut self, epoch: u64) -> usize {
        if epoch > self.current_epoch {
            self.current_epoch = epoch;
        }
        self.reclaim_through(epoch, None)
    }

    /// Like [`Self::ack_up_to`], returning the reclaimed keys so callers
    /// maintaining secondary lookup indices stay in sync.
    pub fn ack_up_to_reclaimed(&mut self, epoch: u64) -> Vec<K> {
        if epoch > self.current_epoch {
            self.current_epoch = epoch;
        }
        let mut reclaimed = Vec::new();
        let _ = self.reclaim_through(epoch, Some(&mut reclaimed));
        reclaimed
    }

    fn reclaim_through(&mut self, epoch: u64, mut out: Option<&mut Vec<K>>) -> usize {
        if epoch <= self.acked_epoch {
            return 0;
        }
        self.acked_epoch = epoch;
        let mut reclaimed = 0usize;
        while let Some(&(entry_epoch, _)) = self.by_epoch.front() {
            if entry_epoch > epoch {
                break;
            }
            let Some((entry_epoch, key)) = self.by_epoch.pop_front() else {
                break;
            };
            if self
                .entries
                .get(&key)
                .is_some_and(|(latest, _)| *latest == entry_epoch)
            {
                self.entries.remove(&key);
                if let Some(vec) = out.as_deref_mut() {
                    vec.push(key);
                }
                reclaimed = reclaimed.saturating_add(1);
            }
        }
        reclaimed
    }
}

#[cfg(test)]
mod tests {
    use super::{InvalidAck, MAX_RETIRED_ENTRIES, RetiredOverflow, RetiredSet};

    #[test]
    fn retire_and_ack_reclaim_deterministically_in_epoch_order() {
        let mut set = RetiredSet::new();
        assert_eq!(set.current_epoch(), 0);
        assert_eq!(set.acked_epoch(), 0);
        assert!(set.is_empty());
        assert_eq!(set.capacity(), MAX_RETIRED_ENTRIES);
        assert_eq!(set.ack(0), Ok(0));

        let e1 = set.try_retire(10u64).unwrap();
        let e2 = set.try_retire(20u64).unwrap();
        let e3 = set.try_retire(30u64).unwrap();
        assert_eq!((e1, e2, e3), (1, 2, 3));
        assert!(set.contains(&10));
        assert!(set.contains(&20));
        assert!(set.contains(&30));
        assert!(!set.contains(&99));

        // Partial ack reclaims only entries <= acked epoch.
        assert_eq!(set.ack(e2), Ok(2));
        assert_eq!(set.acked_epoch(), e2);
        assert!(!set.contains(&10));
        assert!(!set.contains(&20));
        assert!(set.contains(&30));
        assert_eq!(set.len(), 1);

        // Stale or duplicate ack is a no-op.
        assert_eq!(set.ack(e1), Ok(0));
        assert_eq!(set.ack(e2), Ok(0));
        assert!(set.contains(&30));

        // Final ack drains the set completely.
        assert_eq!(set.ack(e3), Ok(1));
        assert!(set.is_empty());
    }

    #[test]
    fn forged_future_ack_is_rejected_without_mutating_state() {
        let mut set = RetiredSet::new();
        assert_eq!(
            set.ack(1),
            Err(InvalidAck {
                acked: 1,
                current: 0
            })
        );
        let e1 = set.try_retire("a").unwrap();
        assert_eq!(
            set.ack(e1 + 1),
            Err(InvalidAck {
                acked: 2,
                current: 1
            })
        );
        assert_eq!(set.acked_epoch(), 0);
        assert!(set.contains(&"a"));
    }

    #[test]
    fn re_retiring_key_updates_epoch_so_old_ack_does_not_evict_it() {
        let mut set = RetiredSet::with_capacity(4);
        let e1 = set.try_retire_with(7u32, "first").unwrap();
        let e2 = set.try_retire_with(7u32, "second").unwrap();
        assert_eq!(set.len(), 1);
        assert_eq!(set.get(&7), Some(&"second"));

        // Acking e1 must keep key 7 because its latest retirement is e2.
        assert_eq!(set.ack(e1), Ok(0));
        assert!(set.contains(&7));
        assert_eq!(set.get(&7), Some(&"second"));

        assert_eq!(set.ack(e2), Ok(1));
        assert!(!set.contains(&7));
    }

    #[test]
    fn capacity_overflow_rejects_new_keys_without_evicting_unacked_entries() {
        let mut set = RetiredSet::with_capacity(2);
        let e1 = set.try_retire(1u32).unwrap();
        let e2 = set.try_retire(2u32).unwrap();
        assert_eq!(
            set.try_retire(3u32),
            Err(RetiredOverflow {
                len: 2,
                capacity: 2
            })
        );
        // Existing unacknowledged keys remain intact; current_epoch did not advance.
        assert!(set.contains(&1));
        assert!(set.contains(&2));
        assert!(!set.contains(&3));
        assert_eq!(set.current_epoch(), e2);

        // Updating an already-present key still succeeds and compacts queue growth.
        for _ in 0..10 {
            let _ = set.try_retire(1u32).unwrap();
        }
        assert!(set.by_epoch.len() <= set.capacity() * 2);

        // Reclaiming via ack frees capacity for new keys.
        assert_eq!(set.ack(e1), Ok(0)); // key 1 was re-retired at a newer epoch
        assert_eq!(set.ack(e2), Ok(1)); // key 2 reclaimed
        assert!(set.try_retire(3u32).is_ok());
    }

    #[test]
    fn batch_retire_is_atomic_on_overflow_and_shares_single_epoch() {
        let mut set = RetiredSet::with_capacity(3);
        assert_eq!(set.try_retire_batch_with(Vec::<(u32, u8)>::new()), Ok(None));

        let e1 = set
            .try_retire_batch_with([(1u32, 10u8), (2, 20), (1, 11)])
            .unwrap()
            .unwrap();
        assert_eq!(e1, 1);
        assert_eq!(set.len(), 2);
        assert_eq!(set.get(&1), Some(&11));
        assert_eq!(set.get(&2), Some(&20));

        // Adding two new distinct keys would exceed capacity 3: must fail atomically.
        assert_eq!(
            set.try_retire_batch_with([(3u32, 30u8), (4, 40)]),
            Err(RetiredOverflow {
                len: 2,
                capacity: 3
            })
        );
        assert_eq!(set.current_epoch(), e1);
        assert!(!set.contains(&3));
        assert!(!set.contains(&4));

        // Adding one new key + updating one existing key fits.
        let e2 = set
            .try_retire_batch_with([(2u32, 22u8), (3, 30)])
            .unwrap()
            .unwrap();
        assert_eq!(e2, 2);
        assert_eq!(set.len(), 3);
        assert_eq!(set.ack(e1), Ok(1)); // only key 1 had epoch == e1
        assert_eq!(set.ack(e2), Ok(2));
        assert!(set.is_empty());
    }
}
