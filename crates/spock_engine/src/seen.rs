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
//! The table doesn't grow while workers insert. Between levels, or while every worker
//! waits, the search doubles it ([`SeenSet::grow`]); the arenas don't move.

use std::{
    cell::UnsafeCell,
    ptr::NonNull,
    sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::{
    hash,
    store::{NoMemory, REHASH_RUN, in_parallel, put_rehashed, try_zeroed_chunks, try_zeroed_slots},
};

/// States per arena chunk: fewer in wasm, where a chunk's memory is taken whole when it is
/// made (RFD0011).
const CHUNK: usize = if cfg!(target_family = "wasm") { 1 << 12 } else { 1 << 16 };
/// Chunks per arena: 2^16 chunks of 2^16 states is 2^32 states per worker, and in wasm 2^28.
const CHUNKS: usize = 1 << 16;
const INDEX_BITS: u32 = 40;
const WORKER_BITS: u32 = 8;
const TAG_SHIFT: u32 = INDEX_BITS + WORKER_BITS;

// On targets without a hint, skip even the speculative table lookup.
const PREFETCH: bool =
    cfg!(any(target_arch = "aarch64", all(target_arch = "x86_64", target_feature = "sse")));

#[inline(always)]
fn prefetch_read<T>(_address: *const T) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse"))]
    {
        use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
        // SAFETY: the target has SSE. The hint reads no value at the address.
        unsafe { _mm_prefetch::<_MM_HINT_T0>(_address.cast()) };
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: the hint reads no value at the address.
    unsafe {
        std::arch::asm!("prfm pldl1keep, [{0}]", in(reg) _address, options(nostack, preserves_flags, readonly));
    }
}

/// Fast inline equality on `&[u32]`, comparing 64-bit words when even-length and 8-aligned
/// to avoid libc `memcmp` PLT overhead on hot 8–64 word state comparisons.
#[inline(always)]
fn eq_u32(a: &[u32], b: &[u32]) -> bool {
    let len = a.len();
    if len != b.len() {
        return false;
    }
    if len & 1 == 0 && (a.as_ptr() as usize & 7) == 0 && (b.as_ptr() as usize & 7) == 0 {
        let n = len >> 1;
        let pa = a.as_ptr().cast::<u64>();
        let pb = b.as_ptr().cast::<u64>();
        // SAFETY: both slices have `2 * n` u32s and are 8-byte aligned.
        unsafe {
            for i in 0..n {
                if *pa.add(i) != *pb.add(i) {
                    return false;
                }
            }
        }
        return true;
    }
    a == b
}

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

/// The one writer of a worker's arena.
pub struct Writer<'s> {
    set: &'s SeenSet,
    worker: usize,
    len: usize,
    single_thread: bool,
    cur_chunk: usize,
    cur_base: *mut u32,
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
    #[inline]
    pub fn insert(&mut self, state: &[u32], hash: u64, mark: u64) -> Inserted {
        let set = self.set;
        debug_assert_eq!(state.len(), set.width);
        let (slots, mask) = set.table();
        let tag = (hash >> TAG_SHIFT) | 1;
        let mut i = hash as usize & mask;
        let mut copied = false;
        let mut probes = 0;
        if self.single_thread {
            let key_at = set.key_at;
            loop {
                let slot = slots[i].load(Ordering::Relaxed);
                if slot == 0 {
                    self.append(state, mark);
                    let id = StateId::new(self.worker, self.len);
                    // One writer can still have readers. A matching Acquire in
                    // find or prefetch_arena must see the new chunk and entry.
                    slots[i].store((tag << TAG_SHIFT) | id.0, Ordering::Release);
                    self.len += 1;
                    set.arenas[self.worker].published.store(self.len, Ordering::Relaxed);
                    return Inserted::New(id);
                }
                if slot >> TAG_SHIFT == tag {
                    let id = StateId(slot & ((1 << TAG_SHIFT) - 1));
                    let stored = set.published(id);
                    let same = if key_at == 0 {
                        eq_u32(stored, state)
                    } else {
                        eq_u32(&stored[key_at..], &state[key_at..])
                    };
                    if same {
                        return Inserted::Seen(id);
                    }
                }
                i = (i + 1) & mask;
                probes += 1;
                assert!(probes <= mask, "the seen set is full");
            }
        }
        loop {
            let mut slot = slots[i].load(Ordering::Acquire);
            if slot == 0 {
                if !copied {
                    self.append(state, mark);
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
                        set.arenas[self.worker].published.store(self.len, Ordering::Relaxed);
                        return Inserted::New(id);
                    }
                    Err(winner) => slot = winner,
                }
            }
            if slot >> TAG_SHIFT == tag {
                let id = StateId(slot & ((1 << TAG_SHIFT) - 1));
                if eq_u32(&set.published(id)[set.key_at..], &state[set.key_at..]) {
                    return Inserted::Seen(id);
                }
            }
            i = (i + 1) & mask;
            probes += 1;
            assert!(probes <= mask, "the seen set is full");
        }
    }

    /// Writes `state` and its mark where the next state goes, unpublished.
    fn append(&mut self, state: &[u32], mark: u64) {
        let set = self.set;
        let (chunk, offset) = (self.len / CHUNK, self.len % CHUNK);
        let base = if !self.cur_base.is_null() && self.cur_chunk == chunk {
            self.cur_base
        } else {
            let arena = &set.arenas[self.worker];
            let cell = &arena.chunks[chunk];
            let mut b = cell.load(Ordering::Acquire);
            if b.is_null() {
                // u64s, so every mark is 8-aligned: the stride is even.
                let words = vec![0u64; CHUNK * set.stride / 2].into_boxed_slice();
                b = Box::into_raw(words).cast::<u32>();
                cell.store(b, Ordering::Release);
                arena.made.store(chunk + 1, Ordering::Release);
            }
            self.cur_chunk = chunk;
            self.cur_base = b;
            b
        };
        // SAFETY: only this writer writes its arena, and nothing published names this entry
        // yet, so no one reads it.
        unsafe {
            let entry = base.add(offset * set.stride);
            let w = set.width;
            if w <= 64 && w & 1 == 0 && (state.as_ptr() as usize & 7) == 0 {
                let dst = entry.cast::<u64>();
                let src = state.as_ptr().cast::<u64>();
                for i in 0..(w >> 1) {
                    dst.add(i).write(*src.add(i));
                }
            } else {
                std::ptr::copy_nonoverlapping(state.as_ptr(), entry, w);
            }
            entry.add(set.mark_at).cast::<u64>().write(mark);
        }
    }
}

