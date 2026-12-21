//! The ancestor bloom filter (Blink's `SelectorFilter`, Ladybird's
//! `AncestorFilter`): the names of the elements above the one being styled,
//! so that a selector whose ancestors' names aren't all among them is passed
//! over without matching. Uses the same 24-bit hash layout (two 12-bit slots
//! over 4,096 counters) as `selectors::parser::AncestorHashes::packed_hashes`,
//! with a 512-byte L1 bitset mirror (`[u64; 64]`) kept in sync with the
//! counters so candidate probes stay in L1 cache. The walk pushes an element
//! as it goes down into its children and pops it as it comes back up.

use css::selector::name_hash;
use dom::{Cx, NodeRef, names};
use selectors::bloom::BLOOM_HASH_MASK;

const KEY_BITS: u32 = 12;
const SLOT_COUNT: usize = 1 << KEY_BITS;
const KEY_MASK: u32 = (1 << KEY_BITS) - 1;
const BIT_WORDS: usize = SLOT_COUNT / 64;

pub(crate) struct StyleBloom {
    /// One bit per slot (512 bytes), mirrored from `counters` so hot probes
    /// read only L1-resident bit words without dereferencing the 4 KiB
    /// counter array.
    bits: [u64; BIT_WORDS],
    counters: Box<[u8; SLOT_COUNT]>,
    /// True once any counter hit `u8::MAX`, so the filter resets cleanly when
    /// it drains back to empty.
    saturated: bool,
    /// Where each pushed element's hashes start in `hashes`, from the root
    /// down.
    pushed: Vec<usize>,
    hashes: Vec<u32>,
}

