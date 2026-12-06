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
//! An entry may hold a key after its state (RFD0007): then the table hashes and compares only
//! the key, and the entry keeps one state with that key, which the search may replace between
//! levels ([`SeenSet::replace`]). Without a key, the key is the whole entry.
//!
//! Under a [`Codec`], an entry is the state packed into bits ([`crate::pack`]), which the
//! table compares in place of the state; the hash is still the state's. A state the codec
//! can't pack is the escape entry, with its words kept aside, and compared with them.
//!
//! The table doesn't grow while workers insert. Between levels, or while every worker
//! waits, the search doubles it ([`SeenSet::grow`]); the arenas don't move.

use std::{
    cell::UnsafeCell,
    collections::HashMap,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering},
    },
};

use crate::{
    hash,
    pack::Codec,
    store::{REHASH_RUN, in_parallel, put_rehashed, zeroed_slots},
};

/// States per arena chunk: fewer in wasm, where a chunk's memory is taken whole when it is
/// made (RFD0011).
const CHUNK: usize = if cfg!(target_family = "wasm") { 1 << 12 } else { 1 << 16 };
/// Chunks per arena: 2^16 chunks of 2^16 states is 2^32 states per worker, and in wasm 2^28.
const CHUNKS: usize = 1 << 16;
const INDEX_BITS: u32 = 40;
const WORKER_BITS: u32 = 8;
const TAG_SHIFT: u32 = INDEX_BITS + WORKER_BITS;

/// A stored state: the worker that found it and its position in that worker's arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StateId(u64);

impl StateId {
    fn new(worker: usize, index: usize) -> Self {
        StateId(((worker as u64) << INDEX_BITS) | index as u64)
    }

    pub fn worker(self) -> usize {
        (self.0 >> INDEX_BITS) as usize
    }

    pub fn index(self) -> usize {
        (self.0 & ((1 << INDEX_BITS) - 1)) as usize
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Inserted {
    New(StateId),
    Seen(StateId),
}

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
            // SAFETY: a u64 is two u32s.
            Got::Owned(words) => unsafe {
                std::slice::from_raw_parts(words.as_ptr().cast::<u32>(), 2 * words.len())
            },
        }
    }
}

/// The one writer of a worker's arena.
pub struct Writer<'s> {
    set: &'s SeenSet,
    worker: usize,
    len: usize,
    /// The packed entry being inserted, under a codec.
    packed: Vec<u64>,
}