#[repr(align(128))]
struct Arena {
    chunks: Box<[AtomicPtr<u32>]>,
    claimed: AtomicBool,
    /// States this arena's writer published.
    published: AtomicUsize,
    /// Chunks this arena's writer allocated, in order (`0..made`).
    made: AtomicUsize,
}

/// Minimum table size in bytes to allocate directly via anonymous `mmap` on non-wasm Unix.
///
/// Smaller tables (e.g. unit tests) stay on the Rust heap; tables at or above 1 MiB (every
/// non-wasm check's initial 8 MiB table and every grown table) are mapped directly from the OS
/// and explicitly `munmap`ped on growth or drop so freed tables return to the OS immediately
/// instead of lingering in the allocator's large cache.
#[cfg(all(unix, not(target_family = "wasm")))]
const MMAP_MIN_BYTES: usize = 1 << 20;

/// Computes `(len, byte_size)` for a slot table of `2^log2` `AtomicU64`s, enforcing Rust's
/// `Layout::array` (`bytes <= isize::MAX`) precondition required by `slice::from_raw_parts`.
fn checked_table_layout(log2: u32) -> Option<(usize, usize)> {
    let len = 1usize.checked_shl(log2)?;
    let layout = std::alloc::Layout::array::<AtomicU64>(len).ok()?;
    Some((len, layout.size()))
}

/// Backing storage for the open-addressing slot table.
///
/// On non-wasm Unix, tables of at least [`MMAP_MIN_BYTES`] bytes are allocated with anonymous
/// `mmap` (`MAP_PRIVATE | MAP_ANON`) and released with `munmap` on `Drop`. Smaller tables and
/// non-Unix / `wasm` targets (RFD0011) use a standard boxed slice from [`try_zeroed_slots`].
struct SlotTable {
    ptr: NonNull<AtomicU64>,
    len: usize,
    /// Non-zero byte length when backed by an anonymous `mmap`; zero when backed by `Box`.
    #[cfg(all(unix, not(target_family = "wasm")))]
    mmap_bytes: usize,
}

