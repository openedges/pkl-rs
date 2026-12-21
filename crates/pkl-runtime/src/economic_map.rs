//! Insertion slots and bucket links for the pinned Graal EconomicMap default strategy.
//!
//! The VM owns keys, values, identity shortcuts, and resumable hash/equality work.
//! This module never evaluates a key. In particular, callers publish the key and
//! value before hashing a newly appended slot, and retain this index if hashing
//! fails. Rebuilding publishes empty buckets before the first hash request; old
//! collision links survive until their own slot is rebuilt, as in the pinned JAR.
//! Removal, compression, and non-default equivalence strategies are not modeled.

use std::ops::Range;

pub trait SlotWord: Copy + Eq + std::fmt::Debug {
    const NONE: Self;
    fn encode(index: usize) -> Self;
    fn decode(self) -> Option<usize>;
}

impl SlotWord for u32 {
    const NONE: Self = Self::MAX;

    #[inline]
    fn encode(index: usize) -> Self {
        debug_assert!(index < Self::MAX as usize);
        index as Self
    }

    #[inline]
    fn decode(self) -> Option<usize> {
        (self != Self::MAX).then_some(self as usize)
    }
}

#[cfg(test)]
impl SlotWord for u8 {
    const NONE: Self = Self::MAX;

    #[inline]
    fn encode(index: usize) -> Self {
        debug_assert!(index < Self::MAX as usize);
        index as Self
    }

    #[inline]
    fn decode(self) -> Option<usize> {
        (self != Self::MAX).then_some(self as usize)
    }
}

#[cfg(test)]
impl SlotWord for u16 {
    const NONE: Self = Self::MAX;

    #[inline]
    fn encode(index: usize) -> Self {
        debug_assert!(index < Self::MAX as usize);
        index as Self
    }

    #[inline]
    fn decode(self) -> Option<usize> {
        (self != Self::MAX).then_some(self as usize)
    }
}

#[derive(Clone, Debug)]
struct WideIndex {
    links: Vec<Option<usize>>,
    buckets: Option<Box<[Option<usize>]>>,
}

#[derive(Clone, Debug)]
enum Table<W> {
    Compact(Box<[W]>),
    Wide(Box<WideIndex>),
}

#[derive(Clone, Debug)]
pub struct IndexCore<W: SlotWord = u32> {
    capacity: usize,
    links: Vec<W>,
    table: Option<Box<Table<W>>>,
    rehash_incomplete: bool,
}

impl<W: SlotWord> Default for IndexCore<W> {
    fn default() -> Self {
        Self {
            capacity: 0,
            links: Vec::new(),
            table: None,
            rehash_incomplete: false,
        }
    }
}

pub type EconomicMapIndex = IndexCore<u32>;

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<EconomicMapIndex>() == 48);

enum LinksRef<'a, W> {
    Compact(&'a [W]),
    Wide(&'a [Option<usize>]),
}

pub(crate) struct HashCandidates<'a, W: SlotWord = u32> {
    links: LinksRef<'a, W>,
    next: Option<usize>,
}

impl<W: SlotWord> Iterator for HashCandidates<'_, W> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        let index = self.next?;
        self.next = match self.links {
            LinksRef::Compact(links) => links[index].decode(),
            LinksRef::Wide(links) => links[index],
        };
        Some(index)
    }
}