impl StyleBloom {
    pub(crate) fn new() -> Self {
        Self {
            bits: [0; BIT_WORDS],
            counters: Box::new([0; SLOT_COUNT]),
            saturated: false,
            pushed: Vec::new(),
            hashes: Vec::new(),
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn depth(&self) -> usize {
        self.pushed.len()
    }

    #[inline(always)]
    fn slots(hash: u32) -> (usize, usize) {
        (
            (hash & KEY_MASK) as usize,
            ((hash >> KEY_BITS) & KEY_MASK) as usize,
        )
    }

    #[inline(always)]
    fn insert_slot(&mut self, slot: usize) {
        let next = self.counters[slot].saturating_add(1);
        self.counters[slot] = next;
        if next == u8::MAX {
            self.saturated = true;
        }
        self.bits[slot >> 6] |= 1u64 << (slot & 63);
    }

    #[inline(always)]
    fn remove_slot(bits: &mut [u64; BIT_WORDS], counters: &mut [u8; SLOT_COUNT], slot: usize) {
        let count = counters[slot];
        if count != u8::MAX {
            let next = count.saturating_sub(1);
            counters[slot] = next;
            if next == 0 {
                bits[slot >> 6] &= !(1u64 << (slot & 63));
            }
        }
    }

    #[inline(always)]
    fn insert_hash(&mut self, hash: u32) {
        let (first, second) = Self::slots(hash);
        self.insert_slot(first);
        self.insert_slot(second);
    }

    #[inline(always)]
    fn remove_hash(bits: &mut [u64; BIT_WORDS], counters: &mut [u8; SLOT_COUNT], hash: u32) {
        let (first, second) = Self::slots(hash);
        Self::remove_slot(bits, counters, first);
        Self::remove_slot(bits, counters, second);
    }

    #[inline(always)]
    pub(crate) fn might_contain_hash(&self, hash: u32) -> bool {
        let (first, second) = Self::slots(hash);
        (self.bits[first >> 6] & (1u64 << (first & 63))) != 0
            && (self.bits[second >> 6] & (1u64 << (second & 63))) != 0
    }

    /// Whether every non-zero ancestor hash in `packed_hashes` (from
    /// `selectors::parser::AncestorHashes::packed_hashes`, 3 hashes in the low
    /// 24 bits and the 4th across the high bytes) is present in this filter.
    #[inline(always)]
    pub(crate) fn might_contain_all(&self, packed_hashes: [u32; 3]) -> bool {
        let [w0, w1, w2] = packed_hashes;
        let h0 = w0 & BLOOM_HASH_MASK;
        if h0 == 0 {
            return true;
        }
        if !self.might_contain_hash(h0) {
            return false;
        }
        let h1 = w1 & BLOOM_HASH_MASK;
        if h1 == 0 {
            return true;
        }
        if !self.might_contain_hash(h1) {
            return false;
        }
        let h2 = w2 & BLOOM_HASH_MASK;
        if h2 == 0 {
            return true;
        }
        if !self.might_contain_hash(h2) {
            return false;
        }
        let h3 = (w0 >> 24) | ((w1 >> 24) << 8) | ((w2 >> 24) << 16);
        h3 == 0 || self.might_contain_hash(h3)
    }

    /// `element`'s names in: the walk goes into its children.
    pub(crate) fn push<'gc>(&mut self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) {
        self.pushed.push(self.hashes.len());
        each_hash(cx, element, |hash| {
            self.insert_hash(hash);
            self.hashes.push(hash);
        });
    }

    /// Pushes precomputed ancestor hashes from a `FlatTree` node without
    /// touching DOM or thread-local name tables.
    pub(crate) fn push_precomputed(
        &mut self,
        local_hash: u32,
        namespace_hash: u32,
        id_hash: Option<u32>,
        classes: &[dom::ClassName],
    ) {
        self.pushed.push(self.hashes.len());
        self.insert_hash(local_hash);
        self.hashes.push(local_hash);
        self.insert_hash(namespace_hash);
        self.hashes.push(namespace_hash);
        if let Some(id_hash) = id_hash {
            self.insert_hash(id_hash);
            self.hashes.push(id_hash);
        }
        for class in classes {
            self.insert_hash(class.hash);
            self.hashes.push(class.hash);
        }
    }

    /// The last pushed element's names out: the walk is back from its
    /// children.
    pub(crate) fn pop(&mut self) {
        let start = self.pushed.pop().expect("something pushed");
        if self.pushed.is_empty() && self.saturated {
            self.hashes.clear();
            self.bits.fill(0);
            self.counters.fill(0);
            self.saturated = false;
            return;
        }
        for hash in self.hashes.drain(start..) {
            Self::remove_hash(&mut self.bits, &mut self.counters, hash);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pushed.is_empty() && self.hashes.is_empty() && self.bits.iter().all(|&word| word == 0)
    }

    /// Removes every still-pushed hash so the filter can be reused across
    /// walks without re-zeroing its 4 KiB counting array in the common case.
    pub(crate) fn clear(&mut self) {
        if self.saturated {
            self.hashes.clear();
            self.bits.fill(0);
            self.counters.fill(0);
            self.saturated = false;
        } else {
            for hash in self.hashes.drain(..) {
                Self::remove_hash(&mut self.bits, &mut self.counters, hash);
            }
        }
        self.pushed.clear();
        self.shrink_if_large();
    }

    /// Caps the side-table capacities retained between recalcs so a single
    /// deep or class-heavy walk doesn't pin excess memory on the engine.
    pub(crate) fn shrink_if_large(&mut self) {
        const MAX_RETAINED_CAPACITY: usize = 1024;
        if self.pushed.capacity() > MAX_RETAINED_CAPACITY {
            self.pushed.shrink_to(MAX_RETAINED_CAPACITY);
        }
        if self.hashes.capacity() > MAX_RETAINED_CAPACITY {
            self.hashes.shrink_to(MAX_RETAINED_CAPACITY);
        }
    }
}

/// Each name of `element` a selector's ancestor may name (its local name,
/// its namespace, its id, its classes), by its `name_hash`, as `css`
/// hashes a selector's. The namespace too: the UA stylesheet's every
/// compound names HTML's (its default namespace), which `selectors` puts
/// in the ancestors' hashes.
pub(crate) fn each_hash<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>, mut f: impl FnMut(u32)) {
    if let Some(name) = cx.qualified_name(element) {
        let ids = name.ids();
        f(names::lower_hash(ids.local));
        f(names::lower_hash(ids.namespace));
    }
    if let Some(id) = cx.attribute_value_by_id(element, names::ID) {
        f(name_hash(&id.borrow().to_str()));
    }
    for class in cx.class_names(element) {
        f(class.hash);
    }
}

#[cfg(test)]
mod tests {
    use selectors::bloom::BloomFilter;
    use selectors::matching::{QuirksMode, selector_may_match};
    use selectors::parser::AncestorHashes;

