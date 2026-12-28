//! Exact one-worker FIFO. Run complete parents into a block, then
//! retire the emissions in parent and action order. The ordinary BFS
//! stays parked until the block search has a complete result.
mod checks;
mod orbit;
use crate::{
    code::Compiled,
    hash,
    memory::{Budget, OUT_OF_MEMORY},
    packed_cpu::Request,
    report::{Outcome, Report},
    rt::{Error, Heap},
    search::{Keys, Search, block::checks::Checks},
    symmetry::SlotOrder,
    vm::Vm,
    word::Word,
};
use std::time::{Duration, Instant};

#[inline]
fn key_hash(key: &[u16]) -> u32 {
    let (groups, tail) = key.as_chunks::<4>();
    let seed = tail.iter().fold(0x8ebc_6af0_9c88_c6e3u64, |v, &x| v.rotate_left(16) ^ u64::from(x));
    hash::words64(seed, groups.len(), |i| {
        let [a, b, c, d] = groups[i];
        u64::from(a) | (u64::from(b) << 16) | (u64::from(c) << 32) | (u64::from(d) << 48)
    }) as u32
}
fn slots(c: &Compiled) -> Option<SlotOrder<'_>> {
    c.symmetry.as_ref()?.slot_order()
}
// Encode prefix and successor rows identically. Compute the key from
// codes only for a slot permutation. Other symmetries supply the key
// in the second half of the row, already computed by the ordinary engine.
fn encode(q: &mut Queue, order: Option<SlotOrder>, entry: &[Word], out: &mut [u16]) -> Result<u32> {
    for (slot, &w) in out.iter_mut().zip(entry) {
        *slot = q.alphabet.add(w)?;
    }
    if let Some(order) = order {
        let (actual, key) = out.split_at_mut(q.key_at);
        order.canonical(actual, key);
    }
    Ok(key_hash(&out[q.key_at..]))
}
const CHUNK: usize = 1 << 13;
const BLOCK: usize = 256;
const MAX_EMIT: usize = 4096;
const MAX_WIDTH: usize = 128;
const MAX_SUFFIX: usize = 8192;

enum Stop {
    Resume,
    Memory,
    Replay,
}

type Result<T> = std::result::Result<T, Stop>;

fn fault(e: Error) -> Stop {
    if e.message.contains(OUT_OF_MEMORY) { Stop::Memory } else { Stop::Resume }
}

fn checked(budget: &Budget, add: usize) -> Result<()> {
    budget.check(0).map_err(|_| Stop::Memory)?;
    budget.check(add as u64).map_err(|_| Stop::Resume)
}

fn space<T>(budget: &Budget, n: usize) -> Result<Vec<T>> {
    checked(budget, n.saturating_mul(size_of::<T>()))?;
    let mut v = vec![];
    v.try_reserve_exact(n).map_err(|_| Stop::Memory)?;
    Ok(v)
}

// Intern full, already-canonical words once per search. When enumerating
// many combinations of few values this fits four slots in one word.
struct Alphabet {
    codes: Vec<u16>,
    words: Vec<Word>,
}

impl Alphabet {
    fn new(budget: &Budget) -> Result<Self> {
        let mut codes = space(budget, 1 << 17)?;
        codes.resize(1 << 17, 0);
        let mut words = space(budget, 1 << 16)?;
        // Zero is reserved both for an empty bucket and the false
        // word. False always compares equal at the first empty bucket.
        words.push(Word::FALSE);
        Ok(Self { codes, words })
    }
    #[inline(always)]
    fn add(&mut self, w: Word) -> Result<u16> {
        let bits = w.raw();
        let mut i = ((bits ^ (bits >> 31)).wrapping_mul(0x9e3779b97f4a7c15) >> 47) as usize;
        loop {
            let code = self.codes[i];
            if self.words[code as usize] == w {
                return Ok(code);
            }
            if code == 0 {
                let idx = u16::try_from(self.words.len()).map_err(|_| Stop::Resume)?;
                self.words.push(w);
                self.codes[i] = idx;
                return Ok(idx);
            }
            i = (i + 1) & ((1 << 17) - 1);
        }
    }
    fn decode<'a>(&self, entry: &[u16], out: &'a mut [Word]) -> &'a [Word] {
        for (w, v) in out.iter_mut().zip(entry) {
            *w = self.words[*v as usize];
        }
        &out[..entry.len()]
    }
}

struct Chunk {
    words: Vec<u16>,
    parents: Vec<u32>,
}

// Discovery order is the queue index. No references into a chunk
// survive an insertion. Each hash-table slot holds a 32-bit filter
// and an index plus one; a hit always compares the complete key.
struct Queue<'a> {
    budget: &'a Budget,
    width: usize,
    key_at: usize,
    len: usize,
    alphabet: Alphabet,
    chunks: Vec<Chunk>,
    slots: Vec<u64>,
}

