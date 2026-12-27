//! Exact open addressing or direct membership by key. The queue is also the ordered list of occupied keys
//! used by a resize. Slots are never trace identities.
use crate::packed_cpu::native::{BLOCK, Kernel};
use crate::{
    Report,
    memory::{self, Budget, OUT_OF_MEMORY},
};
use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};

const INITIAL: usize = 1 << 16;
const OVERFLOW: &str = "packed CPU search exceeded a counter limit";

struct States {
    slots: Vec<u64>,
    bitmap_words: usize,
    direct: bool,
    queue: Vec<u64>,
}

impl States {
    #[inline(always)]
    fn index(&self, key: u64) -> usize {
        (key.wrapping_mul(0x9e3779b97f4a7c15) >> (64 - self.slots.len().trailing_zeros())) as usize
    }

    #[inline(always)]
    fn prefetch(&self, key: u64) {
        if self.direct {
            return;
        }
        let i = self.index(key);
        // SAFETY: the table has a nonzero power-of-two size. index takes exactly
        // log2(size) high bits, so the hinted address is inside its allocation.
        unsafe { _mm_prefetch(self.slots.as_ptr().add(i).cast(), _MM_HINT_T0) }
    }

    #[inline(always)]
    fn insert(&mut self, key: u64) -> bool {
        if self.direct {
            let word = &mut self.slots[(key >> 6) as usize];
            let mask = 1u64 << (key & 63);
            let fresh = *word & mask == 0;
            *word |= mask;
            return fresh;
        }
        let mut i = self.index(key);
        // Only the low 63 bits can be set. Compare full keys, reserving zero for empty.
        let stored = key + 1;
        loop {
            let slot = &mut self.slots[i];
            if *slot == stored {
                return false;
            }
            if *slot == 0 {
                *slot = stored;
                return true;
            }
            i = (i + 1) & (self.slots.len() - 1);
        }
    }

    fn reserve(&mut self, extra: usize, budget: &Budget) -> Result<(), &'static str> {
        let need = self.queue.len().checked_add(extra).ok_or(OUT_OF_MEMORY)?;
        if self.direct {
            // A batch may contain duplicates even when every key is
            // already present. No bit can enqueue a second state.
            let need = need.min(self.bitmap_words.saturating_mul(64));
            if need > self.queue.capacity() {
                let capacity = need.checked_next_power_of_two().ok_or(OUT_OF_MEMORY)?;
                budget.check(capacity.checked_mul(8).ok_or(OUT_OF_MEMORY)? as u64)?;
                self.queue
                    .try_reserve_exact(capacity - self.queue.len())
                    .map_err(|_| OUT_OF_MEMORY)?;
                budget.check(0)?;
            }
            return Ok(());
        }
        if need <= self.slots.len() / 2 {
            return Ok(());
        }
        // Fast growth for small tables, double once a jump would exceed
        // 384 MiB. Under pressure, try the smallest sufficient allocation.
        // Both the new queue and slots must fit while the old ones are live.
        let minimum = need
            .checked_mul(2)
            .and_then(usize::checked_next_power_of_two)
            .ok_or(OUT_OF_MEMORY)?
            .max(INITIAL);
        let preferred = self.slots.len().saturating_mul(8).min(1 << 25).max(minimum);
        let fits = |n: usize| budget.check(n.checked_mul(12).ok_or(OUT_OF_MEMORY)? as u64);
        let size = if preferred > minimum && fits(preferred).is_ok() {
            preferred
        } else {
            fits(minimum)?;
            minimum
        };
        // Switch only when a bit for every possible key fits in the hash
        // allocation we would make anyway. No density estimate or model hint.
        let direct = self.bitmap_words <= size;
        let words = if direct { self.bitmap_words } else { size };
        let mut next =
            Self { slots: Vec::new(), queue: Vec::new(), bitmap_words: self.bitmap_words, direct };
        next.slots.try_reserve_exact(words).map_err(|_| OUT_OF_MEMORY)?;
        next.slots.resize(words, 0);
        next.queue.try_reserve_exact(size / 2).map_err(|_| OUT_OF_MEMORY)?;
        for (i, &key) in self.queue.iter().enumerate() {
            if i.is_multiple_of(65536) {
                budget.check(0)?;
            }
            if let Some(&ahead) = self.queue.get(i + 32) {
                next.prefetch(ahead);
            }
            next.insert(key);
            next.queue.push(key);
        }
        *self = next;
        budget.check(0)
    }
}

pub(super) enum Finish {
    Complete,
    Replay,
    /// Index in the frozen frontier and packed steps after it.
    Path {
        anchor: usize,
        suffix: Vec<u64>,
        deadlock: bool,
    },
}