// SAFETY: `SlotTable` uniquely owns its backing allocation (either a boxed slice or an
// anonymous `mmap` mapping) and only exposes `&[AtomicU64]`, where `AtomicU64: Send + Sync`.
unsafe impl Send for SlotTable {}
unsafe impl Sync for SlotTable {}

impl SlotTable {
    fn zeroed(log2: u32) -> Self {
        let _ = checked_table_layout(log2)
            .unwrap_or_else(|| panic!("seen-set table size overflow for log2={log2}"));
        Self::try_zeroed(log2).unwrap_or_else(|no| panic!("{no}"))
    }

    fn try_zeroed(log2: u32) -> Result<Self, NoMemory> {
        let Some((len, bytes)) = checked_table_layout(log2) else {
            return Err(NoMemory::slots(1usize.checked_shl(log2).unwrap_or(usize::MAX)));
        };
        #[cfg(all(unix, not(target_family = "wasm")))]
        if bytes >= MMAP_MIN_BYTES {
            return Self::try_mmap_zeroed(len, bytes);
        }
        let _ = (len, bytes);
        Self::try_heap_zeroed(log2)
    }

    fn try_heap_zeroed(log2: u32) -> Result<Self, NoMemory> {
        let boxed = try_zeroed_slots(log2)?;
        let len = boxed.len();
        let raw = Box::into_raw(boxed).cast::<AtomicU64>();
        // SAFETY: `Box::into_raw` on a non-empty boxed slice of `AtomicU64` is non-null and
        // aligned to `align_of::<AtomicU64>()`.
        let ptr = unsafe { NonNull::new_unchecked(raw) };
        Ok(SlotTable {
            ptr,
            len,
            #[cfg(all(unix, not(target_family = "wasm")))]
            mmap_bytes: 0,
        })
    }

    #[cfg(all(unix, not(target_family = "wasm")))]
    fn try_mmap_zeroed(len: usize, bytes: usize) -> Result<Self, NoMemory> {
        #[cfg(test)]
        if crate::store::tests::NO_MEMORY.get() == Some("slots") {
            return Err(NoMemory::slots(len));
        }
        // SAFETY: anonymous private mapping with `addr = null`, `fd = -1`, `offset = 0`, and
        // `bytes >= MMAP_MIN_BYTES > 0` (and `bytes <= isize::MAX` verified by
        // `checked_table_layout`). The kernel returns page-aligned zero-filled memory or
        // `MAP_FAILED`.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(NoMemory::slots(len));
        }
        let ptr = NonNull::new(raw.cast::<AtomicU64>())
            .expect("mmap returned null pointer for anonymous mapping");
        debug_assert_eq!(
            (ptr.as_ptr() as usize) % std::mem::align_of::<AtomicU64>(),
            0,
            "mmap must be aligned for AtomicU64"
        );
        Ok(SlotTable { ptr, len, mmap_bytes: bytes })
    }

    #[inline(always)]
    fn as_slice(&self) -> &[AtomicU64] {
        // SAFETY: `self.ptr` points to `self.len` initialized `AtomicU64`s (with byte length
        // `<= isize::MAX` verified at construction) valid for the lifetime of `self`.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    #[cfg(test)]
    fn is_mmap(&self) -> bool {
        #[cfg(all(unix, not(target_family = "wasm")))]
        {
            self.mmap_bytes > 0
        }
        #[cfg(not(all(unix, not(target_family = "wasm"))))]
        {
            false
        }
    }
}

impl Drop for SlotTable {
    fn drop(&mut self) {
        #[cfg(all(unix, not(target_family = "wasm")))]
        if self.mmap_bytes > 0 {
            // SAFETY: `self.ptr` and `self.mmap_bytes` came from `libc::mmap` in
            // `Self::mmap_zeroed`, and `self` uniquely owns the mapping.
            let rc =
                unsafe { libc::munmap(self.ptr.as_ptr().cast::<libc::c_void>(), self.mmap_bytes) };
            debug_assert_eq!(rc, 0, "munmap failed: {}", std::io::Error::last_os_error());
            #[cfg(test)]
            if rc == 0 {
                tests::UNMAPPED_BYTES.set(tests::UNMAPPED_BYTES.get() + self.mmap_bytes);
            }
            return;
        }
        // SAFETY: when not `mmap`-backed, `self.ptr` and `self.len` came from
        // `Box::into_raw(try_zeroed_slots(log2)?)` in `Self::try_heap_zeroed`.
        drop(unsafe {
            Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.ptr.as_ptr(), self.len))
        });
    }
}