impl<'a> Queue<'a> {
    fn new(budget: &'a Budget, c: &Compiled) -> Result<Self> {
        Self::with_width(budget, c, c.entry_words())
    }
    fn with_width(budget: &'a Budget, c: &Compiled, width: usize) -> Result<Self> {
        if c.vars < 2 || width > MAX_WIDTH || (width != c.vars && width != 2 * c.vars) {
            return Err(Stop::Resume);
        }
        let mut slots = space(budget, 1 << 15)?;
        slots.resize(1 << 15, 0);
        Ok(Self {
            alphabet: Alphabet::new(budget)?,
            budget,
            width,
            key_at: width - c.vars,
            len: 0,
            chunks: vec![],
            slots,
        })
    }
    #[inline]
    fn entry(&self, id: usize) -> &[u16] {
        let at = (id % CHUNK) * self.width;
        &self.chunks[id / CHUNK].words[at..at + self.width]
    }
    #[inline]
    fn state<'o>(&self, id: usize, buf: &'o mut [Word]) -> &'o [Word] {
        self.alphabet.decode(&self.entry(id)[..self.width - self.key_at], buf)
    }
    fn parent(&self, id: usize) -> usize {
        self.chunks[id / CHUNK].parents[id % CHUNK] as usize
    }

    #[cold]
    fn grow(&mut self) -> Result<()> {
        let n = self.slots.len() * 2;
        if n > 1usize << 32 {
            return Err(Stop::Resume);
        }
        let mut slots = space(self.budget, n)?;
        slots.resize(n, 0);
        for &item in &self.slots {
            if item == 0 {
                continue;
            }
            let mut i = (item >> 32) as usize & (n - 1);
            while slots[i] != 0 {
                i = (i + 1) & (n - 1);
            }
            slots[i] = item;
        }
        self.slots = slots;
        self.budget.check(0).map_err(|_| Stop::Memory)
    }

    #[inline]
    fn insert(&mut self, entry: &[u16], hash: u32, parent: u32) -> Result<bool> {
        Ok(self.find(entry, hash, parent)?.1)
    }

    fn find(&mut self, entry: &[u16], hash: u32, parent: u32) -> Result<(usize, bool)> {
        let mask = self.slots.len() - 1;
        let mut i = hash as usize & mask;
        loop {
            let cell = self.slots[i];
            if cell == 0 {
                break;
            }
            if (cell >> 32) as u32 == hash {
                let index = (cell as u32 - 1) as usize;
                if self.entry(index)[self.key_at..] == entry[self.key_at..] {
                    return Ok((index, false));
                }
            }
            i = (i + 1) & mask;
        }
        if self.len >= u32::MAX as usize {
            return Err(Stop::Resume);
        }
        if self.len.is_multiple_of(CHUNK) {
            self.chunks.try_reserve(1).map_err(|_| Stop::Memory)?;
            self.chunks.push(Chunk {
                words: space(self.budget, CHUNK * self.width)?,
                parents: space(self.budget, CHUNK)?,
            });
        }
        let tail = &mut self.chunks[self.len / CHUNK];
        tail.parents.push(parent);
        tail.words.extend_from_slice(entry);
        self.len += 1;
        self.slots[i] = (u64::from(hash) << 32) | self.len as u64;
        if self.len * 5 >= self.slots.len() * 3 {
            self.grow()?;
        }
        Ok((self.len - 1, true))
    }

    #[inline]
    fn hint_key(&self, hash: u32) {
        let slot = self.slots[hash as usize & (self.slots.len() - 1)];
        if slot != 0 && (slot >> 32) as u32 == hash {
            let row = self.entry((slot as u32 - 1) as usize);
            // SAFETY: a live slot points to an entry with a nonempty key.
            unsafe {
                std::arch::x86_64::_mm_prefetch(
                    row[self.key_at..].as_ptr().cast(),
                    std::arch::x86_64::_MM_HINT_T0,
                );
            }
        }
    }
    #[inline]
    fn prefetch(&self, hash: u32) {
        let cell = &self.slots[hash as usize & (self.slots.len() - 1)];
        // SAFETY: the hint points into the live slot allocation.
        unsafe {
            std::arch::x86_64::_mm_prefetch(
                (cell as *const u64).cast(),
                std::arch::x86_64::_MM_HINT_T0,
            );
        }
    }
}

// Self loops need no probe, but advance count. Store the ordinal of
// every buffered emission so a later failure can truncate precisely.
struct Emitted {
    row: Vec<u16>,
    id: Vec<(u32, u32, usize)>,
    count: usize,
}

