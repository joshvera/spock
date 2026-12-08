//! The states seen so far, shared by every worker.
//!
//! An open-addressing table of 64-bit slots, probed linearly. A slot is empty (0) or holds a
//! state's id and 16 bits of its hash, so most probes that don't match are rejected without
//! reading the state. States are stored whole, not fingerprinted: a match compares the
//! words, so two states never collide (RFD0001).
//!
//! Each worker appends the states it finds to its own arena, which only it writes, so
//! inserting a new state contends on nothing but its slot. An arena is a list of chunks that
//! never move, so any worker can read a state another published.
//!
//! Publishing: a worker writes the state into its arena, then compare-and-swaps the empty
//! slot to the state's id (`Release`). A reader that loads the slot (`Acquire`) therefore
//! sees the state's words. A worker that loses the race for a slot reads the winner's state
//! and either finds its own (a duplicate) or probes on; its unpublished copy is overwritten
//! by the next state it appends.
//!
//! Each state also has a mark, a 64-bit word any worker may lower: the search keeps the
//! position at which a one-worker search would have found the state first (RFD0004).
//!
//! Two kinds of set share the table, behind the trait [`Seen`]:
//!
//! - [`PlainSeen`] stores each entry's words. An entry may hold a key after its state
//!   (RFD0007): then the table hashes and compares only the key, and the entry keeps one
//!   state with that key, which the search may replace between levels
//!   ([`PlainSeen::replace`]). Without a key, the key is the whole entry.
//! - [`PackedSeen`] stores each state packed into bits ([`crate::pack`]), which the table
//!   compares in place of the state; the hash is still the state's. A state the codec can't
//!   pack is the escape entry, with its words kept aside, and compared with them.
//!
//! [`SeenSet`] is either, chosen when a search starts; [`SeenMode`] names which, and the
//! report says it. Every accessor works on both kinds: none panics because of how the set
//! stores its states. A hash is an [`EntryHash`], which only the set makes, so a caller can't
//! place an entry by a hash the set wouldn't give it.
//!
//! The table doesn't grow while workers insert. Between levels, or while every worker
//! waits, the search doubles it ([`Seen::grow`]); the arenas don't move.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError, atomic::Ordering},
};

use serde::{Deserialize, Serialize};

use crate::{hash, pack::Codec};

use raw::{Inner, TAG_SHIFT, Table};

/// A stored state: the worker that found it and its position in that worker's arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StateId(u64);

impl StateId {
    fn new(worker: usize, index: usize) -> Self {
        StateId(((worker as u64) << raw::INDEX_BITS) | index as u64)
    }

    pub fn worker(self) -> usize {
        (self.0 >> raw::INDEX_BITS) as usize
    }

    pub fn index(self) -> usize {
        (self.0 & ((1 << raw::INDEX_BITS) - 1)) as usize
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Inserted {
    New(StateId),
    Seen(StateId),
}

/// Whether a search may pack its states: yes, unless `SPOCK_PACK=0` (tests and benchmarks
/// only). The report's [`SeenMode`] follows it, so a cache of reports keys on it (RFD0002).
pub fn packing_allowed() -> bool {
    !std::env::var_os("SPOCK_PACK").is_some_and(|v| v == "0")
}

/// How a seen set stores its states. The report echoes it, since the switch that turns
/// packing off (`SPOCK_PACK=0`, for tests and benchmarks only) changes nothing else a reader
/// sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeenMode {
    /// Each state's words.
    Plain,
    /// Each state's words and then its key under a symmetry (RFD0007).
    Keyed,
    /// Each state packed into bits (RFD0004).
    Packed,
}

impl SeenMode {
    /// The name in a JSON report.
    pub fn as_str(self) -> &'static str {
        match self {
            SeenMode::Plain => "plain",
            SeenMode::Keyed => "keyed",
            SeenMode::Packed => "packed",
        }
    }
}

/// The hash a set places an entry by. Only the set makes one ([`Seen::hash`]), so an insert
/// or a lookup can't be given another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryHash(u64);

/// A state read from the set: its entry, or under a codec the state unpacked, in `u64`s so
/// that it is 8-aligned as an entry is.
#[derive(Debug)]
pub enum Got<'a> {
    Borrowed(&'a [u32]),
    Owned(Vec<u64>),
}

impl std::ops::Deref for Got<'_> {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        match self {
            Got::Borrowed(words) => words,
            Got::Owned(words) => as_u32(words),
        }
    }
}

/// A set of states that workers share. Implemented by [`PlainSeen`], [`PackedSeen`] and
/// [`SeenSet`], which is either.
pub trait Seen: Inner + Sync {
    /// How the set stores its states.
    fn mode(&self) -> SeenMode;

    /// `u64`s [`Seen::key`] appends to its buffer for each state: 0 when the entry is the
    /// state itself.
    fn key_words(&self) -> usize;

    /// The entry of `state`: the state, or under a codec the state packed onto the end of
    /// `buf`.
    fn key<'a>(&self, state: &'a [u32], buf: &'a mut Vec<u64>) -> &'a [u32];

    /// The hash the table places the entry `key` ([`Seen::key`]) of `state` by.
    fn hash(&self, key: &[u32], state: &[u32]) -> EntryHash;

    /// The state stored under `id`.
    ///
    /// # Safety
    ///
    /// `id` must have been returned by this set: an id from another set may name words no
    /// one wrote.
    unsafe fn state(&self, id: StateId) -> Got<'_>;

    /// The state stored under `id`: the entry itself, or the state unpacked into `buf`, of
    /// the set's width. Reads without allocating.
    ///
    /// # Safety
    ///
    /// As [`Seen::state`].
    unsafe fn state_in<'a>(&'a self, id: StateId, buf: &'a mut [u32]) -> &'a [u32];