impl<W: SlotWord> IndexCore<W> {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            // EconomicMapImpl.init leaves entries unallocated for sizes <= 4.
            capacity: if capacity > 4 { capacity } else { 0 },
            ..Self::default()
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self.table.as_deref() {
            Some(Table::Wide(wide)) => wide.links.len(),
            _ => self.links.len(),
        }
    }

    #[inline]
    pub(crate) fn has_hash(&self) -> bool {
        match self.table.as_deref() {
            Some(Table::Compact(_)) => true,
            Some(Table::Wide(wide)) => wide.buckets.is_some(),
            None => false,
        }
    }

    #[inline]
    fn bucket_len(&self) -> Option<usize> {
        match self.table.as_deref() {
            Some(Table::Compact(buckets)) => Some(buckets.len()),
            Some(Table::Wide(wide)) => wide.buckets.as_ref().map(|b| b.len()),
            None => None,
        }
    }

    /// Upgrades compact `W` storage to lossless `usize` storage before slot `W::NONE`
    /// is ever appended, preserving all existing links and buckets.
    #[cold]
    fn upgrade_to_wide(&mut self) {
        if matches!(self.table.as_deref(), Some(Table::Wide(_))) {
            return;
        }
        let wide_links: Vec<Option<usize>> = std::mem::take(&mut self.links)
            .into_iter()
            .map(W::decode)
            .collect();
        let wide_buckets = match self.table.take().map(|b| *b) {
            Some(Table::Compact(buckets)) => Some(
                buckets
                    .iter()
                    .copied()
                    .map(W::decode)
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            ),
            Some(Table::Wide(_)) => unreachable!(),
            None => None,
        };
        self.table = Some(Box::new(Table::Wide(Box::new(WideIndex {
            links: wide_links,
            buckets: wide_buckets,
        }))));
    }

    /// Returns the equality evaluation order, without filtering full hashes.
    /// The caller compares query identity first, then query.equals(stored).
    pub(crate) fn candidates(&self, hash: Option<i32>) -> Vec<usize> {
        match self.table.as_deref() {
            None => (0..self.links.len()).collect(),
            Some(Table::Compact(buckets)) => {
                let mut next = buckets
                    [bucket(hash.expect("hashed lookup needs a hash"), buckets.len())]
                .decode();
                let mut result = Vec::new();
                while let Some(index) = next {
                    result.push(index);
                    next = self.links[index].decode();
                }
                result
            }
            Some(Table::Wide(wide)) => {
                let Some(buckets) = &wide.buckets else {
                    return (0..wide.links.len()).collect();
                };
                let mut next =
                    buckets[bucket(hash.expect("hashed lookup needs a hash"), buckets.len())];
                let mut result = Vec::new();
                while let Some(index) = next {
                    result.push(index);
                    next = wide.links[index];
                }
                result
            }
        }
    }

    /// Zero-allocation iterator over collision-chain indices when `has_hash()` is true.
    #[inline]
    pub(crate) fn hash_candidates(&self, hash: i32) -> HashCandidates<'_, W> {
        match self.table.as_deref() {
            Some(Table::Compact(buckets)) => HashCandidates {
                links: LinksRef::Compact(&self.links),
                next: buckets[bucket(hash, buckets.len())].decode(),
            },
            Some(Table::Wide(wide)) => HashCandidates {
                links: LinksRef::Wide(&wide.links),
                next: wide
                    .buckets
                    .as_ref()
                    .and_then(|buckets| buckets[bucket(hash, buckets.len())]),
            },
            None => HashCandidates {
                links: LinksRef::Compact(&self.links),
                next: None,
            },
        }
    }

    /// True if the next `grow_before_append()` would cross a capacity-width
    /// threshold (256 or 65,536) and require a pre-publish rehash.
    #[inline]
    pub(crate) fn would_rehash_on_grow(&self) -> bool {
        let len = self.len();
        if len < self.capacity || self.capacity == 0 {
            return false;
        }
        let old_capacity = self.capacity;
        let new_capacity = old_capacity + 8.max(old_capacity / 2);
        (old_capacity < 256 && new_capacity >= 256)
            || (old_capacity < 65_536 && new_capacity > 65_536)
    }

    /// Reserves the next insertion slot. A true result requires a complete
    /// rehash before publishing the new key/value or calling `push`.
    pub(crate) fn grow_before_append(&mut self) -> bool {
        let len = self.len();
        if len < self.capacity {
            return false;
        }
        if self.capacity == 0 {
            self.capacity = 4;
            return false;
        }
        let old_capacity = self.capacity;
        self.capacity += 8.max(old_capacity / 2);
        (old_capacity < 256 && self.capacity >= 256)
            || (old_capacity < 65_536 && self.capacity > 65_536)
    }

    /// Publishes a distinct insertion after any capacity-triggered rehash.
    /// Replacements retain the original slot and do not call this method.
    pub(crate) fn push(&mut self) -> usize {
        let index = self.len();
        assert!(index < self.capacity, "reserve before appending");
        if !matches!(self.table.as_deref(), Some(Table::Wide(_)))
            && W::NONE.decode().is_none()
            && index >= (u32::MAX as usize).min(Self::compact_limit())
        {
            self.upgrade_to_wide();
        }
        match self.table.as_deref_mut() {
            Some(Table::Wide(wide)) => wide.links.push(None),
            _ => self.links.push(W::NONE),
        }
        index
    }

    #[inline]
    fn compact_limit() -> usize {
        // Every valid compact slot index `0..limit` encodes distinctly from `W::NONE`.
        let size = std::mem::size_of::<W>();
        if size >= 4 {
            u32::MAX as usize
        } else {
            (1usize << (size * 8)) - 1
        }
    }

    /// Publishes the empty replacement hash array and returns the insertion
    /// order in which the VM must hash keys, stopping immediately on failure.
    pub(crate) fn start_rehash(&mut self) -> Range<usize> {
        let len = self.len();
        let mut count = 4usize;
        while count <= len {
            count *= 2;
        }
        count *= if self.capacity < 256 { 4 } else { 2 };
        match self.table.as_deref_mut() {
            Some(Table::Wide(wide)) => {
                wide.buckets = Some(vec![None; count].into_boxed_slice());
            }
            _ => {
                self.table = Some(Box::new(Table::Compact(
                    vec![W::NONE; count].into_boxed_slice(),
                )));
            }
        }
        self.rehash_incomplete = true;
        0..len
    }

    /// Marks the active rehash as complete after every existing slot has been linked.
    #[inline]
    pub(crate) fn finish_rehash(&mut self) {
        self.rehash_incomplete = false;
    }

    /// True if a rehash wiped `buckets` and has not yet linked all existing slots.
    #[inline]
    pub(crate) fn is_rehash_incomplete(&self) -> bool {
        self.rehash_incomplete
    }

    /// Links one successfully hashed slot. A true result requests a full
    /// rehash and makes no changes. This branch occurs only on a collision;
    /// reaching the load threshold alone does not rebuild the table.
    pub(crate) fn put_hash(&mut self, index: usize, hash: i32, allow_rehash: bool) -> bool {
        assert!(index < self.len());
        match self.table.as_deref_mut().expect("hash array is published") {
            Table::Compact(buckets) => {
                let slot = bucket(hash, buckets.len());
                let previous = buckets[slot];
                if previous.decode().is_some() && allow_rehash {
                    return true;
                }
                assert_ne!(
                    previous.decode(),
                    Some(index),
                    "collision link would form a cycle"
                );
                buckets[slot] = W::encode(index);
                self.links[index] = previous;
                false
            }
            Table::Wide(wide) => {
                let buckets = wide.buckets.as_mut().expect("hash array is published");
                let slot = bucket(hash, buckets.len());
                let previous = buckets[slot];
                if previous.is_some() && allow_rehash {
                    return true;
                }
                assert_ne!(previous, Some(index), "collision link would form a cycle");
                buckets[slot] = Some(index);
                wide.links[index] = previous;
                false
            }
        }
    }

    pub(crate) fn should_rehash(&self) -> bool {
        let len = self.len();
        self.bucket_len()
            .is_some_and(|buckets_len| buckets_len < len + len / 2)
    }

    /// True if appending one more slot cannot trigger a capacity-threshold or
    /// load-factor rehash (`grow_before_append()` and `put_hash(..., should_rehash())`
    /// are both guaranteed false).
    #[inline]
    pub(crate) fn can_fast_append_no_rehash(&self) -> bool {
        if self.rehash_incomplete {
            return false;
        }
        let next_len = self.len() + 1;
        if next_len > self.capacity && self.capacity >= 160 {
            return false;
        }
        match self.bucket_len() {
            None => next_len <= 4,
            Some(buckets_len) => buckets_len >= next_len + next_len / 2,
        }
    }
}