pub struct SeenSet {
    width: usize,
    /// Where an entry's key starts: 0 when the key is the whole entry.
    key_at: usize,
    /// Words from one entry to the next: the state, padded to an even length, and its mark.
    stride: usize,
    mark_at: usize,
    slots: UnsafeCell<SlotTable>,
    mask: UnsafeCell<usize>,
    arenas: Box<[Arena]>,
    single_thread: AtomicBool,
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
                // Leave unneeded pointer pages untouched, as in the value store.
                chunks: try_zeroed_chunks(CHUNKS).unwrap_or_else(|no| panic!("{no}")),
                claimed: AtomicBool::new(false),
                published: AtomicUsize::new(0),
                made: AtomicUsize::new(0),
            })
            .collect();
        let mark_at = width.next_multiple_of(2);
        SeenSet {
            width,
            key_at,
            stride: mark_at + 2,
            mark_at,
            slots: UnsafeCell::new(SlotTable::zeroed(capacity_log2)),
            mask: UnsafeCell::new((1 << capacity_log2) - 1),
            arenas,
            single_thread: AtomicBool::new(workers == 1),
        }
    }

    pub(crate) fn set_single_threaded(&self, single: bool) {
        self.single_thread.store(single, Ordering::Release);
    }

    /// The writer of `worker`'s arena.
    ///
    /// # Panics
    ///
    /// If the arena has a writer already.
    pub fn writer(&self, worker: usize) -> Writer<'_> {
        let claimed = self.arenas[worker].claimed.swap(true, Ordering::AcqRel);
        assert!(!claimed, "worker {worker}'s arena has a writer already");
        Writer {
            set: self,
            worker,
            len: 0,
            single_thread: self.single_thread.load(Ordering::Acquire),
            cur_chunk: usize::MAX,
            cur_base: std::ptr::null_mut(),
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    fn table(&self) -> (&[AtomicU64], usize) {
        // SAFETY: only `grow` replaces the table, and nothing uses the set while it does.
        unsafe { ((*self.slots.get()).as_slice(), *self.mask.get()) }
    }

    /// Slots in the table.
    pub fn capacity(&self) -> usize {
        self.table().1 + 1
    }

    /// States stored.
    pub fn len(&self) -> usize {
        self.arenas.iter().map(|a| a.published.load(Ordering::Relaxed)).sum()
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
    pub fn find(&self, entry: &[u32], hash: u64) -> Option<StateId> {
        debug_assert_eq!(entry.len(), self.width);
        let (slots, mask) = self.table();
        let tag = (hash >> TAG_SHIFT) | 1;
        let mut i = hash as usize & mask;
        for _ in 0..=mask {
            let slot = slots[i].load(Ordering::Acquire);
            if slot == 0 {
                return None;
            }
            if slot >> TAG_SHIFT == tag {
                let id = StateId(slot & ((1 << TAG_SHIFT) - 1));
                if eq_u32(&self.published(id)[self.key_at..], &entry[self.key_at..]) {
                    return Some(id);
                }
            }
            i = (i + 1) & mask;
        }
        None
    }

    /// Loads the slot `hash` starts probing at into the cache, ahead of an insert.
    #[inline(always)]
    pub fn prefetch(&self, hash: u64) {
        if PREFETCH {
            let (slots, mask) = self.table();
            prefetch_read(&slots[hash as usize & mask]);
        }
    }

    /// Stage-2 prefetch: given that `slots[hash & mask]` was prefetched earlier, peeks the
    /// slot and prefetches the matching arena entry so comparing duplicate states overlaps
    /// DRAM latency across a batch. Without a prefetch instruction, skip the lookup too.
    #[inline(always)]
    pub fn prefetch_arena(&self, hash: u64) {
        if PREFETCH {
            let (slots, mask) = self.table();
            // As in find, acquire the published slot before following its arena pointer.
            let slot = slots[hash as usize & mask].load(Ordering::Acquire);
            if slot != 0 && slot >> TAG_SHIFT == ((hash >> TAG_SHIFT) | 1) {
                let id = StateId(slot & ((1 << TAG_SHIFT) - 1));
                let ptr = self.entry(id);
                prefetch_read(ptr);
                // Keep the existing 128-byte lookahead on Arm. On x86 the
                // second hint is 64 bytes in, only if that word exists.
                const AHEAD: usize = if cfg!(target_arch = "aarch64") { 32 } else { 16 };
                if self.width > AHEAD {
                    prefetch_read(ptr.wrapping_add(AHEAD));
                }
            }
        }
    }

    /// The state stored under `id`.
    ///
    /// # Safety
    ///
    /// `id` must have been returned by this set's `insert`: an id from another set may name
    /// words no one wrote.
    #[inline]
    pub unsafe fn get(&self, id: StateId) -> &[u32] {
        self.published(id)
    }

    #[inline]
    fn entry(&self, id: StateId) -> *mut u32 {
        let (chunk, offset) = (id.index() / CHUNK, id.index() % CHUNK);
        // SAFETY: `id` came from a published slot loaded with Acquire (or from this writer),
        // which happens-after the chunk's `Release` store.
        let base = self.arenas[id.worker()].chunks[chunk].load(Ordering::Relaxed);
        debug_assert!(!base.is_null());
        // SAFETY: a published id names an entry in an allocated chunk.
        unsafe { base.add(offset * self.stride) }
    }

    #[inline]
    fn published(&self, id: StateId) -> &[u32] {
        // SAFETY: the id came from a published slot, so its words were written before.
        unsafe { std::slice::from_raw_parts(self.entry(id), self.width) }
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
        // SAFETY: the entry is published, and the caller guarantees no one reads it now.
        unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), self.entry(id), state.len()) };
    }

    /// Doubles the table, rehashing every state on up to `threads` threads.
    ///
    /// # Safety
    ///
    /// No other thread may use the set until it returns.
    pub unsafe fn grow(&self, threads: usize) {
        // SAFETY: the caller guarantees no concurrent use.
        unsafe { self.try_grow(threads) }.unwrap_or_else(|no| panic!("{no}"));
    }

    /// Like [`Self::grow`], keeping the live table untouched if allocating
    /// its replacement fails.
    ///
    /// # Safety
    ///
    /// No other thread may use the set until it returns.
    pub unsafe fn try_grow(&self, threads: usize) -> Result<(), NoMemory> {
        let log2 = self.capacity().trailing_zeros() + 1;
        let slots = SlotTable::try_zeroed(log2)?;
        let slice = slots.as_slice();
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
            const PIPE: usize = 16;
            let mut buf = [(0u64, 0u64); PIPE];
            let mut idx = from;
            while idx < to {
                let n = (to - idx).min(PIPE);
                for (k, entry) in buf[..n].iter_mut().enumerate() {
                    let id = StateId::new(worker, idx + k);
                    let hash = hash::words(&self.published(id)[self.key_at..]);
                    let tag = (hash >> TAG_SHIFT) | 1;
                    *entry = (hash, (tag << TAG_SHIFT) | id.0);
                    #[cfg(all(target_arch = "x86_64", target_feature = "sse"))]
                    prefetch_read(slice.as_ptr().wrapping_add(hash as usize & mask));
                    #[cfg(target_arch = "aarch64")]
                    // SAFETY: write prefetch of destination slot in the new table.
                    unsafe {
                        let ptr = slice.as_ptr().add(hash as usize & mask);
                        std::arch::asm!("prfm pstl1keep, [{0}]", in(reg) ptr, options(nostack, preserves_flags, readonly));
                    }
                }
                for &(hash, raw) in &buf[..n] {
                    put_rehashed(slice, mask, hash, raw);
                }
                idx += n;
            }
        });
        // SAFETY: the caller guarantees no one else uses the set. Assigning drops the previous
        // `SlotTable`, which immediately `munmap`s large tables on Unix.
        unsafe {
            *self.slots.get() = slots;
            *self.mask.get() = mask;
        }
        Ok(())
    }
}

