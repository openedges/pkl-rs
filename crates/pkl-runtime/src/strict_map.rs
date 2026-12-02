//! Paguro 3.10.3 persistent hash-trie routing and structurally shared storage
//! for strict `Map` / `Set` entries.
//!
//! Values stay in the traced heap (either in `MapIndex::entries` for strict `Map`,
//! or in `Object::set_entries` for strict `Set`). A bitmap leaf tests equality
//! after the consumed hash prefix, whereas a collision node scans its
//! insertion-ordered entries. Neither is a full-hash filter. The mutable
//! builder expands a bitmap at its seventeenth occupied slot.
use std::sync::Arc;

use crate::value::Value;

const VEC_SHIFT: u32 = 5;
const VEC_WIDTH: usize = 1 << VEC_SHIFT; // 32
const VEC_MASK: usize = VEC_WIDTH - 1;

#[derive(Clone, Debug)]
enum VecNode<T> {
    Leaf(Vec<T>),
    Branch(Vec<Arc<VecNode<T>>>),
}

impl<T: Clone> VecNode<T> {
    fn new_path(level: u32, value: T) -> Arc<Self> {
        if level == 0 {
            let mut items = Vec::with_capacity(4);
            items.push(value);
            Arc::new(Self::Leaf(items))
        } else {
            let child = Self::new_path(level - VEC_SHIFT, value);
            let mut children = Vec::with_capacity(4);
            children.push(child);
            Arc::new(Self::Branch(children))
        }
    }

    fn push_at(&mut self, level: u32, index: usize, value: T) {
        match self {
            Self::Leaf(items) => {
                debug_assert!(level == 0 && items.len() < VEC_WIDTH);
                items.push(value);
            }
            Self::Branch(children) => {
                let child_idx = (index >> level) & VEC_MASK;
                if child_idx < children.len() {
                    Arc::make_mut(&mut children[child_idx]).push_at(
                        level - VEC_SHIFT,
                        index,
                        value,
                    );
                } else {
                    debug_assert_eq!(child_idx, children.len());
                    children.push(Self::new_path(level - VEC_SHIFT, value));
                }
            }
        }
    }

    fn set_at(&mut self, level: u32, index: usize, value: T) {
        match self {
            Self::Leaf(items) => {
                items[index & VEC_MASK] = value;
            }
            Self::Branch(children) => {
                let child_idx = (index >> level) & VEC_MASK;
                Arc::make_mut(&mut children[child_idx]).set_at(level - VEC_SHIFT, index, value);
            }
        }
    }

    fn update_at(&mut self, level: u32, index: usize, f: impl FnOnce(&mut T)) {
        match self {
            Self::Leaf(items) => {
                f(&mut items[index & VEC_MASK]);
            }
            Self::Branch(children) => {
                let child_idx = (index >> level) & VEC_MASK;
                Arc::make_mut(&mut children[child_idx]).update_at(level - VEC_SHIFT, index, f);
            }
        }
    }
}

impl<T> VecNode<T> {
    fn for_each(&self, f: &mut impl FnMut(&T)) {
        match self {
            Self::Leaf(items) => {
                for item in items {
                    f(item);
                }
            }
            Self::Branch(children) => {
                for child in children {
                    child.for_each(f);
                }
            }
        }
    }
}

/// 32-way branching persistent vector with O(1) `Clone` and O(log32 N) `push`/`get`/`set`.
#[derive(Clone, Debug)]
pub struct PersistentVec<T> {
    root: Option<Arc<VecNode<T>>>,
    len: usize,
    shift: u32,
}

impl<T> Default for PersistentVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PersistentVec<T> {
    pub const fn new() -> Self {
        Self {
            root: None,
            len: 0,
            shift: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            return None;
        }
        let mut node = self.root.as_deref()?;
        let mut level = self.shift;
        loop {
            match node {
                VecNode::Leaf(items) => return items.get(index & VEC_MASK),
                VecNode::Branch(children) => {
                    let child_idx = (index >> level) & VEC_MASK;
                    node = children.get(child_idx)?.as_ref();
                    level -= VEC_SHIFT;
                }
            }
        }
    }

    #[inline]
    pub fn iter(&self) -> PersistentVecIter<'_, T> {
        PersistentVecIter::new(self.root.as_deref(), self.len)
    }

    pub fn for_each(&self, mut f: impl FnMut(&T)) {
        if let Some(root) = self.root.as_deref() {
            root.for_each(&mut f);
        }
    }
}