    use super::*;

    #[test]
    fn clear_removes_pushed_hashes_from_filter() {
        let mut bloom = StyleBloom::new();
        let hash = name_hash("outer");
        bloom.pushed.push(0);
        bloom.insert_hash(hash);
        bloom.hashes.push(hash);
        assert!(bloom.might_contain_hash(hash));
        bloom.clear();
        assert!(bloom.is_empty());
        assert!(!bloom.might_contain_hash(hash));
    }

    #[test]
    fn l1_mirror_matches_selectors_bloom_filter_for_all_four_packed_hashes() {
        let mut log = css::stylesheet::ParseLog::default();
        let sheet = css::stylesheet::Stylesheet::parse(
            ".alpha .beta .gamma .delta p { color: red }",
            css::stylesheet::Origin::Author,
            &mut log,
        );
        let css::stylesheet::CssRule::Style(rule) = &sheet.rules[0] else {
            panic!("expected style rule");
        };
        let selector = &rule.selectors.slice()[0];
        let ancestor_hashes = AncestorHashes::new(selector, QuirksMode::NoQuirks);
        let packed = ancestor_hashes.packed_hashes;
        let fourth = (packed[0] >> 24) | ((packed[1] >> 24) << 8) | ((packed[2] >> 24) << 16);
        assert_ne!(packed[0] & BLOOM_HASH_MASK, 0);
        assert_ne!(packed[1] & BLOOM_HASH_MASK, 0);
        assert_ne!(packed[2] & BLOOM_HASH_MASK, 0);
        assert_ne!(fourth, 0, "4-ancestor selector should populate 4th hash");

        let names = ["alpha", "beta", "gamma", "delta"];
        let hashes = names.map(name_hash);
        // Check all 16 subsets against `selectors::bloom::BloomFilter`.
        for mask in 0u8..16 {
            let mut ours = StyleBloom::new();
            let mut reference = BloomFilter::new();
            for (bit, &hash) in hashes.iter().enumerate() {
                if (mask & (1 << bit)) != 0 {
                    ours.pushed.push(ours.hashes.len());
                    ours.insert_hash(hash);
                    ours.hashes.push(hash);
                    reference.insert_hash(hash);
                }
            }
            assert_eq!(
                ours.might_contain_all(packed),
                selector_may_match(&ancestor_hashes, &reference),
                "mismatch for subset mask {mask:04b}"
            );
            // Popping back to empty must clear every bit.
            while !ours.pushed.is_empty() {
                ours.pop();
            }
            assert!(ours.is_empty());
        }
    }

    #[test]
    fn duplicate_pushes_keep_bit_until_last_pop_and_saturation_clears_on_drain() {
        let mut bloom = StyleBloom::new();
        let hash = name_hash("repeated");
        for _ in 0..3 {
            bloom.pushed.push(bloom.hashes.len());
            bloom.insert_hash(hash);
            bloom.hashes.push(hash);
        }
        bloom.pop();
        assert!(bloom.might_contain_hash(hash));
        bloom.pop();
        assert!(bloom.might_contain_hash(hash));
        bloom.pop();
        assert!(bloom.is_empty());
        assert!(!bloom.might_contain_hash(hash));

        // Saturate a counter past u8::MAX (255), then verify draining resets cleanly.
        for _ in 0..260 {
            bloom.pushed.push(bloom.hashes.len());
            bloom.insert_hash(hash);
            bloom.hashes.push(hash);
        }
        assert!(bloom.saturated);
        for _ in 0..259 {
            bloom.pop();
            assert!(bloom.might_contain_hash(hash));
        }
        bloom.pop();
        assert!(bloom.is_empty());
        assert!(!bloom.saturated);
        assert!(!bloom.might_contain_hash(hash));
    }
}