impl Writer<'_> {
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
    /// entry with its key. `hash` must be `hash::words` of its key if the set is to grow.
    ///
    /// # Panics
    ///
    /// If the table is full.
    ///
    /// If the set packs its states, `hash` is ignored: [`Writer::put`] works the entry and its
    /// hash out.
    #[inline]
    pub fn insert(&mut self, state: &[u32], hash: u64, mark: u64) -> Inserted {
        if self.set.codec.is_some() {
            return self.put(state, mark);
        }
        self.insert_key(state, state, hash, mark)
    }

    /// Inserts `state`, working out its entry and the entry's hash: [`Writer::insert`] with the
    /// hash [`SeenSet::hash`] gives.
    pub fn put(&mut self, state: &[u32], mark: u64) -> Inserted {
        let set = self.set;
        debug_assert_eq!(state.len(), set.width);
        let mut packed = std::mem::take(&mut self.packed);
        packed.clear();
        let key = set.key(state, &mut packed);
        let hash = set.hash(key, state);
        let inserted = self.insert_key(key, state, hash, mark);
        self.packed = packed;
        inserted
    }

    /// Inserts `state`, whose entry is `key` ([`SeenSet::key`]) and whose hash is `hash`
    /// ([`SeenSet::hash`]).
    #[inline]
    pub fn insert_key(&mut self, key: &[u32], state: &[u32], hash: u64, mark: u64) -> Inserted {
        let set = self.set;
        debug_assert_eq!(state.len(), set.width);
        debug_assert_eq!(key.len(), set.entry_width);
        let (slots, mask) = set.table();
        let tag = (hash >> TAG_SHIFT) | 1;
        let mut i = hash as usize & mask;
        let mut copied = false;
        let mut probes = 0;
        loop {
            let mut slot = slots[i].load(Ordering::Acquire);
            if slot == 0 {
                if !copied {
                    self.append(key, state, mark);
                    copied = true;
                }
                let id = StateId::new(self.worker, self.len);
                match slots[i].compare_exchange(
                    0,
                    (tag << TAG_SHIFT) | id.0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        self.len += 1;
                        set.arenas[self.worker].published.store(self.len, Ordering::Release);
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

    /// Writes the entry `key` of `state` and its mark where the next state goes, unpublished.
    fn append(&self, key: &[u32], state: &[u32], mark: u64) {
        let set = self.set;
        let (chunk, offset) = (self.len / CHUNK, self.len % CHUNK);
        let cell = &set.arenas[self.worker].chunks[chunk];
        let mut base = cell.load(Ordering::Acquire);
        if base.is_null() {
            // u64s, so every mark is 8-aligned: the stride is even.
            let words = vec![0u64; CHUNK * set.stride / 2].into_boxed_slice();
            base = Box::into_raw(words).cast::<u32>();
            cell.store(base, Ordering::Release);
        }
        // SAFETY: only this writer writes its arena, and nothing published names this entry
        // yet, so no one reads it.
        unsafe {
            let entry = base.add(offset * set.stride);
            std::ptr::copy_nonoverlapping(key.as_ptr(), entry, set.entry_width);
            entry.add(set.mark_at).cast::<u64>().write(mark);
        }
        if set.codec.is_some() && Codec::escaped(as_u64(key)) {
            // Kept aside before the slot publishes the entry, under the lock readers take.
            let id = StateId::new(self.worker, self.len);
            set.spill.lock().unwrap_or_else(PoisonError::into_inner).insert(id.0, state.into());
        }
    }
}

struct Arena {
    chunks: Box<[AtomicPtr<u32>]>,
    claimed: AtomicBool,
    /// States this arena's writer published.
    published: AtomicUsize,
}

pub struct SeenSet {
    width: usize,
    /// Words of an entry as stored: `width`, or under a codec its packed width.
    entry_width: usize,
    codec: Option<Codec>,
    /// The states of escape entries, by id.
    spill: Mutex<HashMap<u64, Box<[u32]>>>,
    /// Where an entry's key starts: 0 when the key is the whole entry.
    key_at: usize,
    /// Words from one entry to the next: the state, padded to an even length, and its mark.
    stride: usize,
    mark_at: usize,
    slots: UnsafeCell<Box<[AtomicU64]>>,
    mask: UnsafeCell<usize>,
    arenas: Box<[Arena]>,
}

// SAFETY: workers share the table only through its atomic slots; `grow`, the one place that
// replaces the table, requires that no other thread uses the set meanwhile. The arenas are
// written only by their writer, and read only where a published slot names them.
unsafe impl Sync for SeenSet {}
unsafe impl Send for SeenSet {}

impl SeenSet {
    /// A set of states of `width` words, with `2^capacity_log2` slots and an arena for each
    /// of `workers` writers. Keep it at most half full, or probes get long.
    pub fn new(width: usize, capacity_log2: u32, workers: usize) -> Self {
        SeenSet::keyed(width, 0, capacity_log2, workers)
    }

    /// A set of entries of `width` words, each a state and then, from word `key_at`, its key.
    pub fn keyed(width: usize, key_at: usize, capacity_log2: u32, workers: usize) -> Self {
        assert!(width > 0, "a state has at least one word");
        assert!(key_at < width, "a key has at least one word");
        assert!(workers > 0 && workers <= 1 << WORKER_BITS, "1 to 256 workers");
        let arenas = (0..workers)
            .map(|_| Arena {
                chunks: (0..CHUNKS).map(|_| AtomicPtr::new(std::ptr::null_mut())).collect(),
                claimed: AtomicBool::new(false),
                published: AtomicUsize::new(0),
            })
            .collect();
        let mark_at = width.next_multiple_of(2);
        SeenSet {
            width,
            entry_width: width,
            codec: None,
            spill: Mutex::new(HashMap::new()),
            key_at,
            stride: mark_at + 2,
            mark_at,
            slots: UnsafeCell::new(zeroed_slots(capacity_log2)),
            mask: UnsafeCell::new((1 << capacity_log2) - 1),
            arenas,
        }
    }

    /// A set of states of `width` words, which store as `codec` packs them.
    pub(crate) fn packed(width: usize, codec: Codec, capacity_log2: u32, workers: usize) -> Self {
        assert_eq!(width, 2 * codec.slots(), "a state of the codec's slots");
        let mut set = SeenSet::new(width, capacity_log2, workers);
        set.entry_width = 2 * codec.words();
        set.mark_at = set.entry_width;
        set.stride = set.mark_at + 2;
        set.codec = Some(codec);
        set
    }

    /// The entry of `state`: the state, or under a codec the state packed onto the end of
    /// `buf`.
    #[inline]
    pub fn key<'a>(&self, state: &'a [u32], buf: &'a mut Vec<u64>) -> &'a [u32] {
        let Some(codec) = &self.codec else { return state };
        let at = buf.len();
        buf.resize(at + codec.words(), 0);
        codec.pack(as_u64(state), &mut buf[at..]);
        as_u32(&buf[at..])
    }

    /// Whether the set packs its states, so that an entry isn't the state.
    #[inline]
    pub fn packs(&self) -> bool {
        self.codec.is_some()
    }

    /// `u64`s in a packed entry, or 0 if the set doesn't pack its states.
    pub fn key_words(&self) -> usize {
        self.codec.as_ref().map_or(0, Codec::words)
    }

    /// The hash the table places the entry `key` of `state` by: its key's, or for an escape
    /// entry, which all look alike, its state's.
    #[inline]
    pub fn hash(&self, key: &[u32], state: &[u32]) -> u64 {
        if self.codec.is_some() && Codec::escaped(as_u64(key)) {
            return hash::words(state);
        }
        hash::words(&key[self.key_at..])
    }

    /// Whether the entry `id` is `key`, the entry of `state`.
    #[inline]
    fn matches(&self, id: StateId, key: &[u32], state: &[u32]) -> bool {
        if self.published(id)[self.key_at..] != key[self.key_at..] {
            return false;
        }
        if self.codec.is_none() || !Codec::escaped(as_u64(key)) {
            return true;
        }
        let spill = self.spill.lock().unwrap_or_else(PoisonError::into_inner);
        spill.get(&id.0).is_some_and(|kept| **kept == *state)
    }

    /// Bytes an entry takes in the arenas.
    pub fn entry_bytes(&self) -> usize {
        4 * self.stride
    }

    /// The writer of `worker`'s arena.
    ///
    /// # Panics
    ///
    /// If the arena has a writer already.
    pub fn writer(&self, worker: usize) -> Writer<'_> {
        let claimed = self.arenas[worker].claimed.swap(true, Ordering::AcqRel);
        assert!(!claimed, "worker {worker}'s arena has a writer already");
        Writer { set: self, worker, len: 0, packed: Vec::new() }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    fn table(&self) -> (&[AtomicU64], usize) {
        // SAFETY: only `grow` replaces the table, and nothing uses the set while it does.
        unsafe { (&*self.slots.get(), *self.mask.get()) }
    }

    /// Slots in the table.
    pub fn capacity(&self) -> usize {
        self.table().1 + 1
    }

    /// States stored.
    pub fn len(&self) -> usize {
        self.arenas.iter().map(|a| a.published.load(Ordering::Acquire)).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// States `worker`'s arena holds.
    pub fn arena_len(&self, worker: usize) -> usize {
        self.arenas[worker].published.load(Ordering::Acquire)
    }

    /// The entry with the key of `entry`, an entry of the set's width whose key's hash is
    /// `hash`, if the set has one. An entry being stored meanwhile may or may not be found.
    ///
    /// # Panics
    ///
    /// If the set packs its states: [`SeenSet::find_key`] finds those.
    pub fn find(&self, entry: &[u32], hash: u64) -> Option<StateId> {
        assert!(self.codec.is_none(), "the set packs its states");
        self.find_key(entry, entry, hash)
    }

    /// The entry `key` ([`SeenSet::key`]) of `entry`, whose hash is `hash`
    /// ([`SeenSet::hash`]), if the set has it.
    pub fn find_key(&self, key: &[u32], entry: &[u32], hash: u64) -> Option<StateId> {
        debug_assert_eq!(entry.len(), self.width);
        let (slots, mask) = self.table();
        let tag = (hash >> TAG_SHIFT) | 1;
        let mut i = hash as usize & mask;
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
    pub fn prefetch(&self, hash: u64) {
        let (slots, mask) = self.table();
        let slot = &slots[hash as usize & mask];
        #[cfg(target_arch = "aarch64")]
        // SAFETY: a prefetch reads nothing and can't fault.
        unsafe {
            std::arch::asm!("prfm pldl1keep, [{0}]", in(reg) slot as *const AtomicU64, options(nostack, preserves_flags, readonly));
        }
        #[cfg(not(target_arch = "aarch64"))]
        let _ = slot;
    }

    /// The state stored under `id`.
    ///
    /// # Safety
    ///
    /// `id` must have been returned by this set's `insert`: an id from another set may name
    /// words no one wrote.
    #[inline]
    pub unsafe fn state(&self, id: StateId) -> Got<'_> {
        let Some(codec) = &self.codec else { return Got::Borrowed(self.published(id)) };
        let mut state = vec![0u64; self.width / 2];
        // SAFETY: a u64 is two u32s.
        let words =
            unsafe { std::slice::from_raw_parts_mut(state.as_mut_ptr().cast::<u32>(), self.width) };
        self.unpack(codec, id, words);
        Got::Owned(state)
    }

    /// The state stored under `id`, in a set that doesn't pack its states.
    ///
    /// # Safety
    ///
    /// `id` must have been returned by this set's `insert`: an id from another set may name
    /// words no one wrote.
    ///
    /// # Panics
    ///
    /// If the set packs its states: [`SeenSet::state`] reads those.
    #[inline]
    pub unsafe fn get(&self, id: StateId) -> &[u32] {
        assert!(self.codec.is_none(), "the set packs its states");
        self.published(id)
    }

    /// Writes the state stored under `id` into `state`, of the set's width.
    ///
    /// # Safety
    ///
    /// As [`SeenSet::state`].
    #[inline]
    pub unsafe fn get_into(&self, id: StateId, state: &mut [u32]) {
        match &self.codec {
            None => state.copy_from_slice(self.published(id)),
            Some(codec) => self.unpack(codec, id, state),
        }
    }

    fn unpack(&self, codec: &Codec, id: StateId, state: &mut [u32]) {
        let packed = as_u64(self.published(id));
        if Codec::escaped(packed) {
            let spill = self.spill.lock().unwrap_or_else(PoisonError::into_inner);
            state.copy_from_slice(&spill[&id.0]);
        } else {
            codec.unpack(packed, state);
        }
    }

    #[inline]
    fn entry(&self, id: StateId) -> *mut u32 {
        let (chunk, offset) = (id.index() / CHUNK, id.index() % CHUNK);
        let base = self.arenas[id.worker()].chunks[chunk].load(Ordering::Acquire);
        debug_assert!(!base.is_null());
        // SAFETY: a published id names an entry in an allocated chunk.
        unsafe { base.add(offset * self.stride) }
    }

    #[inline]
    fn published(&self, id: StateId) -> &[u32] {
        // SAFETY: the id came from a published slot, so its words were written before.
        unsafe { std::slice::from_raw_parts(self.entry(id), self.entry_width) }
    }

    fn mark_cell(&self, id: StateId) -> &AtomicU64 {
        // SAFETY: a published entry's mark is 8-aligned (chunks are u64s and the stride is
        // even), and only atomics access it once the entry is published.
        unsafe { AtomicU64::from_ptr(self.entry(id).add(self.mark_at).cast::<u64>()) }
    }

    /// The state's mark.
    pub fn mark(&self, id: StateId) -> u64 {
        self.mark_cell(id).load(Ordering::Acquire)
    }

    /// Lowers the state's mark to `mark`, if that is lower, and says whether it was.
    pub fn lower_mark(&self, id: StateId, mark: u64) -> bool {
        self.mark_cell(id).fetch_min(mark, Ordering::AcqRel) > mark
    }

    /// Replaces the state of the entry `id` with `state`, which has the entry's key, keeping
    /// the key and the mark.
    ///
    /// # Safety
    ///
    /// `id` must have been returned by this set's `insert`, and no other thread may use the
    /// set until it returns.
    pub unsafe fn replace(&self, id: StateId, state: &[u32]) {
        assert_eq!(state.len(), self.key_at, "a state without its key");
        assert!(self.codec.is_none(), "a keyed set doesn't pack");
        // SAFETY: the entry is published, and the caller guarantees no one reads it now.
        unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), self.entry(id), state.len()) };
    }

    /// Doubles the table, rehashing every state on up to `threads` threads.
    ///
    /// # Safety
    ///
    /// No other thread may use the set until it returns.
    pub unsafe fn grow(&self, threads: usize) {
        let log2 = self.capacity().trailing_zeros() + 1;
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
                let key = self.published(id);
                let hash = if self.codec.is_some() && Codec::escaped(as_u64(key)) {
                    let spill = self.spill.lock().unwrap_or_else(PoisonError::into_inner);
                    hash::words(&spill[&id.0])
                } else {
                    hash::words(&key[self.key_at..])
                };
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

fn as_u32(words: &[u64]) -> &[u32] {
    // SAFETY: a u64 is two u32s.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u32>(), 2 * words.len()) }
}

fn as_u64(words: &[u32]) -> &[u64] {
    debug_assert!(words.as_ptr().cast::<u64>().is_aligned() && words.len().is_multiple_of(2));
    // SAFETY: entries and states are 8-aligned, and whole u64s.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u64>(), words.len() / 2) }
}

impl Drop for SeenSet {
    fn drop(&mut self) {
        for arena in &self.arenas {
            for cell in &arena.chunks {
                let base = cell.load(Ordering::Acquire);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash;

    #[test]
    fn a_state_is_new_once() {
        let set = SeenSet::new(3, 4, 1);
        let mut w = set.writer(0);
        let a = [1, 2, 3];
        let Inserted::New(id) = w.insert(&a, hash::words(&a), 0) else { panic!() };
        assert_eq!(w.insert(&a, hash::words(&a), 0), Inserted::Seen(id));
        // SAFETY: `id` came from this set.
        assert_eq!(unsafe { set.get(id) }, &a);
    }

    #[test]
    fn colliding_states_are_told_apart() {
        // Every state gets the same hash, so each probe compares the words. (Growing would
        // rehash them properly; this set never grows.)
        let set = SeenSet::new(2, 6, 1);
        let mut w = set.writer(0);
        let ids: Vec<_> = (0..20)
            .map(|i| match w.insert(&[i, i + 1], 42, 0) {
                Inserted::New(id) => id,
                seen => panic!("{i}: {seen:?}"),
            })
            .collect();
        for (i, id) in ids.iter().enumerate() {
            let i = i as u32;
            assert_eq!(w.insert(&[i, i + 1], 42, 0), Inserted::Seen(*id));
        }
        // Found past the others with its hash, and not mistaken for one of them.
        for (i, id) in ids.iter().enumerate() {
            let i = i as u32;
            assert_eq!(set.find(&[i, i + 1], 42), Some(*id));
        }
        assert_eq!((set.find(&[20, 21], 42), set.find(&[0, 2], 42)), (None, None));
        assert_eq!(set.find(&[0, 1], 43), None);
        assert_eq!(SeenSet::new(2, 6, 1).find(&[0, 1], 42), None);
    }

    #[test]
    fn workers_racing_store_each_state_once() {
        let set = SeenSet::new(2, 16, 8);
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
                            let state = [k, !k];
                            if let Inserted::New(_) = w.insert(&state, hash::words(&state), 0) {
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
        let set = SeenSet::new(1, 2, 1);
        let mut w = set.writer(0);
        for i in 0..5 {
            w.insert(&[i], hash::words(&[i]), 0);
        }
    }

    #[test]
    fn marks_only_go_down_and_growing_keeps_every_state() {
        let set = SeenSet::new(3, 4, 2);
        let mut w = set.writer(1);
        let ids: Vec<_> = (0..7u32)
            .map(|i| {
                let state = [i, i * 3, !i];
                let Inserted::New(id) = w.insert(&state, hash::words(&state), 100 + u64::from(i))
                else {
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
            let i = i as u32;
            let state = [i, i * 3, !i];
            assert_eq!(w.insert(&state, hash::words(&state), 0), Inserted::Seen(*id));
        }
        assert_eq!(set.mark(ids[2]), 5, "a mark survives growing");
    }

    #[test]
    fn growing_on_several_threads_keeps_every_state_of_every_arena() {
        // Enough states for runs on several threads, in two arenas.
        let set = SeenSet::new(2, 20, 2);
        let mut writers = [set.writer(0), set.writer(1)];
        let n = 300_000u32;
        let ids: Vec<StateId> = (0..n)
            .map(|i| {
                let state = [i, !i];
                match writers[(i % 2) as usize].insert(&state, hash::words(&state), u64::from(i)) {
                    Inserted::New(id) => id,
                    seen => panic!("{seen:?}"),
                }
            })
            .collect();
        // SAFETY: nothing else uses the set.
        unsafe { set.grow(4) };
        assert_eq!(set.capacity(), 1 << 21);
        for (i, id) in ids.iter().enumerate() {
            let i = i as u32;
            let state = [i, !i];
            assert_eq!(writers[0].insert(&state, hash::words(&state), 0), Inserted::Seen(*id));
            assert_eq!(set.mark(*id), u64::from(i));
        }
        assert_eq!(set.len(), n as usize);
    }

    #[test]
    fn a_keyed_entry_is_found_by_its_key_and_keeps_its_state_until_replaced() {
        // Each entry: a state of two words, then a key of two.
        let set = SeenSet::keyed(4, 2, 4, 1);
        let mut w = set.writer(0);
        let key = |e: &[u32; 4]| hash::words(&e[2..]);
        let a = [1, 2, 9, 9];
        let b = [3, 4, 9, 9];
        let Inserted::New(id) = w.insert(&a, key(&a), 7) else { panic!("a is new") };
        assert_eq!(w.insert(&b, key(&b), 5), Inserted::Seen(id), "b has a's key");
        // SAFETY: `id` came from this set.
        assert_eq!(unsafe { set.get(id) }, &a, "the first state stays");
        assert!(set.lower_mark(id, 5));
        assert!(!set.lower_mark(id, 6), "6 isn't lower than 5");
        // SAFETY: `id` came from this set, and nothing else uses it.
        unsafe { set.replace(id, &b[..2]) };
        // SAFETY: as above.
        assert_eq!(unsafe { set.get(id) }, &b);
        let c = [1, 2, 8, 8];
        assert!(matches!(w.insert(&c, key(&c), 0), Inserted::New(_)), "another key");
        // SAFETY: nothing else uses the set.
        unsafe { set.grow(1) };
        assert_eq!(w.insert(&a, key(&a), 0), Inserted::Seen(id), "growing hashes the key");
        assert_eq!(set.mark(id), 5);
    }

    #[test]
    fn a_packed_set_keeps_states_it_cannot_pack_aside_and_tells_them_apart() {
        use crate::word::Word;
        let codec = crate::pack::tests::codec();
        let words = codec.words();
        let set = SeenSet::packed(14, codec, 4, 1);
        assert!(set.packs());
        assert_eq!(set.entry_bytes(), 4 * (2 * words + 2), "a packed entry and its mark");
        let mut w = set.writer(0);
        let state = |n: i64, atom: u32| -> Vec<u64> {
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
        };
        // In range, then two out of range that pack to the same escape entry.
        let states = [state(1, 0), state(100, 0), state(200, 0), state(1, 1)];
        let ids: Vec<StateId> = states
            .iter()
            .map(|s| match w.put(as_u32(s), 0) {
                Inserted::New(id) => id,
                seen => panic!("{seen:?}"),
            })
            .collect();
        let check = |w: &mut Writer| {
            for (s, id) in states.iter().zip(&ids) {
                assert_eq!(w.put(as_u32(s), 0), Inserted::Seen(*id));
                // SAFETY: `id` came from this set.
                assert_eq!(&*unsafe { set.state(*id) }, as_u32(s));
                let mut buf = Vec::new();
                let key = set.key(as_u32(s), &mut buf);
                let hash = set.hash(key, as_u32(s));
                assert_eq!(set.find_key(key, as_u32(s), hash), Some(*id));
            }
        };
        check(&mut w);
        assert_eq!(set.spill.lock().unwrap().len(), 2, "the two escapes are kept aside");
        // SAFETY: nothing else uses the set.
        unsafe { set.grow(1) };
        check(&mut w);
        let other = state(300, 0);
        let mut buf = Vec::new();
        let key = set.key(as_u32(&other), &mut buf);
        assert_eq!(set.find_key(key, as_u32(&other), set.hash(key, as_u32(&other))), None);
    }

    #[test]
    #[should_panic(expected = "has a writer already")]
    fn an_arena_has_one_writer() {
        let set = SeenSet::new(1, 4, 1);
        let _a = set.writer(0);
        let _b = set.writer(0);
    }
}