impl<T: Clone> PersistentVec<T> {
    pub fn push(&mut self, value: T) {
        if self.len == 0 {
            let mut items = Vec::with_capacity(4);
            items.push(value);
            self.root = Some(Arc::new(VecNode::Leaf(items)));
            self.len = 1;
            self.shift = 0;
            return;
        }
        let max_cap = 1usize
            .checked_shl(self.shift + VEC_SHIFT)
            .unwrap_or(usize::MAX);
        if self.len == max_cap {
            let old_root = self.root.take().expect("non-empty root");
            let new_branch = VecNode::new_path(self.shift, value);
            let mut children = Vec::with_capacity(4);
            children.push(old_root);
            children.push(new_branch);
            self.root = Some(Arc::new(VecNode::Branch(children)));
            self.shift += VEC_SHIFT;
            self.len += 1;
        } else {
            let root = self.root.as_mut().expect("non-empty root");
            Arc::make_mut(root).push_at(self.shift, self.len, value);
            self.len += 1;
        }
    }

    #[allow(dead_code)]
    pub fn set(&mut self, index: usize, value: T) {
        assert!(index < self.len, "PersistentVec::set out of bounds");
        let root = self.root.as_mut().expect("non-empty root");
        Arc::make_mut(root).set_at(self.shift, index, value);
    }

    pub fn update(&mut self, index: usize, f: impl FnOnce(&mut T)) {
        assert!(index < self.len, "PersistentVec::update out of bounds");
        let root = self.root.as_mut().expect("non-empty root");
        Arc::make_mut(root).update_at(self.shift, index, f);
    }

    pub fn from_vec(items: Vec<T>) -> Self {
        if items.is_empty() {
            return Self::new();
        }
        let len = items.len();
        let mut nodes: Vec<Arc<VecNode<T>>> = Vec::with_capacity(len.div_ceil(VEC_WIDTH));
        let mut iter = items.into_iter();
        loop {
            let chunk: Vec<T> = iter.by_ref().take(VEC_WIDTH).collect();
            if chunk.is_empty() {
                break;
            }
            nodes.push(Arc::new(VecNode::Leaf(chunk)));
        }
        let mut shift = 0u32;
        while nodes.len() > 1 {
            let mut parents = Vec::with_capacity(nodes.len().div_ceil(VEC_WIDTH));
            let mut node_iter = nodes.into_iter();
            loop {
                let chunk: Vec<Arc<VecNode<T>>> = node_iter.by_ref().take(VEC_WIDTH).collect();
                if chunk.is_empty() {
                    break;
                }
                parents.push(Arc::new(VecNode::Branch(chunk)));
            }
            nodes = parents;
            shift += VEC_SHIFT;
        }
        Self {
            root: nodes.into_iter().next(),
            len,
            shift,
        }
    }
}

pub(crate) struct PersistentVecIter<'a, T> {
    stack: [(&'a [Arc<VecNode<T>>], usize); 8],
    depth: usize,
    leaf: &'a [T],
    leaf_idx: usize,
    remaining: usize,
}

impl<'a, T> PersistentVecIter<'a, T> {
    fn new(root: Option<&'a VecNode<T>>, len: usize) -> Self {
        let mut iter = Self {
            stack: [(&[], 0); 8],
            depth: 0,
            leaf: &[],
            leaf_idx: 0,
            remaining: len,
        };
        if let Some(node) = root {
            iter.descend(node);
        }
        iter
    }

    fn descend(&mut self, mut node: &'a VecNode<T>) {
        loop {
            match node {
                VecNode::Leaf(items) => {
                    self.leaf = items;
                    self.leaf_idx = 0;
                    return;
                }
                VecNode::Branch(children) => {
                    debug_assert!(!children.is_empty());
                    self.stack[self.depth] = (children.as_slice(), 1);
                    self.depth += 1;
                    node = children[0].as_ref();
                }
            }
        }
    }
}

impl<'a, T> Iterator for PersistentVecIter<'a, T> {
    type Item = &'a T;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.leaf_idx < self.leaf.len() {
            let item = &self.leaf[self.leaf_idx];
            self.leaf_idx += 1;
            self.remaining -= 1;
            return Some(item);
        }
        while self.depth > 0 {
            let top = &mut self.stack[self.depth - 1];
            if top.1 < top.0.len() {
                let next_node = top.0[top.1].as_ref();
                top.1 += 1;
                self.descend(next_node);
                if self.leaf_idx < self.leaf.len() {
                    let item = &self.leaf[self.leaf_idx];
                    self.leaf_idx += 1;
                    self.remaining -= 1;
                    return Some(item);
                }
            } else {
                self.depth -= 1;
            }
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl<T> ExactSizeIterator for PersistentVecIter<'_, T> {}

#[derive(Clone, Debug)]
pub struct PersistentMapEntry {
    pub key: Value,
    pub value: Value,
}

#[derive(Clone, Debug)]
pub(crate) enum SlotCandidates<'a> {
    Empty,
    One(usize),
    Slice(&'a [usize]),
    Range(std::ops::Range<usize>),
}

impl SlotCandidates<'_> {
    pub(crate) fn into_vec(self) -> Vec<usize> {
        match self {
            Self::Empty => Vec::new(),
            Self::One(idx) => vec![idx],
            Self::Slice(slice) => slice.to_vec(),
            Self::Range(range) => range.collect(),
        }
    }
}

impl Iterator for SlotCandidates<'_> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::One(idx) => {
                let out = *idx;
                *self = Self::Empty;
                Some(out)
            }
            Self::Slice(slice) => {
                let (first, rest) = slice.split_first()?;
                *self = Self::Slice(rest);
                Some(*first)
            }
            Self::Range(range) => range.next(),
        }
    }
}