impl Emitted {
    fn new(q: &Queue) -> Result<Self> {
        Ok(Self {
            count: 0,
            row: space(q.budget, q.width * MAX_EMIT)?,
            id: space(q.budget, MAX_EMIT)?,
        })
    }
    fn clear(&mut self) {
        self.count = 0;
        self.row.clear();
        self.id.clear();
    }
    fn push(
        &mut self,
        q: &mut Queue,
        parent: u32,
        entry: &[Word],
        order: Option<SlotOrder>,
    ) -> Result<()> {
        let offset = self.row.len();
        self.row.resize(offset + q.width, 0);
        let hash = encode(q, order, entry, &mut self.row[offset..])?;
        q.prefetch(hash);
        self.id.push((parent, hash, self.count));
        Ok(())
    }
}

struct Done {
    report: Report,
    native: Duration,
    target: Option<(usize, bool)>,
}

fn execute<'s>(
    c: &Compiled,
    q: &mut Queue,
    heap: &mut Heap<'s>,
    walk: &mut Vm<'_, 's>,
    mut report: Report,
    started: Instant,
) -> Result<Done> {
    let mut keys = Keys::default();
    let order = slots(c);
    let mut checks = Checks::new(c, q.budget)?;
    let mut native = Duration::ZERO;
    let mut batch = Emitted::new(q)?;

    let mut src_buf = [Word::FALSE; MAX_WIDTH];
    let mut dst_buf = [Word::FALSE; MAX_WIDTH];
    let poll = q.budget.sampler();
    let mut start =
        report.distinct_by_depth.iter().rev().nth(1).copied().unwrap_or_default() as usize;
    while start < q.len {
        let end = q.len;
        if c.code.wants_native
            && c.code.native.get().is_none()
            && crate::search::native_due(&c.code, end - start, started)
        {
            let start = Instant::now();
            c.code.promote_native(heap.store).map_err(fault)?;
            native = start.elapsed();
        }
        let mut p = start;
        while p < end {
            poll().map_err(|_| Stop::Memory)?;
            batch.clear();
            let mut dead = None;
            let limit = (p + BLOCK).min(end);
            while p < limit && batch.count < BLOCK {
                let cur = q.state(p, &mut src_buf);
                let before = batch.count;
                let complete = walk
                    .run(heap, &c.next, cur, &mut |heap, succ, info| {
                        if info.overflow.is_some() || batch.count >= MAX_EMIT {
                            return Ok(false);
                        }
                        batch.count += 1;
                        if batch.count.is_multiple_of(BLOCK) {
                            poll().map_err(|_| Error::new(OUT_OF_MEMORY))?;
                        }
                        if succ == cur {
                            return Ok(true);
                        }
                        let entry = if q.key_at == 0 || order.is_some() {
                            succ
                        } else {
                            keys.entry(c, &mut checks.vm, heap, succ)?
                        };
                        Ok(batch.push(q, p as u32, entry, order).is_ok())
                    })
                    .map_err(fault)?;
                if !complete {
                    return Err(Stop::Resume);
                }
                if before == batch.count && c.deadlock {
                    dead = Some(p);
                    break;
                }
                p += 1;
            }
            for (index, (&(parent, hash, at), entry)) in
                batch.id.iter().zip(batch.row.chunks_exact(q.width)).enumerate()
            {
                if let Some((_, future, _)) = batch.id.get(index + 16) {
                    q.hint_key(*future);
                }

                if q.insert(entry, hash, parent)? {
                    let succ = q.alphabet.decode(&entry[..c.vars], &mut dst_buf);
                    let src = q.state(parent as usize, &mut src_buf);
                    if checks.fails(heap, succ, src, &entry[..c.vars]).map_err(fault)? {
                        report.generated =
                            report.generated.checked_add(at as u64).ok_or(Stop::Resume)?;
                        report.distinct = q.len as u64;
                        report.depth += 1;
                        return Ok(Done { report, native, target: Some((q.len - 1, false)) });
                    }
                }
            }
            report.generated =
                report.generated.checked_add(batch.count as u64).ok_or(Stop::Resume)?;
            if let Some(id) = dead {
                report.distinct = q.len as u64;
                report.depth += u32::from(q.len != end);
                return Ok(Done { report, native, target: Some((id, true)) });
            }
        }
        if end == q.len {
            break;
        }
        report.distinct = q.len as u64;
        report.depth += 1;
        report.distinct_by_depth.try_reserve(1).map_err(|_| Stop::Memory)?;
        report.distinct_by_depth.push(report.distinct);
        start = end;
    }
    Ok(Done { report, native, target: None })
}