fn bucket(hash: i32, count: usize) -> usize {
    let hash = hash as u32;
    ((hash ^ (hash >> 16)) as usize) & (count - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected orders, capacities, and visibility come from the pinned JAR's
    // M2Stage9MapProbe captures in target/m2/stage9-map-java-01, independently
    // recorded before these tests (collisions, failure-2, and growth). Signed
    // query and failed rebuild vectors are in stage9-map-java-02.
    fn append<W: SlotWord>(map: &mut IndexCore<W>, hashes: &mut Vec<i32>, hash: i32) {
        if map.grow_before_append() {
            rebuild(map, hashes);
        }
        let index = map.push();
        hashes.push(hash);
        if !map.has_hash() {
            if map.len() > 4 {
                rebuild(map, hashes);
            }
        } else if map.put_hash(index, hash, map.should_rehash()) {
            rebuild(map, hashes);
        }
    }

    fn rebuild<W: SlotWord>(map: &mut IndexCore<W>, hashes: &[i32]) {
        for index in map.start_rehash() {
            assert!(!map.put_hash(index, hashes[index], false));
        }
        map.finish_rehash();
    }

    #[test]
    fn fifth_insertion_switches_from_forward_to_reverse_collision_order() {
        let mut map = EconomicMapIndex::with_capacity(0);
        let mut hashes = Vec::new();
        for hash in [0, 32, 64, 96] {
            append(&mut map, &mut hashes, hash);
        }
        assert!(!map.has_hash());
        assert_eq!(map.candidates(None), [0, 1, 2, 3]);
        append(&mut map, &mut hashes, 128);
        assert_eq!(map.capacity, 12);
        assert_eq!(map.bucket_len().unwrap(), 32);
        // These are different full hashes in one bucket. No full-hash filter
        // removes the candidates whose hash differs from the query's 64.
        assert_eq!(map.candidates(Some(64)), [4, 3, 2, 1, 0]);
        assert_eq!(map.candidates(Some(1)), []);
        // Java's unsigned shift places both negative queries in bucket zero.
        assert_eq!(map.candidates(Some(-1)), [4, 3, 2, 1, 0]);
        assert_eq!(map.candidates(Some(i32::MIN)), [4, 3, 2, 1, 0]);
        assert_eq!(map.candidates(Some(0x1234_5678)), []);
    }

    #[test]
    fn failed_fifth_hash_keeps_published_slots_and_hides_unhashed_keys() {
        let mut map = EconomicMapIndex::default();
        for _ in 0..5 {
            assert!(!map.grow_before_append());
            map.push();
        }
        let mut pending = map.start_rehash();
        assert_eq!(pending.next(), Some(0));
        assert!(!map.put_hash(0, 0, false));
        assert_eq!(pending.next(), Some(1));
        assert!(!map.put_hash(1, 1, false));
        assert_eq!(pending.next(), Some(2));
        // The VM fails while hashing slot 2 and drops the continuation.
        assert_eq!(map.len(), 5);
        assert_eq!(map.capacity, 12);
        assert_eq!(map.candidates(Some(0)), [0]);
        assert_eq!(map.candidates(Some(1)), [1]);
        for hash in [2, 3, 4] {
            assert_eq!(map.candidates(Some(hash)), []);
        }
        // Java's retry cannot find hidden k4 and appends a second k4 slot.
        assert!(!map.grow_before_append());
        assert_eq!(map.push(), 5);
        assert!(!map.put_hash(5, 4, map.should_rehash()));
        assert_eq!(map.len(), 6);
        assert_eq!(map.candidates(Some(4)), [5]);
        assert_eq!(map.candidates(Some(2)), []);
    }

    #[test]
    fn load_threshold_rebuilds_only_when_the_new_bucket_is_occupied() {
        let mut map = EconomicMapIndex::default();
        let mut hashes = Vec::new();
        for hash in 0..22 {
            append(&mut map, &mut hashes, hash);
        }
        assert_eq!(map.capacity, 30);
        assert_eq!(map.bucket_len().unwrap(), 32);
        assert!(map.should_rehash());
        append(&mut map, &mut hashes, 32);
        assert_eq!(map.bucket_len().unwrap(), 128);
        assert_eq!(map.candidates(Some(32)), [22]);
        assert_eq!(map.candidates(Some(0)), [0]);
    }

    #[test]
    fn failed_load_rebuild_keeps_published_new_slot_but_only_exposes_prefix() {
        let mut map = EconomicMapIndex::default();
        let mut hashes = Vec::new();
        for _ in 0..21 {
            append(&mut map, &mut hashes, 0);
        }
        assert!(!map.grow_before_append());
        assert_eq!(map.push(), 21);
        assert!(map.put_hash(21, 0, map.should_rehash()));
        assert_eq!(map.candidates(Some(0)), (0..21).rev().collect::<Vec<_>>());
        assert_eq!(map.start_rehash(), 0..22);
        assert_eq!(map.candidates(Some(0)), []);
        assert!(!map.put_hash(0, 0, false));
        assert!(!map.put_hash(1, 0, false));
        // k2's hash fails, retaining every cursor slot and only the prefix's
        // bucket links. Subsequent lookup cannot fall back to a linear scan.
        assert_eq!(map.len(), 22);
        assert_eq!(map.bucket_len().unwrap(), 128);
        assert_eq!(map.candidates(Some(0)), [1, 0]);
    }

    #[test]
    fn index_width_growth_rehashes_existing_slots_before_the_new_slot() {
        let mut map = EconomicMapIndex::default();
        let mut hashes = Vec::new();
        for hash in 0..225 {
            append(&mut map, &mut hashes, hash);
        }
        assert_eq!(map.capacity, 225);
        assert!(map.would_rehash_on_grow());
        assert!(!map.can_fast_append_no_rehash());
        assert!(map.grow_before_append());
        assert_eq!(map.capacity, 337);
        assert!(!map.would_rehash_on_grow());
        // The capacity has grown, but the new insertion is still unpublished.
        assert_eq!(map.len(), 225);
        rebuild(&mut map, &hashes);
        assert!(!map.is_rehash_incomplete());
        assert_eq!(map.bucket_len().unwrap(), 512);
        assert_eq!(map.candidates(Some(225)), []);
        assert_eq!(map.push(), 225);
        assert!(!map.put_hash(225, 225, map.should_rehash()));
        assert_eq!(map.candidates(Some(225)), [225]);
    }

    #[test]
    fn sentinel_boundary_and_65536_threshold_preserve_exact_order_and_rehash_retry() {
        // 1. Cross the `W::NONE` sentinel boundary (`254 -> 255 -> 256 -> 340`) with colliding
        //    chains and verify bit-for-bit parity against `EconomicMapIndex` (`u32`).
        let mut small = IndexCore::<u8>::default();
        let mut wide_ref = EconomicMapIndex::default();
        let mut s_hashes = Vec::new();
        let mut r_hashes = Vec::new();
        for i in 0..340i32 {
            let h = (i & 7) * 1024;
            append(&mut small, &mut s_hashes, h);
            append(&mut wide_ref, &mut r_hashes, h);
            if (252..=260).contains(&i) {
                for q in 0..8 {
                    let qh = q * 1024;
                    assert_eq!(small.candidates(Some(qh)), wide_ref.candidates(Some(qh)));
                    assert_eq!(
                        small.hash_candidates(qh).collect::<Vec<_>>(),
                        wide_ref.hash_candidates(qh).collect::<Vec<_>>()
                    );
                }
            }
        }
        assert!(matches!(small.table.as_deref(), Some(Table::Wide(_))));
        assert!(small.links.is_empty());

        // 2. Partial failed rehash across the sentinel upgrade (`254 -> 255`) and retry.
        let mut retry_small = IndexCore::<u8>::default();
        let mut retry_hashes = Vec::new();
        for i in 0..255i32 {
            append(&mut retry_small, &mut retry_hashes, i & 3);
        }
        assert!(!matches!(
            retry_small.table.as_deref(),
            Some(Table::Wide(_))
        ));
        let _ = retry_small.start_rehash();
        assert!(!retry_small.put_hash(0, 0, false));
        assert!(!retry_small.put_hash(254, 0, false));
        // Retry appends slot 255 (`u8::MAX`) while rehash is incomplete, upgrading losslessly.
        assert!(!retry_small.grow_before_append());
        assert_eq!(retry_small.push(), 255);
        assert!(retry_small.is_rehash_incomplete());
        assert_eq!(retry_small.candidates(Some(0)), [254, 0]);
        assert!(!retry_small.put_hash(255, 0, false));
        assert_eq!(retry_small.candidates(Some(0)), [255, 254, 0]);

        // 3. Cross both `u16::MAX` (65,535) and the `> 65,536` Graal capacity-width threshold.
        let mut med = IndexCore::<u16>::default();
        let mut m_hashes = Vec::new();
        let mut crossed_65536 = false;
        for i in 0..66_000i32 {
            if med.would_rehash_on_grow() && med.capacity >= 40_000 {
                assert!(!med.can_fast_append_no_rehash());
                crossed_65536 = true;
            }
            append(&mut med, &mut m_hashes, i);
        }
        assert!(crossed_65536);
        assert!(med.capacity > 65_536);
        assert!(matches!(med.table.as_deref(), Some(Table::Wide(_))));
        assert_eq!(med.candidates(Some(0)), [0]);
        assert_eq!(med.candidates(Some(65_535)), [65_535]);
        assert_eq!(med.candidates(Some(65_999)), [65_999]);

        // 4. Collision chain across the sentinel boundary (`3` and `259` both hash to `3 * 1024`),
        //    and `u32` sentinel invariants at `u32::MAX - 1` vs `u32::MAX`.
        let existing_chain = small.candidates(Some(3 * 1024));
        assert!(existing_chain.contains(&3) && existing_chain.contains(&259));
        assert_eq!(EconomicMapIndex::compact_limit(), u32::MAX as usize);
        assert_eq!(
            u32::encode((u32::MAX - 1) as usize).decode(),
            Some((u32::MAX - 1) as usize)
        );
        assert_eq!(u32::NONE.decode(), None);
    }
}