    /// Writes the state stored under `id` into `state`, of the set's width.
    ///
    /// # Safety
    ///
    /// As [`Seen::state`].
    unsafe fn state_into(&self, id: StateId, state: &mut [u32]);

    /// Words of a state, or of an entry with its key.
    fn width(&self) -> usize {
        self.table().width
    }

    /// The writer of `worker`'s arena.
    ///
    /// # Panics
    ///
    /// If the arena has a writer already.
    fn writer(&self, worker: usize) -> Writer<'_, Self> {
        self.table().claim(worker);
        Writer { set: self, worker, len: 0, packed: Vec::new() }
    }

    /// The entry with the key of `entry`, an entry of the set's width, if the set has one. An
    /// entry being stored meanwhile may or may not be found.
    fn find(&self, entry: &[u32]) -> Option<StateId> {
        let mut buf = Vec::new();
        let key = self.key(entry, &mut buf);
        self.find_key(key, entry, self.hash(key, entry))
    }

    /// The entry `key` ([`Seen::key`]) of `entry`, whose hash is `hash` ([`Seen::hash`]), if
    /// the set has it.
    fn find_key(&self, key: &[u32], entry: &[u32], hash: EntryHash) -> Option<StateId> {
        debug_assert_eq!(entry.len(), self.width());
        let (slots, mask) = self.table().slots();
        let tag = (hash.0 >> TAG_SHIFT) | 1;
        let mut i = hash.0 as usize & mask;
        loop {
            let slot = slots[i].load(Ordering::Acquire);
            if slot == 0 {
                return None;
            }
            if slot >> TAG_SHIFT == tag {
                let id = StateId(slot & ((1 << TAG_SHIFT) - 1));
                if self.matches(id, key, entry) {
                    return Some(id);
                }
            }
            i = (i + 1) & mask;
        }
    }

    /// Loads the slot `hash` starts probing at into the cache, ahead of an insert.
    #[inline(always)]
    fn prefetch(&self, hash: EntryHash) {
        self.table().prefetch(hash.0);
    }

    /// Loads the entry the slot `hash` starts at names into the cache, when its tag matches:
    /// the second miss of a lookup that finds a state seen before. After [`Seen::prefetch`].
    #[inline(always)]
    fn prefetch_entry(&self, hash: EntryHash) {
        self.table().prefetch_entry(hash.0);
    }

    /// Bytes an entry takes in the arenas.
    fn entry_bytes(&self) -> usize {
        4 * self.table().stride
    }

    /// Slots in the table.
    fn capacity(&self) -> usize {
        self.table().slots().1 + 1
    }

    /// States stored.
    fn len(&self) -> usize {
        self.table().len()
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// States `worker`'s arena holds.
    fn arena_len(&self, worker: usize) -> usize {
        self.table().arena_len(worker)
    }

    /// The state's mark.
    fn mark(&self, id: StateId) -> u64 {
        self.table().mark_cell(id).load(Ordering::Acquire)
    }

    /// Lowers the state's mark to `mark`, if that is lower, and says whether it was.
    fn lower_mark(&self, id: StateId, mark: u64) -> bool {
        self.table().mark_cell(id).fetch_min(mark, Ordering::AcqRel) > mark
    }

    /// Doubles the table, rehashing every state on up to `threads` threads.
    ///
    /// # Safety
    ///
    /// No other thread may use the set until it returns.
    unsafe fn grow(&self, threads: usize) {
        // SAFETY: the caller's guarantee.
        unsafe { self.table().grow(threads, &|id| self.rehash(id)) }
    }
}

/// The one writer of a worker's arena.
pub struct Writer<'s, S: Seen + ?Sized = SeenSet> {
    set: &'s S,
    worker: usize,
    len: usize,
    /// The packed entry being inserted, under a codec.
    packed: Vec<u64>,
}

impl<S: Seen + ?Sized> Writer<'_, S> {
    pub fn worker(&self) -> usize {
        self.worker
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Inserts `state` and returns its id: new, with `mark` as its mark, or the id of the
    /// entry with its key.
    ///
    /// # Panics
    ///
    /// If the table is full.
    pub fn put(&mut self, state: &[u32], mark: u64) -> Inserted {
        let set = self.set;
        debug_assert_eq!(state.len(), set.width());
        let mut packed = std::mem::take(&mut self.packed);
        packed.clear();
        let key = set.key(state, &mut packed);
        let hash = set.hash(key, state);
        let inserted = self.insert_key(key, state, hash, mark);
        self.packed = packed;
        inserted
    }

    /// Inserts `state`, whose entry is `key` ([`Seen::key`]) and whose hash is `hash`
    /// ([`Seen::hash`]): [`Writer::put`] with both worked out ahead, as a batch of lookups
    /// does to prefetch their slots.
    ///
    /// # Panics
    ///
    /// If the table is full.
    #[inline]
    pub fn insert_key(
        &mut self,
        key: &[u32],
        state: &[u32],
        hash: EntryHash,
        mark: u64,
    ) -> Inserted {
        let set = self.set;
        let table = set.table();
        debug_assert_eq!(state.len(), table.width);
        debug_assert_eq!(key.len(), table.entry_width);
        let (slots, mask) = table.slots();
        let tag = (hash.0 >> TAG_SHIFT) | 1;
        let mut i = hash.0 as usize & mask;
        let mut copied = false;
        let mut probes = 0;
        loop {
            let mut slot = slots[i].load(Ordering::Acquire);
            if slot == 0 {
                let id = StateId::new(self.worker, self.len);
                if !copied {
                    table.append(id, key, mark);
                    set.appended(id, key, state);
                    copied = true;
                }
                match slots[i].compare_exchange(
                    0,
                    (tag << TAG_SHIFT) | id.0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        self.len += 1;
                        table.publish(self.worker, self.len);
                        return Inserted::New(id);
                    }
                    Err(winner) => slot = winner,
                }
            }
            if slot >> TAG_SHIFT == tag {
                let id = StateId(slot & ((1 << TAG_SHIFT) - 1));
                if set.matches(id, key, state) {
                    return Inserted::Seen(id);
                }
            }
            i = (i + 1) & mask;
            probes += 1;
            assert!(probes <= mask, "the seen set is full");
        }
    }
}