impl Search<'_, '_> {
    fn block_inner(&mut self, req: &mut Request) -> Result<Report> {
        let begin = Instant::now();
        let shared = self.shared;
        let c = shared.compiled;
        let budget = &shared.budget;
        if self.distinct == 0
            || self.distinct > 8192
            || shared.record
            || shared.sleep.get().is_some()
            || !c.constraints.is_empty()
            || !c.step_constraints.is_empty()
            || !c.step_properties.is_empty()
            || c.terminal.is_some()
            || c.view.is_some()
            || !c.por_candidates.is_empty()
        {
            return Err(Stop::Resume);
        }
        if c.vars < 2 || shared.packer.as_ref().is_some_and(|p| p.packed_words * 4 <= c.vars) {
            return Err(Stop::Resume);
        }
        if !c.keyed() && c.vars <= MAX_WIDTH / 2 && shared.program.model.symmetry.is_empty() {
            let r = orbit::attempt(self, req);
            match r {
                Err(Stop::Resume) => {
                    budget.check(0).map_err(|_| Stop::Memory)?;
                }
                _ => return r,
            }
        }
        let mut keys = Keys::default();
        let order = slots(c);
        let mut checks = Vm::new(&c.code, c.vars);
        let mut q = Queue::new(budget, c)?;
        let mut buf = vec![];
        for &id in self.frontiers.iter().flat_map(|level| level.iter()) {
            // SAFETY: the IDs are from the parked ordinary BFS prefix.
            let state = unsafe { shared.read_state(id, &mut buf) };
            if q.len.is_multiple_of(BLOCK) {
                budget.check(0).map_err(|_| Stop::Memory)?;
            }
            let entry = if order.is_some() {
                state
            } else {
                keys.entry(c, &mut checks, &mut self.heap, state).map_err(fault)?
            };
            let mut encoded = [0u16; MAX_WIDTH];
            let row = &mut encoded[..q.width];
            let hash = encode(&mut q, order, entry, row)?;
            if !q.insert(row, hash, u32::MAX)? {
                return Err(Stop::Resume);
            }
        }
        if q.len != self.distinct {
            return Err(Stop::Resume);
        }
        let report = Report {
            outcome: Outcome::Ok,
            distinct: q.len as u64,
            generated: self.generated,
            depth: self.frontiers.len() as u32,
            distinct_by_depth: self.distinct_by_depth.clone(),
            elapsed: Duration::ZERO,
            unchecked: vec![],
            witnesses: vec![],
            search: None,
        };
        let transfer = begin.elapsed();
        drop((checks, keys));
        let mut done = execute(c, &mut q, &mut self.heap, &mut self.walk, report, self.started)?;
        req.block_result(c.vars, self.distinct, transfer, done.native, begin.elapsed());
        if let Some((mut id, deadlock)) = done.target {
            // Copy only the raw suffix, then release the visited set before
            // decoding the concrete trace in the ordinary engine.
            let levels = (done.report.depth as usize).saturating_sub(self.frontiers.len());
            if levels > MAX_SUFFIX {
                return Err(Stop::Replay);
            }
            let mut suffix = space(budget, levels * c.vars)?;
            while id >= self.distinct {
                if suffix.len() >= levels * c.vars {
                    return Err(Stop::Replay);
                }
                suffix.extend_from_slice(q.state(id, &mut [Word::FALSE; MAX_WIDTH]));
                let parent = q.parent(id);
                if parent >= id {
                    return Err(Stop::Replay);
                }
                id = parent;
            }

            let start =
                self.distinct_by_depth.iter().rev().nth(1).copied().unwrap_or_default() as usize;
            let anchor = id.checked_sub(start).ok_or(Stop::Replay)?;
            drop(q);
            let targets =
                suffix.rchunks_exact(c.vars).map(|row| Some(shared.fields(shared.store, row)));
            done.report.outcome =
                self.confirm_steps(anchor, deadlock, targets).ok_or(Stop::Replay)?;
            req.confirmed();
        }
        budget.check(0).map_err(|_| Stop::Memory)?;
        Ok(done.report)
    }

    pub(crate) fn block(&mut self, req: &mut Request) -> Option<Report> {
        let budget = &self.shared.budget;
        match self.block_inner(req) {
            Ok(r) => Some(r),
            Err(Stop::Memory) => Some(crate::packed_cpu::failure(OUT_OF_MEMORY.into())),
            Err(_) if budget.check(0).is_err() => {
                Some(crate::packed_cpu::failure(OUT_OF_MEMORY.into()))
            }
            Err(Stop::Resume) => {
                req.block_declined();
                None
            }
            Err(Stop::Replay) => {
                req.replay();
                None
            }
        }
    }
}