/// Recover first arrivals without parent pointers. For each earlier level
/// scan in queue order until the first edge to the path is found. Across
/// the entire path each expanded parent is visited at most once more.
fn recover(
    kernel: &Kernel,
    queue: &[u64],
    levels: &[u64],
    mut parent: usize,
    child: u64,
    scratch: &mut [u64],
    budget: &Budget,
) -> Result<Finish, &'static str> {
    let mut ends = [0; BLOCK];
    let mut suffix = vec![child];
    for i in (0..levels.len()).rev() {
        let start = levels[i] as usize;
        let end = levels.get(i + 1).map_or(queue.len(), |n| *n as usize);
        if !(start..end).contains(&parent) {
            return Ok(Finish::Replay);
        }
        if i == 0 {
            suffix.reverse();
            return Ok(Finish::Path { anchor: parent - start, suffix, deadlock: false });
        }
        let target = queue[parent];
        suffix.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        suffix.push(target);
        let from = levels[i - 1] as usize;
        let mut found = None;
        for (j, parents) in queue[from..start].chunks(BLOCK).enumerate() {
            if j.is_multiple_of(64) {
                budget.check(0)?;
            }
            let emitted = kernel
                .expand(parents, scratch, &mut ends)
                .ok_or("invalid packed emission count")?;
            if let Some(at) = emitted.iter().position(|k| *k == target) {
                let n = ends[..parents.len()].partition_point(|last| *last <= at);
                if n >= parents.len() {
                    return Ok(Finish::Replay);
                }
                found = Some(from + j * BLOCK + n);
                break;
            }
        }
        let Some(index) = found else {
            return Ok(Finish::Replay);
        };
        parent = index;
    }
    Ok(Finish::Replay)
}

/// Leave the ordinary prefix available for confirmation or full replay.
/// Drop all packed storage before returning to the ordinary engine.
pub(super) fn search(
    kernel: &Kernel,
    prefix: &[u64],
    program: &crate::packed::lower::PackedProgram,
    ordered_sets: bool,
    budget: &Budget,
    report: &mut Report,
) -> Result<Finish, &'static str> {
    let actions = program.actions.len();
    let deadlock = program.deadlock;
    let mut seen = States {
        slots: Vec::new(),
        queue: Vec::new(),
        bitmap_words: (1usize << program.layout.total_bits).div_ceil(64),
        direct: false,
    };
    seen.reserve(prefix.len(), budget)?;
    for &key in prefix {
        if !seen.insert(key) {
            return Err("the engine failed: duplicate packed prefix key");
        }
        seen.queue.push(key);
    }
    report.distinct = prefix.len() as u64;
    // The ordinary prefix includes the current, still unexpanded level.
    let mut at = report.distinct_by_depth.iter().rev().nth(1).copied().unwrap_or(0) as usize;
    let mut starts = vec![at as u64];
    let mut scratch = vec![0; BLOCK * actions];
    let mut ends = [0; BLOCK];
    let mut pending = Vec::with_capacity(BLOCK * actions);
    let mut next_poll = 0;
    while at < seen.queue.len() {
        let end = seen.queue.len();
        while at < end {
            if memory::is_oom_tripped() {
                return Err(OUT_OF_MEMORY);
            }
            if at >= next_poll {
                budget.check(0)?;
                next_poll = at + 4096;
            }
            let stop = (at + BLOCK).min(end);
            seen.reserve((stop - at) * actions, budget)?;
            let parents = &seen.queue[at..stop];
            let emitted = kernel
                .expand(parents, &mut scratch, &mut ends)
                .ok_or("invalid packed emission count")?;
            report.generated =
                report.generated.checked_add(emitted.len() as u64).ok_or(OVERFLOW)?;
            let mut first = 0;
            for (&parent, &last) in parents.iter().zip(&ends) {
                let children = emitted.get(first..last).ok_or("invalid packed emission range")?;
                first = last;
                if children.is_empty() && deadlock {
                    return Ok(Finish::Replay);
                }
                for &key in children {
                    if key != parent {
                        seen.prefetch(key);
                        pending.push(key);
                    }
                }
            }
            if first != emitted.len() {
                return Err("incomplete packed emission ranges");
            }
            for &key in &pending {
                if seen.insert(key) {
                    if !kernel.valid(key) {
                        if !ordered_sets {
                            return Ok(Finish::Replay);
                        }
                        // This is a new key, so its first emission in the block
                        // is also its first discovery. Include preceding stutters.
                        let Some(pos) = emitted.iter().position(|k| *k == key) else {
                            return Ok(Finish::Replay);
                        };
                        let index = ends[..stop - at].partition_point(|last| *last <= pos);
                        if index >= stop - at {
                            return Ok(Finish::Replay);
                        }
                        report.generated -= (emitted.len() - pos - 1) as u64;
                        report.distinct = seen.queue.len() as u64 + 1;
                        report.depth = report.depth.checked_add(1).ok_or(OVERFLOW)?;
                        return recover(
                            kernel,
                            &seen.queue,
                            &starts,
                            at + index,
                            key,
                            &mut scratch,
                            budget,
                        );
                    }
                    seen.queue.push(key);
                }
            }
            pending.clear();
            report.distinct = seen.queue.len() as u64;
            at = stop;
        }
        if at < seen.queue.len() {
            if ordered_sets {
                starts.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
                starts.push(at as u64);
            }
            report.distinct_by_depth.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            report.distinct_by_depth.push(seen.queue.len() as u64);
            report.depth = report.depth.checked_add(1).ok_or(OVERFLOW)?;
        }
    }
    budget.check(0)?;
    Ok(Finish::Complete)
}