/// A set that stores each entry's words: a state, or a state and its key.
pub struct PlainSeen {
    table: Table,
    /// Where an entry's key starts: 0 when the key is the whole entry.
    key_at: usize,
}

impl PlainSeen {
    /// A set of states of `width` words, with `2^capacity_log2` slots and an arena for each
    /// of `workers` writers. Keep it at most half full, or probes get long.
    pub fn new(width: usize, capacity_log2: u32, workers: usize) -> Self {
        PlainSeen::keyed(width, 0, capacity_log2, workers)
    }

    /// A set of entries of `width` words, each a state and then, from word `key_at`, its key.
    pub fn keyed(width: usize, key_at: usize, capacity_log2: u32, workers: usize) -> Self {
        assert!(key_at < width, "a key has at least one word");
        PlainSeen { table: Table::new(width, width, capacity_log2, workers), key_at }
    }

    /// Replaces the state of the entry `id` with `state`, which has the entry's key, keeping
    /// the key and the mark.
    ///
    /// # Safety
    ///
    /// `id` must have been returned by this set, and no other thread may use the set until
    /// it returns.
    pub unsafe fn replace(&self, id: StateId, state: &[u32]) {
        assert_eq!(state.len(), self.key_at, "a state without its key");
        // SAFETY: the entry is published, and the caller guarantees no one reads it now.
        unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), self.table.entry(id), state.len()) };
    }
}

impl Inner for PlainSeen {
    #[inline(always)]
    fn table(&self) -> &Table {
        &self.table
    }

    #[inline]
    fn matches(&self, id: StateId, key: &[u32], _: &[u32]) -> bool {
        self.table.published(id)[self.key_at..] == key[self.key_at..]
    }

    #[inline(always)]
    fn appended(&self, _: StateId, _: &[u32], _: &[u32]) {}

    fn rehash(&self, id: StateId) -> u64 {
        hash::words(&self.table.published(id)[self.key_at..])
    }
}

impl Seen for PlainSeen {
    fn mode(&self) -> SeenMode {
        if self.key_at == 0 { SeenMode::Plain } else { SeenMode::Keyed }
    }

    fn key_words(&self) -> usize {
        0
    }

    #[inline(always)]
    fn key<'a>(&self, state: &'a [u32], _: &'a mut Vec<u64>) -> &'a [u32] {
        state
    }

    #[inline]
    fn hash(&self, key: &[u32], _: &[u32]) -> EntryHash {
        EntryHash(hash::words(&key[self.key_at..]))
    }

    #[inline]
    unsafe fn state(&self, id: StateId) -> Got<'_> {
        Got::Borrowed(self.table.published(id))
    }

    #[inline]
    unsafe fn state_in<'a>(&'a self, id: StateId, _: &'a mut [u32]) -> &'a [u32] {
        self.table.published(id)
    }

    #[inline]
    unsafe fn state_into(&self, id: StateId, state: &mut [u32]) {
        state.copy_from_slice(self.table.published(id));
    }
}

/// A set that stores each state packed into bits by a [`Codec`].
pub struct PackedSeen {
    table: Table,
    codec: Codec,
    /// The states of escape entries, by id.
    spill: Mutex<HashMap<u64, Box<[u32]>>>,
}

impl PackedSeen {
    /// A set of states of `width` words, which store as `codec` packs them.
    pub(crate) fn new(width: usize, codec: Codec, capacity_log2: u32, workers: usize) -> Self {
        assert_eq!(width, 2 * codec.slots(), "a state of the codec's slots");
        let table = Table::new(width, 2 * codec.words(), capacity_log2, workers);
        PackedSeen { table, codec, spill: Mutex::new(HashMap::new()) }
    }

    fn unpack(&self, id: StateId, state: &mut [u32]) {
        let packed = as_u64(self.table.published(id));
        if Codec::escaped(packed) {
            let spill = self.spill.lock().unwrap_or_else(PoisonError::into_inner);
            state.copy_from_slice(&spill[&id.0]);
        } else {
            self.codec.unpack(packed, state);
        }
    }
}

impl Inner for PackedSeen {
    #[inline(always)]
    fn table(&self) -> &Table {
        &self.table
    }

    #[inline]
    fn matches(&self, id: StateId, key: &[u32], state: &[u32]) -> bool {
        if self.table.published(id) != key {
            return false;
        }
        if !Codec::escaped(as_u64(key)) {
            return true;
        }
        let spill = self.spill.lock().unwrap_or_else(PoisonError::into_inner);
        spill.get(&id.0).is_some_and(|kept| **kept == *state)
    }

    #[inline]
    fn appended(&self, id: StateId, key: &[u32], state: &[u32]) {
        if Codec::escaped(as_u64(key)) {
            // Kept aside before the slot publishes the entry, under the lock readers take.
            self.spill.lock().unwrap_or_else(PoisonError::into_inner).insert(id.0, state.into());
        }
    }