#[derive(Clone, Debug)]
enum Branch {
    Leaf(usize),
    Node(Arc<Node>),
}

#[derive(Clone, Debug, Default)]
enum Node {
    #[default]
    Empty,
    Bitmap {
        array: bool,
        bitmap: u32,
        children: Box<[Branch]>,
    },
    Collision {
        hash: i32,
        indices: Box<[usize]>,
    },
}

#[inline(always)]
fn mask(hash: i32, shift: u32) -> u32 {
    (hash as u32 >> shift) & 31
}

#[inline(always)]
fn bit_pos(bitmap: u32, bit: u32) -> usize {
    (bitmap & (bit - 1)).count_ones() as usize
}

impl Node {
    fn candidates(&self, hash: i32, shift: u32) -> SlotCandidates<'_> {
        let mut node = self;
        let mut shift = shift;
        loop {
            match node {
                Self::Empty => return SlotCandidates::Empty,
                Self::Collision { indices, .. } => return SlotCandidates::Slice(indices),
                Self::Bitmap {
                    bitmap, children, ..
                } => {
                    let bit = 1u32 << mask(hash, shift);
                    if bitmap & bit == 0 {
                        return SlotCandidates::Empty;
                    }
                    match &children[bit_pos(*bitmap, bit)] {
                        Branch::Leaf(index) => return SlotCandidates::One(*index),
                        Branch::Node(child) => {
                            node = child.as_ref();
                            shift += 5;
                        }
                    }
                }
            }
        }
    }

    fn assoc_candidates(&self, hash: i32, shift: u32) -> SlotCandidates<'_> {
        let mut node = self;
        let mut shift = shift;
        loop {
            match node {
                Self::Empty => return SlotCandidates::Empty,
                Self::Collision {
                    hash: stored,
                    indices,
                } => {
                    if *stored != hash {
                        return SlotCandidates::Empty;
                    }
                    return SlotCandidates::Slice(indices);
                }
                Self::Bitmap {
                    bitmap, children, ..
                } => {
                    let bit = 1u32 << mask(hash, shift);
                    if bitmap & bit == 0 {
                        return SlotCandidates::Empty;
                    }
                    match &children[bit_pos(*bitmap, bit)] {
                        Branch::Leaf(index) => return SlotCandidates::One(*index),
                        Branch::Node(child) => {
                            node = child.as_ref();
                            shift += 5;
                        }
                    }
                }
            }
        }
    }

    fn rehash(&self, hash: i32, shift: u32) -> Vec<usize> {
        match self {
            Self::Empty | Self::Collision { .. } => Vec::new(),
            Self::Bitmap {
                array,
                bitmap,
                children,
            } => {
                let bit = 1u32 << mask(hash, shift);
                if bitmap & bit != 0 {
                    match &children[bit_pos(*bitmap, bit)] {
                        Branch::Leaf(index) => vec![*index],
                        Branch::Node(node) => node.rehash(hash, shift + 5),
                    }
                } else if !array && children.len() >= 16 {
                    children
                        .iter()
                        .filter_map(|branch| match branch {
                            Branch::Leaf(index) => Some(*index),
                            Branch::Node(_) => None,
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn insert_lazy<E>(
        &mut self,
        index: usize,
        hash: i32,
        shift: u32,
        hash_of: &mut impl FnMut(usize) -> Result<Option<i32>, E>,
    ) -> Result<bool, E> {
        if matches!(self, Self::Empty) {
            *self = Self::Bitmap {
                array: false,
                bitmap: 0,
                children: Box::new([]),
            };
        }
        if let Self::Collision {
            hash: old_hash,
            indices,
        } = self
        {
            if *old_hash == hash {
                let mut next = Vec::with_capacity(indices.len() + 1);
                next.extend_from_slice(indices);
                next.push(index);
                *indices = next.into_boxed_slice();
                return Ok(true);
            }
            let slot = mask(*old_hash, shift);
            let old = std::mem::take(self);
            *self = Self::Bitmap {
                array: false,
                bitmap: 1u32 << slot,
                children: Box::new([Branch::Node(Arc::new(old))]),
            };
        }
        let Self::Bitmap {
            array,
            bitmap,
            children,
        } = self
        else {
            unreachable!()
        };
        let slot = mask(hash, shift);
        let bit = 1u32 << slot;
        let pos = bit_pos(*bitmap, bit);
        if *bitmap & bit != 0 {
            match &mut children[pos] {
                Branch::Leaf(old) => {
                    let old = *old;
                    let Some(old_hash) = hash_of(old)? else {
                        return Ok(false);
                    };
                    let node = if old_hash == hash {
                        Node::Collision {
                            hash,
                            indices: Box::new([old, index]),
                        }
                    } else {
                        let mut node = Node::Empty;
                        if !node.insert_lazy(old, old_hash, shift + 5, hash_of)?
                            || !node.insert_lazy(index, hash, shift + 5, hash_of)?
                        {
                            return Ok(false);
                        }
                        node
                    };
                    children[pos] = Branch::Node(Arc::new(node));
                }
                Branch::Node(child) => {
                    if !Arc::make_mut(child).insert_lazy(index, hash, shift + 5, hash_of)? {
                        return Ok(false);
                    }
                }
            }
        } else {
            if !*array && children.len() >= 16 {
                for branch in children.iter_mut() {
                    if let Branch::Leaf(old) = *branch {
                        let Some(old_hash) = hash_of(old)? else {
                            return Ok(false);
                        };
                        let mut node = Node::Empty;
                        if !node.insert_lazy(old, old_hash, shift + 5, hash_of)? {
                            return Ok(false);
                        }
                        *branch = Branch::Node(Arc::new(node));
                    }
                }
                *array = true;
            }
            let branch = if *array {
                let mut node = Node::Empty;
                if !node.insert_lazy(index, hash, shift + 5, hash_of)? {
                    return Ok(false);
                }
                Branch::Node(Arc::new(node))
            } else {
                Branch::Leaf(index)
            };
            let mut next = Vec::with_capacity(children.len() + 1);
            next.extend_from_slice(&children[..pos]);
            next.push(branch);
            next.extend_from_slice(&children[pos..]);
            *children = next.into_boxed_slice();
            *bitmap |= bit;
        }
        Ok(true)
    }

    fn ordered(&self, result: &mut Vec<usize>) {
        match self {
            Self::Empty => (),
            Self::Collision { indices, .. } => result.extend_from_slice(indices),
            Self::Bitmap { children, .. } => {
                for branch in children.iter() {
                    match branch {
                        Branch::Leaf(index) => result.push(*index),
                        Branch::Node(node) => node.ordered(result),
                    }
                }
            }
        }
    }

    fn collision_lookup(&self, hash: i32, shift: u32) -> bool {
        let mut node = self;
        let mut shift = shift;
        loop {
            match node {
                Self::Collision { .. } => return true,
                Self::Empty => return false,
                Self::Bitmap {
                    bitmap, children, ..
                } => {
                    let bit = 1u32 << mask(hash, shift);
                    if bitmap & bit == 0 {
                        return false;
                    }
                    match &children[bit_pos(*bitmap, bit)] {
                        Branch::Node(child) => {
                            node = child.as_ref();
                            shift += 5;
                        }
                        Branch::Leaf(_) => return false,
                    }
                }
            }
        }
    }

    // Called only after the VM has repeated both the hash and the equality
    // lookup for PersistentHashSet.without. Preserve the original trie shape:
    // direct bitmap removal retains an empty bitmap, while a vanished child
    // can collapse its parent or pack an ArrayNode at old count <= 8.
    fn remove_matched(&mut self, hash: i32, shift: u32, removed: usize) -> bool {
        match self {
            Self::Empty => false,
            Self::Collision {
                hash: stored,
                indices,
            } => {
                let Some(position) = indices.iter().position(|index| *index == removed) else {
                    return false;
                };
                let mut next = Vec::with_capacity(indices.len() - 1);
                next.extend_from_slice(&indices[..position]);
                next.extend_from_slice(&indices[position + 1..]);
                // The persistent Paguro overload uses the probe's hash for
                // the replacement collision node, even if its hash changed.
                *stored = hash;
                if next.is_empty() {
                    *self = Self::Empty;
                } else {
                    *indices = next.into_boxed_slice();
                }
                true
            }
            Self::Bitmap {
                array,
                bitmap,
                children,
            } => {
                let slot = mask(hash, shift);
                let bit = 1u32 << slot;
                if *bitmap & bit == 0 {
                    return false;
                }
                let pos = bit_pos(*bitmap, bit);
                let (found, remove_slot, direct_leaf) = match &mut children[pos] {
                    Branch::Leaf(index) => (*index == removed, *index == removed, true),
                    Branch::Node(child) => {
                        let child_mut = Arc::make_mut(child);
                        let found = child_mut.remove_matched(hash, shift + 5, removed);
                        (found, matches!(child_mut, Self::Empty), false)
                    }
                };
                if !found {
                    return false;
                }
                if remove_slot {
                    let old_count = children.len();
                    let mut next = Vec::with_capacity(old_count - 1);
                    next.extend_from_slice(&children[..pos]);
                    next.extend_from_slice(&children[pos + 1..]);
                    *children = next.into_boxed_slice();
                    *bitmap &= !bit;
                    if *array {
                        if old_count <= 8 {
                            *array = false;
                        }
                    } else if !direct_leaf && children.is_empty() {
                        *self = Self::Empty;
                    }
                }
                true
            }
        }
    }

    fn shift_after_removed(&mut self, removed: usize) {
        match self {
            Self::Empty => (),
            Self::Collision { indices, .. } => {
                for index in indices.iter_mut() {
                    if *index > removed {
                        *index -= 1;
                    }
                }
            }
            Self::Bitmap { children, .. } => {
                for branch in children.iter_mut() {
                    match branch {
                        Branch::Leaf(index) => {
                            if *index > removed {
                                *index -= 1;
                            }
                        }
                        Branch::Node(child) => Arc::make_mut(child).shift_after_removed(removed),
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MapIndex {
    root: Option<Arc<Node>>,
    length: usize,
    insertion_order: PersistentVec<usize>,
    identity_dependent: bool,
    entries: PersistentVec<PersistentMapEntry>,
}

pub(crate) static EMPTY: MapIndex = MapIndex {
    root: None,
    length: 0,
    insertion_order: PersistentVec::new(),
    identity_dependent: false,
    entries: PersistentVec::new(),
};

impl MapIndex {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.length
    }

    #[inline]
    pub(crate) fn insertion_order(&self) -> &PersistentVec<usize> {
        &self.insertion_order
    }

    #[inline]
    pub(crate) fn entry(&self, slot: usize) -> Option<&PersistentMapEntry> {
        self.entries.get(slot)
    }

    #[inline]
    pub(crate) fn entries_len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub(crate) fn for_each_entry(&self, f: impl FnMut(&PersistentMapEntry)) {
        self.entries.for_each(f);
    }

    pub(crate) fn set_entry_value(&mut self, slot: usize, value: Value) {
        self.entries.update(slot, |entry| entry.value = value);
    }

    pub(crate) fn assoc_candidates(&self, hash: Option<i32>) -> SlotCandidates<'_> {
        match hash {
            Some(hash) if !self.identity_dependent => match self.root.as_deref() {
                Some(root) => root.assoc_candidates(hash, 0),
                None => SlotCandidates::Empty,
            },
            _ => SlotCandidates::Range(0..self.length),
        }
    }

    pub(crate) fn candidates(&self, hash: Option<i32>) -> SlotCandidates<'_> {
        match hash {
            Some(hash) if !self.identity_dependent => match self.root.as_deref() {
                Some(root) => root.candidates(hash, 0),
                None => SlotCandidates::Empty,
            },
            _ => SlotCandidates::Range(0..self.length),
        }
    }

    pub(crate) fn rehash(&self, hash: Option<i32>) -> Vec<usize> {
        match hash {
            Some(hash) if !self.identity_dependent => match self.root.as_deref() {
                Some(root) => root.rehash(hash, 0),
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    pub(crate) fn insert_lazy<E>(
        &mut self,
        new_hash: Option<i32>,
        append_order: bool,
        mut hash_of: impl FnMut(usize) -> Result<Option<i32>, E>,
    ) -> Result<(), E> {
        let index = self.length;
        self.length += 1;
        if append_order {
            self.insertion_order.push(index);
        }
        if let Some(hash) = new_hash {
            if !self.identity_dependent {
                let root = self.root.get_or_insert_with(|| Arc::new(Node::Empty));
                if !Arc::make_mut(root).insert_lazy(index, hash, 0, &mut hash_of)? {
                    self.identity_dependent = true;
                }
            }
        } else {
            self.identity_dependent = true;
        }
        Ok(())
    }

    /// Structurally shared O(log32 N) insertion of a strict `Map` entry,
    /// keeping `entries` synchronized with trie slots while computing existing
    /// key hashes directly from `&self.entries` without borrowing `Heap` mutably.
    pub(crate) fn insert_map_entry<E>(
        &mut self,
        new_hash: Option<i32>,
        append_order: bool,
        key: Value,
        value: Value,
        mut hash_key: impl FnMut(&Value) -> Result<Option<i32>, E>,
    ) -> Result<usize, E> {
        let index = self.length;
        self.length += 1;
        if append_order {
            self.insertion_order.push(index);
        }
        if let Some(hash) = new_hash {
            if !self.identity_dependent {
                let entries_ref = &self.entries;
                let root = self.root.get_or_insert_with(|| Arc::new(Node::Empty));
                if !Arc::make_mut(root).insert_lazy(index, hash, 0, &mut |slot| {
                    let existing = entries_ref
                        .get(slot)
                        .expect("strict Map trie slot within persistent entries");
                    hash_key(&existing.key)
                })? {
                    self.identity_dependent = true;
                }
            }
        } else {
            self.identity_dependent = true;
        }
        self.entries.push(PersistentMapEntry { key, value });
        Ok(index)
    }

    pub(crate) fn ordered(&self) -> Vec<usize> {
        if self.identity_dependent {
            return (0..self.length).collect();
        }
        let mut result = Vec::with_capacity(self.length);
        if let Some(root) = self.root.as_deref() {
            root.ordered(&mut result);
        }
        result
    }

    /// HashCollisionNode.find repeats equality on its first matching entry.
    pub(crate) fn repeats_lookup_equality(&self, hash: Option<i32>) -> bool {
        hash.is_some_and(|hash| {
            !self.identity_dependent
                && self
                    .root
                    .as_deref()
                    .is_some_and(|root| root.collision_lookup(hash, 0))
        })
    }

    pub(crate) fn without_matched(&self, hash: Option<i32>, removed: usize) -> Self {
        assert!(removed < self.length, "stored Set/Map slot");
        let mut result = self.clone();
        result.length -= 1;
        // A recursively partial key may have had a known zero hash when it
        // was inserted, then expose identity-dependent fields on recomputation.
        // Lookup already uses the conservative candidate policy for None; keep
        // the resulting index in that same explicit model after removal.
        if hash.is_none() {
            result.identity_dependent = true;
        }
        // The identity-dependent model has no complete portable hash trie.
        if !result.identity_dependent {
            let root = result.root.as_mut().expect("non-empty trie root");
            let root_mut = Arc::make_mut(root);
            assert!(
                root_mut.remove_matched(hash.expect("routed hash"), 0, removed),
                "matched key"
            );
            root_mut.shift_after_removed(removed);
        }
        let mut next_order = Vec::with_capacity(result.insertion_order.len());
        for &index in result.insertion_order.iter() {
            if index != removed {
                next_order.push(if index > removed { index - 1 } else { index });
            }
        }
        result.insertion_order = PersistentVec::from_vec(next_order);
        if !result.entries.is_empty() {
            let mut next_entries = Vec::with_capacity(result.entries.len().saturating_sub(1));
            for (idx, entry) in result.entries.iter().enumerate() {
                if idx != removed {
                    next_entries.push(entry.clone());
                }
            }
            result.entries = PersistentVec::from_vec(next_entries);
        }
        result
    }
}