impl Drop for SeenSet {
    fn drop(&mut self) {
        for arena in &mut self.arenas {
            // Each worker allocates its chunks in order `0..made`. The cells from `made` on were
            // never written, and reading untouched zeroed pages brings half a MiB per arena into
            // resident memory on macOS for nothing.
            let made = *arena.made.get_mut();
            for cell in &mut arena.chunks[..made] {
                #[cfg(test)]
                tests::READ.set(tests::READ.get() + 1);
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::hash;

    thread_local! {
        /// How many cells of their chunk tables this thread's seen sets read as they drop.
        pub(super) static READ: Cell<usize> = const { Cell::new(0) };
        /// Total bytes returned to the OS via `munmap` by `SlotTable::drop` on this thread.
        #[cfg(all(unix, not(target_family = "wasm")))]
        pub(super) static UNMAPPED_BYTES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn a_dropped_seen_set_reads_only_the_chunks_it_made() {
        let set = SeenSet::new(3, 4, 2);
        let a = [1, 2, 3];
        set.writer(0).insert(&a, hash::words(&a), 0);
        READ.set(0);
        drop(set);
        assert_eq!(READ.get(), 1, "one chunk made, of {CHUNKS} in each of two arenas");
    }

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
    fn refused_rehash_keeps_the_original_table_and_marks() {
        use crate::store::tests::NO_MEMORY;

        let set = SeenSet::new(3, 4, 2);
        let a = [1, 2, 3];
        let hash = hash::words(&a);
        let Inserted::New(id) = set.writer(0).insert(&a, hash, 42) else { panic!() };
        NO_MEMORY.set(Some("slots"));
        // SAFETY: no other thread uses the set.
        let result = unsafe { set.try_grow(2) };
        NO_MEMORY.set(None);
        assert!(result.is_err());
        assert_eq!(set.capacity(), 16);
        let mut writer = set.writer(1);
        assert_eq!(writer.insert(&a, hash, 0), Inserted::Seen(id));
        assert_eq!(set.mark(id), 42);
        // SAFETY: no other thread uses the set.
        unsafe { set.try_grow(2) }.unwrap();
        assert_eq!(set.capacity(), 32);
        assert_eq!(writer.insert(&a, hash, 0), Inserted::Seen(id));
    }

    #[test]
    fn lookahead_preserves_keys_and_marks_across_growth() {
        for width in [16, 17, 33] {
            let set = SeenSet::keyed(width, width - 1, 4, 1);
            let mut w = set.writer(0);
            let mut state = vec![7; width];
            let hash = hash::words(&state[width - 1..]);
            set.prefetch(hash);
            set.prefetch_arena(hash); // empty slot
            let Inserted::New(id) = w.insert(&state, hash, 42) else { panic!() };
            set.prefetch_arena(hash ^ (1 << 63)); // same slot, different tag
            set.prefetch_arena(hash);
            // SAFETY: no other thread uses the set.
            unsafe { set.grow(1) };
            set.prefetch(hash);
            set.prefetch_arena(hash);
            state[0] = 9; // different representative, same key
            assert_eq!(w.insert(&state, hash, 0), Inserted::Seen(id));
            assert_eq!(set.mark(id), 42);
            assert_eq!(set.len(), 1);
        }
    }

    #[test]
    fn a_single_writer_can_publish_new_chunks_to_a_prefetch_reader() {
        let set = SeenSet::new(1, CHUNK.trailing_zeros() + 2, 1);
        // Use the index as the hash so each entry occupies its first slot.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut w = set.writer(0);
                for i in 0..=CHUNK {
                    w.insert(&[i as u32], i as u64, 0);
                }
            });
            for i in 0..=CHUNK {
                set.prefetch(i as u64);
                set.prefetch_arena(i as u64);
                if let Some(id) = set.find(&[i as u32], i as u64) {
                    assert_eq!(id.index(), i);
                }
            }
        });
        set.prefetch_arena(CHUNK as u64);
        assert_eq!(set.find(&[CHUNK as u32], CHUNK as u64), Some(StateId::new(0, CHUNK)));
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
    #[should_panic(expected = "has a writer already")]
    fn an_arena_has_one_writer() {
        let set = SeenSet::new(1, 4, 1);
        let _a = set.writer(0);
        let _b = set.writer(0);
    }

    #[test]
    fn slot_table_heap_fallback_is_aligned_zeroed_and_drops_cleanly() {
        let table = SlotTable::try_heap_zeroed(10).unwrap();
        assert!(!table.is_mmap());
        let slice = table.as_slice();
        assert_eq!(slice.len(), 1 << 10);
        assert_eq!((slice.as_ptr() as usize) % std::mem::align_of::<AtomicU64>(), 0);
        assert!(slice.iter().all(|s| s.load(Ordering::Relaxed) == 0));
        slice[0].store(42, Ordering::Relaxed);
        slice[1023].store(99, Ordering::Relaxed);
        assert_eq!(slice[0].load(Ordering::Relaxed), 42);
        assert_eq!(slice[1023].load(Ordering::Relaxed), 99);
        drop(table);
    }

    #[test]
    fn slot_table_layout_rejects_oversized_log2_without_allocating() {
        // `AtomicU64` is 8 bytes (2^3). For `log2 = usize::BITS - 4`, `bytes = 2^(BITS - 1)`
        // which exceeds `isize::MAX` (e.g. `log2 = 28` on 32-bit, `log2 = 60` on 64-bit).
        let over_isize = usize::BITS - 4;
        assert_eq!(checked_table_layout(over_isize), None);
        assert_eq!(checked_table_layout(usize::BITS - 1), None);
        assert_eq!(checked_table_layout(usize::BITS), None);
        // One step below (`bytes = 2^(BITS - 2) <= isize::MAX`) is representable in `Layout`.
        let max_valid = usize::BITS - 5;
        assert_eq!(
            checked_table_layout(max_valid),
            Some((1usize << max_valid, (1usize << max_valid) * std::mem::size_of::<AtomicU64>()))
        );
    }

    #[test]
    #[should_panic(expected = "seen-set table size overflow")]
    fn slot_table_zeroed_panics_before_allocating_when_exceeding_isize_max() {
        let _ = SlotTable::zeroed(usize::BITS - 4);
    }

    #[cfg(all(unix, not(target_family = "wasm")))]
    #[test]
    fn slot_table_uses_mmap_at_threshold_and_unmaps_on_grow_and_drop() {
        // 2^16 * 8 = 512 KiB (below 1 MiB threshold -> heap).
        let set = SeenSet::new(2, 16, 1);
        // SAFETY: no other thread uses `set`.
        assert!(!unsafe { &*set.slots.get() }.is_mmap());
        let mut w = set.writer(0);
        let ids: Vec<_> = (0..128u32)
            .map(|i| {
                let s = [i, !i];
                let Inserted::New(id) = w.insert(&s, hash::words(&s), u64::from(i)) else {
                    panic!()
                };
                id
            })
            .collect();

        UNMAPPED_BYTES.set(0);
        // Grow across threshold: 512 KiB (heap) -> 1 MiB (mmap). Old table was heap, so 0 unmapped.
        // SAFETY: no other thread uses `set`.
        unsafe { set.grow(1) };
        assert_eq!(UNMAPPED_BYTES.get(), 0);
        // SAFETY: no other thread uses `set`.
        let table_1m = unsafe { &*set.slots.get() };
        assert!(table_1m.is_mmap());
        assert_eq!(table_1m.as_slice().len(), 1 << 17);
        assert_eq!((table_1m.as_slice().as_ptr() as usize) % std::mem::align_of::<AtomicU64>(), 0);

        // Grow mmap -> mmap: 1 MiB -> 2 MiB; old 1 MiB table must be unmapped immediately.
        // SAFETY: no other thread uses `set`.
        unsafe { set.grow(2) };
        assert_eq!(UNMAPPED_BYTES.get(), 1 << 20);
        // SAFETY: no other thread uses `set`.
        let table_2m = unsafe { &*set.slots.get() };
        assert!(table_2m.is_mmap());
        assert_eq!(table_2m.as_slice().len(), 1 << 18);

        // All states and marks remain intact across heap -> mmap -> mmap growth.
        for (i, id) in ids.iter().enumerate() {
            let s = [i as u32, !(i as u32)];
            assert_eq!(w.insert(&s, hash::words(&s), 0), Inserted::Seen(*id));
            assert_eq!(set.mark(*id), i as u64);
        }

        // Dropping `set` unmaps the current 2 MiB table.
        drop(set);
        assert_eq!(UNMAPPED_BYTES.get(), (1 << 20) + (2 << 20));
    }
}