    fn rehash(&self, id: StateId) -> u64 {
        let key = self.table.published(id);
        if Codec::escaped(as_u64(key)) {
            let spill = self.spill.lock().unwrap_or_else(PoisonError::into_inner);
            return hash::words(&spill[&id.0]);
        }
        hash::words(key)
    }
}

impl PackedSeen {
    /// The entry of `state` packed onto the end of `buf`, as [`Seen::key`] gives it, from the
    /// stored state `near`, whose words are `near_state`: only the slots that differ from it
    /// are encoded.
    ///
    /// # Safety
    ///
    /// As [`Seen::state`].
    #[inline]
    unsafe fn key_near<'a>(
        &self,
        state: &'a [u32],
        near: StateId,
        near_state: &[u32],
        buf: &'a mut Vec<u64>,
    ) -> &'a [u32] {
        let near_packed = as_u64(self.table.published(near));
        if Codec::escaped(near_packed) {
            return self.key(state, buf);
        }
        let at = buf.len();
        buf.resize(at + self.codec.words(), 0);
        self.codec.pack_near(as_u64(state), as_u64(near_state), near_packed, &mut buf[at..]);
        as_u32(&buf[at..])
    }
}

impl SeenSet {
    /// [`Seen::key`] of `state`, a successor of the stored state `near`, whose words are
    /// `near_state`: a packed set encodes only the slots in which they differ.
    ///
    /// # Safety
    ///
    /// As [`Seen::state`].
    #[inline]
    pub unsafe fn key_near<'a>(
        &self,
        state: &'a [u32],
        near: StateId,
        near_state: &[u32],
        buf: &'a mut Vec<u64>,
    ) -> &'a [u32] {
        match self {
            SeenSet::Plain(set) => set.key(state, buf),
            // SAFETY: the caller's guarantee.
            SeenSet::Packed(set) => unsafe { set.key_near(state, near, near_state, buf) },
        }
    }
}

impl Seen for PackedSeen {
    fn mode(&self) -> SeenMode {
        SeenMode::Packed
    }

    fn key_words(&self) -> usize {
        self.codec.words()
    }

    #[inline]
    fn key<'a>(&self, state: &'a [u32], buf: &'a mut Vec<u64>) -> &'a [u32] {
        let at = buf.len();
        buf.resize(at + self.codec.words(), 0);
        self.codec.pack(as_u64(state), &mut buf[at..]);
        as_u32(&buf[at..])
    }

    /// The key's hash, or for an escape entry, which all look alike, the state's.
    #[inline]
    fn hash(&self, key: &[u32], state: &[u32]) -> EntryHash {
        if Codec::escaped(as_u64(key)) {
            return EntryHash(hash::words(state));
        }
        EntryHash(hash::words(key))
    }

    unsafe fn state(&self, id: StateId) -> Got<'_> {
        let mut state = vec![0u64; self.table.width / 2];
        self.unpack(id, as_u32_mut(&mut state));
        Got::Owned(state)
    }

    #[inline]
    unsafe fn state_in<'a>(&'a self, id: StateId, buf: &'a mut [u32]) -> &'a [u32] {
        self.unpack(id, buf);
        buf
    }

    #[inline]
    unsafe fn state_into(&self, id: StateId, state: &mut [u32]) {
        self.unpack(id, state);
    }
}

/// The seen set of a search: plain or packed, as the model's types allow.
pub enum SeenSet {
    Plain(PlainSeen),
    Packed(PackedSeen),
}

impl SeenSet {
    /// The keyed set under a symmetry, or `None` for a set without keys.
    pub fn keyed(&self) -> Option<&PlainSeen> {
        match self {
            SeenSet::Plain(set) if set.key_at != 0 => Some(set),
            _ => None,
        }
    }
}

impl From<PlainSeen> for SeenSet {
    fn from(set: PlainSeen) -> Self {
        SeenSet::Plain(set)
    }
}

impl From<PackedSeen> for SeenSet {
    fn from(set: PackedSeen) -> Self {
        SeenSet::Packed(set)
    }
}

/// Calls `$body` with `$set` bound to the set inside.
macro_rules! each {
    ($self:expr, $set:ident => $body:expr) => {
        match $self {
            SeenSet::Plain($set) => $body,
            SeenSet::Packed($set) => $body,
        }
    };
}

impl Inner for SeenSet {
    #[inline(always)]
    fn table(&self) -> &Table {
        each!(self, set => &set.table)
    }

    #[inline]
    fn matches(&self, id: StateId, key: &[u32], state: &[u32]) -> bool {
        each!(self, set => set.matches(id, key, state))
    }

    #[inline]
    fn appended(&self, id: StateId, key: &[u32], state: &[u32]) {
        each!(self, set => set.appended(id, key, state))
    }

    fn rehash(&self, id: StateId) -> u64 {
        each!(self, set => set.rehash(id))
    }
}

impl Seen for SeenSet {
    fn mode(&self) -> SeenMode {
        each!(self, set => set.mode())
    }

    fn key_words(&self) -> usize {
        each!(self, set => set.key_words())
    }

    #[inline]
    fn key<'a>(&self, state: &'a [u32], buf: &'a mut Vec<u64>) -> &'a [u32] {
        each!(self, set => set.key(state, buf))
    }

    #[inline]
    fn hash(&self, key: &[u32], state: &[u32]) -> EntryHash {
        each!(self, set => set.hash(key, state))
    }

    #[inline]
    unsafe fn state(&self, id: StateId) -> Got<'_> {
        // SAFETY: the caller's guarantee.
        each!(self, set => unsafe { set.state(id) })
    }

    #[inline]
    unsafe fn state_in<'a>(&'a self, id: StateId, buf: &'a mut [u32]) -> &'a [u32] {
        // SAFETY: the caller's guarantee.
        each!(self, set => unsafe { set.state_in(id, buf) })
    }

    #[inline]
    unsafe fn state_into(&self, id: StateId, state: &mut [u32]) {
        // SAFETY: the caller's guarantee.
        each!(self, set => unsafe { set.state_into(id, state) })
    }
}

fn as_u32(words: &[u64]) -> &[u32] {
    // SAFETY: a u64 is two u32s.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u32>(), 2 * words.len()) }
}

fn as_u32_mut(words: &mut [u64]) -> &mut [u32] {
    // SAFETY: a u64 is two u32s.
    unsafe { std::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u32>(), 2 * words.len()) }
}

fn as_u64(words: &[u32]) -> &[u64] {
    debug_assert!(words.as_ptr().cast::<u64>().is_aligned() && words.len().is_multiple_of(2));
    // SAFETY: entries and states are 8-aligned, and whole u64s.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u64>(), words.len() / 2) }
}

/// The table both kinds of set share, and the hooks by which a kind compares, keeps aside
/// and rehashes its entries. Public only inside this module, so no one outside implements
/// [`Seen`] or reaches the table.
mod raw {
    use std::{
        cell::UnsafeCell,
        sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering},
    };

    use super::StateId;
    use crate::store::{REHASH_RUN, in_parallel, put_rehashed, zeroed_slots};

    /// Asks the CPU to load the cache line at `at`. A prefetch reads nothing and can't fault,
    /// so `at` may be any address.
    #[inline(always)]
    fn prefetch(at: *const u8) {
        #[cfg(target_arch = "aarch64")]
        // SAFETY: as above.
        unsafe {
            std::arch::asm!("prfm pldl1keep, [{0}]", in(reg) at, options(nostack, preserves_flags, readonly));
        }
        #[cfg(target_arch = "x86_64")]
        // SAFETY: as above; SSE is part of x86-64.
        unsafe {
            std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(at.cast());
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        let _ = at;
    }

    /// States per arena chunk: fewer in wasm, where a chunk's memory is taken whole when it
    /// is made (RFD0011).
    const CHUNK: usize = if cfg!(target_family = "wasm") { 1 << 12 } else { 1 << 16 };
    /// Chunks per arena: 2^16 chunks of 2^16 states is 2^32 states per worker, and in wasm
    /// 2^28.
    const CHUNKS: usize = 1 << 16;
    pub const INDEX_BITS: u32 = 40;
    const WORKER_BITS: u32 = 8;
    pub const TAG_SHIFT: u32 = INDEX_BITS + WORKER_BITS;

    /// How a kind of set treats its entries.
    pub trait Inner {
        fn table(&self) -> &Table;
        /// Whether the published entry `id` is `key`, the entry of `state`.
        fn matches(&self, id: StateId, key: &[u32], state: &[u32]) -> bool;
        /// Called once the entry `key` of `state` is written as `id`, before it is published.
        fn appended(&self, id: StateId, key: &[u32], state: &[u32]);
        /// The hash of the published entry `id`.
        fn rehash(&self, id: StateId) -> u64;
    }

    struct Arena {
        chunks: Box<[AtomicPtr<u32>]>,
        claimed: AtomicBool,
        /// States this arena's writer published.
        published: AtomicUsize,
    }

    pub struct Table {
        /// Words of a state, or of a state and its key.
        pub width: usize,
        /// Words of an entry as stored: `width`, or under a codec its packed width.
        pub entry_width: usize,
        /// Words from one entry to the next: the entry, padded to an even length, and its
        /// mark.
        pub stride: usize,
        mark_at: usize,
        slots: UnsafeCell<Box<[AtomicU64]>>,
        mask: UnsafeCell<usize>,
        arenas: Box<[Arena]>,
    }

    // SAFETY: workers share the table only through its atomic slots; `grow`, the one place
    // that replaces it, requires that no other thread uses the set meanwhile. The arenas are
    // written only by their writer, and read only where a published slot names them.
    unsafe impl Sync for Table {}
    unsafe impl Send for Table {}

    impl Table {
        pub fn new(width: usize, entry_width: usize, capacity_log2: u32, workers: usize) -> Self {
            assert!(width > 0, "a state has at least one word");
            assert!(workers > 0 && workers <= 1 << WORKER_BITS, "1 to 256 workers");
            let arenas = (0..workers)
                .map(|_| Arena {
                    chunks: (0..CHUNKS).map(|_| AtomicPtr::new(std::ptr::null_mut())).collect(),
                    claimed: AtomicBool::new(false),
                    published: AtomicUsize::new(0),
                })
                .collect();
            // u64s, so every mark is 8-aligned: the stride is even.
            let mark_at = entry_width.next_multiple_of(2);
            Table {
                width,
                entry_width,
                stride: mark_at + 2,
                mark_at,
                slots: UnsafeCell::new(zeroed_slots(capacity_log2)),
                mask: UnsafeCell::new((1 << capacity_log2) - 1),
                arenas,
            }
        }

        #[inline(always)]
        pub fn slots(&self) -> (&[AtomicU64], usize) {
            // SAFETY: only `grow` replaces the table, and nothing uses the set while it does.
            unsafe { (&*self.slots.get(), *self.mask.get()) }
        }

        pub fn claim(&self, worker: usize) {
            let claimed = self.arenas[worker].claimed.swap(true, Ordering::AcqRel);
            assert!(!claimed, "worker {worker}'s arena has a writer already");
        }

        pub fn len(&self) -> usize {
            self.arenas.iter().map(|a| a.published.load(Ordering::Acquire)).sum()
        }

        pub fn arena_len(&self, worker: usize) -> usize {
            self.arenas[worker].published.load(Ordering::Acquire)
        }

        pub fn publish(&self, worker: usize, len: usize) {
            self.arenas[worker].published.store(len, Ordering::Release);
        }

        #[inline(always)]
        pub fn prefetch(&self, hash: u64) {
            let (slots, mask) = self.slots();
            prefetch(&slots[hash as usize & mask] as *const AtomicU64 as *const u8);
        }

        /// Loads into the cache the entry the slot `hash` starts probing at names, when its
        /// tag is `hash`'s: the entry a lookup of a state seen before compares. Call it after
        /// [`Table::prefetch`] has had time to bring in the slot.
        #[inline(always)]
        pub fn prefetch_entry(&self, hash: u64) {
            let (slots, mask) = self.slots();
            let slot = slots[hash as usize & mask].load(Ordering::Relaxed);
            if slot == 0 || slot >> TAG_SHIFT != (hash >> TAG_SHIFT) | 1 {
                return;
            }
            let id = StateId(slot & ((1 << TAG_SHIFT) - 1));
            let (chunk, offset) = (id.index() / CHUNK, id.index() % CHUNK);
            let base = self.arenas[id.worker()].chunks[chunk].load(Ordering::Relaxed);
            if !base.is_null() {
                prefetch(base.wrapping_add(offset * self.stride) as *const u8);
            }
        }

        /// Writes the entry `key` and its mark as `id`, the next of its worker's arena,
        /// unpublished. Only that worker's writer calls it.
        pub fn append(&self, id: StateId, key: &[u32], mark: u64) {
            let (chunk, offset) = (id.index() / CHUNK, id.index() % CHUNK);
            let cell = &self.arenas[id.worker()].chunks[chunk];
            let mut base = cell.load(Ordering::Acquire);
            if base.is_null() {
                let words = vec![0u64; CHUNK * self.stride / 2].into_boxed_slice();
                base = Box::into_raw(words).cast::<u32>();
                cell.store(base, Ordering::Release);
            }
            // SAFETY: only this worker's writer writes its arena, and nothing published names
            // this entry yet, so no one reads it.
            unsafe {
                let entry = base.add(offset * self.stride);
                std::ptr::copy_nonoverlapping(key.as_ptr(), entry, self.entry_width);
                entry.add(self.mark_at).cast::<u64>().write(mark);
            }
        }

        #[inline]
        pub fn entry(&self, id: StateId) -> *mut u32 {
            let (chunk, offset) = (id.index() / CHUNK, id.index() % CHUNK);
            let base = self.arenas[id.worker()].chunks[chunk].load(Ordering::Acquire);
            debug_assert!(!base.is_null());
            // SAFETY: a published id names an entry in an allocated chunk.
            unsafe { base.add(offset * self.stride) }
        }

        #[inline]
        pub fn published(&self, id: StateId) -> &[u32] {
            // SAFETY: the id came from a published slot, so its words were written before.
            unsafe { std::slice::from_raw_parts(self.entry(id), self.entry_width) }
        }

        pub fn mark_cell(&self, id: StateId) -> &AtomicU64 {
            // SAFETY: a published entry's mark is 8-aligned (chunks are u64s and the stride
            // is even), and only atomics access it once the entry is published.
            unsafe { AtomicU64::from_ptr(self.entry(id).add(self.mark_at).cast::<u64>()) }
        }

        /// Doubles the table, rehashing every state by `rehash` on up to `threads` threads.
        ///
        /// # Safety
        ///
        /// No other thread may use the set until it returns.
        pub unsafe fn grow(&self, threads: usize, rehash: &(dyn Fn(StateId) -> u64 + Sync)) {
            let log2 = (self.slots().1 + 1).trailing_zeros() + 1;
            let slots = zeroed_slots(log2);
            let mask = (1usize << log2) - 1;
            // Runs of each arena's states, in order.
            let runs: Vec<(usize, usize, usize)> = (self.arenas.iter().enumerate())
                .flat_map(|(worker, arena)| {
                    let n = arena.published.load(Ordering::Acquire);
                    (0..n).step_by(REHASH_RUN).map(move |at| (worker, at, (at + REHASH_RUN).min(n)))
                })
                .collect();
            in_parallel(threads, runs.len(), |run| {
                let (worker, from, to) = runs[run];
                for index in from..to {
                    let id = StateId::new(worker, index);
                    let hash = rehash(id);
                    let tag = (hash >> TAG_SHIFT) | 1;
                    put_rehashed(&slots, mask, hash, (tag << TAG_SHIFT) | id.0);
                }
            });
            // SAFETY: the caller guarantees no one else uses the set.
            unsafe {
                *self.slots.get() = slots;
                *self.mask.get() = mask;
            }
        }
    }

    impl Drop for Table {
        fn drop(&mut self) {
            for arena in &mut self.arenas {
                // `append` writes entry `len` into chunk `len / CHUNK` before it is published,
                // so only chunks up to `published / CHUNK` can have been made. Reading past
                // them touches untouched pages of the chunk table (half a MiB an arena).
                let made = (*arena.published.get_mut() / CHUNK + 1).min(arena.chunks.len());
                for cell in &mut arena.chunks[..made] {
                    #[cfg(test)]
                    super::tests::DROP_READS.set(super::tests::DROP_READS.get() + 1);
                    let base = *cell.get_mut();
                    if !base.is_null() {
                        // SAFETY: allocated in `append` as a boxed slice of this many u64s.
                        drop(unsafe {
                            Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                                base.cast::<u64>(),
                                CHUNK * self.stride / 2,
                            ))
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Chunk cells `Table::drop` read on this thread.
        pub(super) static DROP_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Dropping a set reads only the chunk cells its arenas could have made, not all
    /// `CHUNKS` of each (ported from Mazen Alshryfy's fix to upstream's `SeenSet::drop`).
    #[test]
    fn drop_reads_only_made_chunks() {
        let plain: SeenSet = PlainSeen::new(4, 4, 2).into();
        {
            let mut w = plain.writer(0);
            w.put(&[1, 2, 3, 4], 0);
        }
        DROP_READS.set(0);
        drop(plain);
        assert_eq!(DROP_READS.get(), 2, "one cell for each of the two arenas");

        let codec = crate::pack::tests::codec();
        let packed: SeenSet = PackedSeen::new(14, codec, 4, 1).into();
        {
            let mut w = packed.writer(0);
            w.put(as_u32(&packable(1, 0)), 0);
        }
        DROP_READS.set(0);
        drop(packed);
        assert_eq!(DROP_READS.get(), 1);
    }

    #[test]
    fn a_state_is_new_once() {
        let set = PlainSeen::new(4, 4, 1);
        let mut w = set.writer(0);
        let a = [1, 2, 3, 4];
        let Inserted::New(id) = w.put(&a, 0) else { panic!() };
        assert_eq!(w.put(&a, 0), Inserted::Seen(id));
        assert_eq!(set.find(&a), Some(id));
        // SAFETY: `id` came from this set.
        assert_eq!(&*unsafe { set.state(id) }, &a);
        assert_eq!(set.mode(), SeenMode::Plain);
    }

    #[test]
    fn colliding_states_are_told_apart() {
        // Every state gets the same hash, so each probe compares the words. (Growing would
        // rehash them properly; this set never grows.)
        let set = PlainSeen::new(2, 6, 1);
        let mut w = set.writer(0);
        let h = EntryHash(42);
        let ids: Vec<_> = (0..20)
            .map(|i| match w.insert_key(&[i, i + 1], &[i, i + 1], h, 0) {
                Inserted::New(id) => id,
                seen => panic!("{i}: {seen:?}"),
            })
            .collect();
        for (i, id) in ids.iter().enumerate() {
            let i = i as u32;
            assert_eq!(w.insert_key(&[i, i + 1], &[i, i + 1], h, 0), Inserted::Seen(*id));
        }
        // Found past the others with its hash, and not mistaken for one of them.
        for (i, id) in ids.iter().enumerate() {
            let i = i as u32;
            assert_eq!(set.find_key(&[i, i + 1], &[i, i + 1], h), Some(*id));
        }
        let find = |s: [u32; 2], h| set.find_key(&s, &s, EntryHash(h));
        assert_eq!((find([20, 21], 42), find([0, 2], 42)), (None, None));
        assert_eq!(find([0, 1], 43), None);
        assert_eq!(PlainSeen::new(2, 6, 1).find_key(&[0, 1], &[0, 1], h), None);
    }

    #[test]
    fn workers_racing_store_each_state_once() {
        let set = PlainSeen::new(2, 16, 8);
        let news: Vec<usize> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|t| {
                    let set = &set;
                    s.spawn(move || {
                        let mut w = set.writer(t);
                        let mut news = 0;
                        // Every worker inserts the same states, in a different order.
                        for i in 0..10_000u32 {
                            let k = (i * 7919 + t as u32 * 104_729) % 10_000;
                            if let Inserted::New(_) = w.put(&[k, !k], 0) {
                                news += 1;
                            }
                        }
                        news
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(news.iter().sum::<usize>(), 10_000);
    }

    #[test]
    #[should_panic(expected = "the seen set is full")]
    fn a_full_set_says_so() {
        let set = PlainSeen::new(2, 2, 1);
        let mut w = set.writer(0);
        for i in 0..5 {
            w.put(&[i, 0], 0);
        }
    }

    #[test]
    fn marks_only_go_down_and_growing_keeps_every_state() {
        let set = PlainSeen::new(4, 4, 2);
        let mut w = set.writer(1);
        let state = |i: u32| [i, i * 3, !i, 0];
        let ids: Vec<_> = (0..7u32)
            .map(|i| {
                let Inserted::New(id) = w.put(&state(i), 100 + u64::from(i)) else {
                    panic!("{i} is new")
                };
                id
            })
            .collect();
        set.lower_mark(ids[2], 5);
        set.lower_mark(ids[2], 50);
        assert_eq!(set.mark(ids[2]), 5);
        assert_eq!(set.mark(ids[3]), 103);
        assert_eq!(set.len(), 7);
        // SAFETY: nothing else uses the set.
        unsafe { set.grow(1) };
        assert_eq!(set.capacity(), 32);
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(w.put(&state(i as u32), 0), Inserted::Seen(*id));
        }
        assert_eq!(set.mark(ids[2]), 5, "a mark survives growing");
    }

    #[test]
    fn growing_on_several_threads_keeps_every_state_of_every_arena() {
        // Enough states for runs on several threads, in two arenas.
        let set = PlainSeen::new(2, 20, 2);
        let mut writers = [set.writer(0), set.writer(1)];
        let n = 300_000u32;
        let ids: Vec<StateId> = (0..n)
            .map(|i| match writers[(i % 2) as usize].put(&[i, !i], u64::from(i)) {
                Inserted::New(id) => id,
                seen => panic!("{seen:?}"),
            })
            .collect();
        // SAFETY: nothing else uses the set.
        unsafe { set.grow(4) };
        assert_eq!(set.capacity(), 1 << 21);
        for (i, id) in ids.iter().enumerate() {
            let i = i as u32;
            assert_eq!(writers[0].put(&[i, !i], 0), Inserted::Seen(*id));
            assert_eq!(set.mark(*id), u64::from(i));
        }
        assert_eq!(set.len(), n as usize);
    }

    #[test]
    fn a_keyed_entry_is_found_by_its_key_and_keeps_its_state_until_replaced() {
        // Each entry: a state of two words, then a key of two.
        let set = PlainSeen::keyed(4, 2, 4, 1);
        assert_eq!(set.mode(), SeenMode::Keyed);
        let mut w = set.writer(0);
        let a = [1, 2, 9, 9];
        let b = [3, 4, 9, 9];
        let Inserted::New(id) = w.put(&a, 7) else { panic!("a is new") };
        assert_eq!(w.put(&b, 5), Inserted::Seen(id), "b has a's key");
        assert_eq!(set.find(&b), Some(id), "found by its key");
        // SAFETY: `id` came from this set.
        assert_eq!(&*unsafe { set.state(id) }, &a, "the first state stays");
        assert!(set.lower_mark(id, 5));
        assert!(!set.lower_mark(id, 6), "6 isn't lower than 5");
        // SAFETY: `id` came from this set, and nothing else uses it.
        unsafe { set.replace(id, &b[..2]) };
        // SAFETY: as above.
        assert_eq!(&*unsafe { set.state(id) }, &b);
        let c = [1, 2, 8, 8];
        assert!(matches!(w.put(&c, 0), Inserted::New(_)), "another key");
        // SAFETY: nothing else uses the set.
        unsafe { set.grow(1) };
        assert_eq!(w.put(&a, 0), Inserted::Seen(id), "growing hashes the key");
        assert_eq!(set.mark(id), 5);
        let any = SeenSet::from(set);
        assert!(any.keyed().is_some());
    }

    fn packable(n: i64, atom: u32) -> Vec<u64> {
        use crate::word::Word;
        [
            Word::small(n).unwrap(),
            Word::TRUE,
            Word::atom(4, atom),
            Word::ABSENT,
            Word::compound(crate::word::Tag::Set, 9),
            Word::small(-n).unwrap(),
            Word::ctor(6, 0),
        ]
        .iter()
        .map(|w| w.raw())
        .collect()
    }

    #[test]
    fn a_packed_set_keeps_states_it_cannot_pack_aside_and_tells_them_apart() {
        let codec = crate::pack::tests::codec();
        let words = codec.words();
        let set = PackedSeen::new(14, codec, 4, 1);
        assert_eq!(set.mode(), SeenMode::Packed);
        assert_eq!(set.entry_bytes(), 4 * (2 * words + 2), "a packed entry and its mark");
        let mut w = set.writer(0);
        // In range, then two out of range that pack to the same escape entry.
        let states = [packable(1, 0), packable(100, 0), packable(200, 0), packable(1, 1)];
        let ids: Vec<StateId> = states
            .iter()
            .map(|s| match w.put(as_u32(s), 0) {
                Inserted::New(id) => id,
                seen => panic!("{seen:?}"),
            })
            .collect();
        let check = |w: &mut Writer<PackedSeen>| {
            for (s, id) in states.iter().zip(&ids) {
                assert_eq!(w.put(as_u32(s), 0), Inserted::Seen(*id));
                // SAFETY: `id` came from this set.
                assert_eq!(&*unsafe { set.state(*id) }, as_u32(s));
                let mut buf = [0u32; 14];
                // SAFETY: as above.
                assert_eq!(unsafe { set.state_in(*id, &mut buf) }, as_u32(s));
                assert_eq!(set.find(as_u32(s)), Some(*id));
            }
        };
        check(&mut w);
        assert_eq!(set.spill.lock().unwrap().len(), 2, "the two escapes are kept aside");
        // SAFETY: nothing else uses the set.
        unsafe { set.grow(1) };
        check(&mut w);
        assert_eq!(set.find(as_u32(&packable(300, 0))), None);
    }

    /// The review's crash: a lookup by state in a set that packs, as the probability check
    /// makes, must find what a plain set finds.
    #[test]
    fn plain_and_packed_sets_agree_on_every_accessor() {
        let sets: [SeenSet; 2] = [
            PlainSeen::new(14, 4, 1).into(),
            PackedSeen::new(14, crate::pack::tests::codec(), 4, 1).into(),
        ];
        let modes: Vec<_> = sets.iter().map(Seen::mode).collect();
        assert_eq!(modes, [SeenMode::Plain, SeenMode::Packed]);
        let states: Vec<_> =
            (0..40).map(|i| packable(i % 8 - 3 + (i / 8) * 50, (i % 3) as u32)).collect();
        let seen: Vec<Vec<(bool, Vec<u32>, bool)>> = sets
            .iter()
            .map(|set| {
                let mut w = set.writer(0);
                let mut out = Vec::new();
                for (i, s) in states.iter().enumerate() {
                    let new = matches!(w.put(as_u32(s), i as u64), Inserted::New(_));
                    if i % 10 == 9 {
                        // SAFETY: nothing else uses the set; the writer is idle.
                        unsafe { set.grow(1) };
                    }
                    let id = set.find(as_u32(s)).expect("found once put");
                    let mut buf = vec![0u32; 14];
                    // SAFETY: `id` came from this set.
                    let back = unsafe { set.state_in(id, &mut buf) }.to_vec();
                    out.push((new, back, set.mark(id) <= i as u64));
                }
                out
            })
            .collect();
        assert_eq!(seen[0], seen[1]);
        assert_eq!(sets[0].len(), sets[1].len());
    }

    #[test]
    #[should_panic(expected = "has a writer already")]
    fn an_arena_has_one_writer() {
        let set = PlainSeen::new(2, 4, 1);
        let _a = set.writer(0);
        let _b = set.writer(0);
    }
}
