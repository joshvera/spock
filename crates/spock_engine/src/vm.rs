//! Runs compiled code (RFD0004): the machine code Cranelift makes of it ([`native`]), or
//! the VM's loop ([`Vm::exec`]), where no code may be made at run time (RFD0011).
//!
//! An instruction means the same on both because both do it with the same functions: the
//! loop calls them, and machine code calls them through its helpers. What machine code does
//! inline, such as moves, jumps and loops, the loop does in a line, and machine code's fast
//! paths must agree with the functions they skip. `tests/backends.rs` compares the backends
//! on the models in `specs/`, and `redteam/engine/backend_diff.py` on every one in full.

#[cfg(not(target_family = "wasm"))]
mod native;

#[cfg(not(target_family = "wasm"))]
pub(crate) use native::Native;

use crate::{
    code::*,
    layout::Domain,
    rt::{Arith, Error, ErrorKind, Heap, MAX_ELEMENTS, Result, SetOp},
    split::{Enter, Splitter},
    word::Word,
};

/// Machine code, which wasm can't make: there the loop runs everything.
#[cfg(target_family = "wasm")]
pub(crate) enum Native {}

#[cfg(target_family = "wasm")]
impl Native {
    fn run<'c, 's>(
        &self,
        _: &mut Vm<'c, 's>,
        _: &mut Heap<'s>,
        _: usize,
        _: &[Word],
        _: Sink<'_, 's>,
        _: usize,
    ) -> Result<bool> {
        match *self {}
    }
}

/// The map fields of a state that hold a key outside their slots, each held whole. The
/// state is outside its types then (`crate::layout`).
struct Overflow {
    fields: Vec<Option<Word>>,
    /// Whether any field may be held whole: false on the fast path.
    any: bool,
}

impl Overflow {
    fn new(fields: usize) -> Overflow {
        Overflow { fields: vec![None; fields], any: false }
    }

    #[inline]
    fn get(&self, field: u32) -> Option<Word> {
        if self.any { self.fields[field as usize] } else { None }
    }

    fn set(&mut self, field: u32, map: Option<Word>) {
        if map.is_some() || self.any {
            self.fields[field as usize] = map;
            self.any |= map.is_some();
        }
    }

    #[inline]
    fn clear(&mut self) {
        if self.any {
            self.fields.fill(None);
            self.any = false;
        }
    }

    /// The fields held whole, if any are.
    fn fields(&self) -> Option<&[Option<Word>]> {
        (self.any && self.fields.iter().any(Option::is_some)).then_some(&self.fields[..])
    }
}

/// Where the VM hands each state it emits, with what made it. It returns whether to go on.
pub(crate) type Sink<'a, 's> =
    &'a mut dyn FnMut(&mut Heap<'s>, &[Word], Emitted<'_>) -> Result<bool>;

/// What made an emitted state.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Emitted<'o> {
    /// Where it was emitted: `code.sites[site]`.
    pub site: u32,
    /// Its position among `init`'s states, when `init` is split among workers; 0 otherwise.
    pub pos: u64,
    /// For a state outside its types, whose map field holds a key its slots don't: each
    /// field's whole map, for the fields that do.
    pub overflow: Option<&'o [Option<Word>]>,
    /// The registers, which hold the arguments of the action that emitted it
    /// (`code.sites[site].args`).
    pub regs: &'o [Word],
    /// The steps before it that the model's `log` action set aside, in order: the states a
    /// chained line goes through (RFD0008 slice 2, phase B). Empty everywhere else.
    pub notes: &'o [Noted],
    /// The bits of the action instances up to the one that emitted it, in an unrolled `next`
    /// ([`Vm::gates`]).
    pub gates: u64,
}

/// A state the model's `log` action set aside as one of a line's steps (`Inst::Note`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Noted {
    /// Where: `code.sites[site]`, the call that made it.
    pub site: u32,
    /// The state's slots.
    pub slots: Box<[Word]>,
    /// The words of the call's arguments, as the trace takes them: an argument that is a
    /// state is `Word::ABSENT`.
    pub args: Box<[Word]>,
}

/// How deep recursive calls may go before it is an error (RFD0001).
pub(crate) const MAX_DEPTH: usize = 100_000;

/// A loop's place in what it goes over: a store entry's words, or small integers from `lo`.
/// Machine code steps through it at these offsets ([`native`]).
#[repr(C)]
struct Iter<'s> {
    pos: u64,
    n: u64,
    /// Three modes encoded in the pointer word (so `(words as isize) > 0` is a single-branch
    /// fast path for heap slices on 64-bit user space):
    /// - `> 0` (aligned pointer): store slice `&'s [Word]` of length `n`
    /// - `== 0` (`null`): small-integer range `lo..lo+n`
    /// - `< 0` (sign bit set): unboxed small bitset (`pos` = remaining mask, `n` = 0,
    ///   `lo` = elem_base, `(words as usize) & 0xFF` = original cardinality)
    words: *const Word,
    /// First small integer (range mode) or element base word (bitset mode).
    lo: i64,
    _words: std::marker::PhantomData<&'s [Word]>,
}

// SAFETY: `words` is null, an integer sentinel with low bit 1, or points to an immutable
// `&'s [Word]` slice (`Word: Sync`), just like `&'s [Word]` itself.
unsafe impl Send for Iter<'_> {}

impl<'s> Iter<'s> {
    fn empty() -> Self {
        Iter::range(0, 0)
    }

    fn slice(words: &'s [Word]) -> Self {
        let _words = std::marker::PhantomData;
        Iter { pos: 0, n: words.len() as u64, words: words.as_ptr(), lo: 0, _words }
    }

    /// Unboxed small bitset iterator (`SmallIntSet` / `SmallAtomSet` / `SmallCtorSet`).
    fn bitset(mask: u64, elem_base: u64) -> Self {
        let _words = std::marker::PhantomData;
        let sentinel = (1usize << (usize::BITS - 1)) | (mask.count_ones() as usize);
        Iter {
            pos: mask,
            n: 0,
            words: std::ptr::without_provenance(sentinel),
            lo: elem_base as i64,
            _words,
        }
    }

    /// Starts an iterator over any collection word (unboxed small set or store slice).
    #[inline]
    fn from_collection(store: &'s crate::store::Store, w: Word) -> Self {
        if let Some((mask, base, _)) = w.small_set_parts() {
            Iter::bitset(mask, base)
        } else {
            Iter::slice(store.words(w))
        }
    }

    /// The `n` small integers from `lo`, every one of which is small.
    fn range(lo: i64, n: usize) -> Self {
        let _words = std::marker::PhantomData;
        Iter { pos: 0, n: n as u64, words: std::ptr::null(), lo, _words }
    }

    /// Total element count of the iterator (stable across iterations for `Split`).
    #[inline]
    fn total_len(&self) -> usize {
        let bits = self.words as isize;
        if bits < 0 { (bits as usize) & 0xFF } else { self.n as usize }
    }

    /// The next word, as machine code's `IterNext` steps: a store entry's next word,
    /// an unboxed bitset's next set bit, or the next small integer.
    #[inline]
    fn next(&mut self) -> Option<Word> {
        if self.pos == self.n {
            return None;
        }
        let bits = self.words as isize;
        if bits > 0 {
            let i = self.pos;
            self.pos += 1;
            // SAFETY: `words` holds `n` words of a store entry, which lives as long as `'s`.
            return Some(unsafe { *self.words.add(i as usize) });
        }
        if bits < 0 {
            let mask = self.pos;
            let idx = mask.trailing_zeros() as u64;
            self.pos = mask & (mask - 1);
            return Some(Word::from_bits((self.lo as u64) | idx));
        }
        let i = self.pos;
        self.pos += 1;
        Some(Word::small(self.lo + i as i64).expect("a small integer"))
    }
}

/// A call: where to return, and, for a call to a function already running, the starting
/// offsets into the VM's flat saved stacks (`saved_regs`, `saved_iters`, `saved_builders`).
struct Frame {
    func: u32,
    ret: usize,
    dst: Reg,
    saved: Option<(usize, usize, usize)>,
}

/// The words a `BuildStart` to `BuildFinish` collects. Machine code pushes a word itself
/// while there is room, at these fields' offsets: the words are `buf`'s, whose first `len`
/// are written, and whose own length stays 0 but while [`Builder::with_words`] runs. `cap`
/// is `buf`'s capacity, or less for a builder that may hold no more words
/// ([`Vm::build_room`]).
#[repr(C)]
pub(crate) struct Builder {
    ptr: *mut Word,
    len: usize,
    cap: usize,
    buf: Vec<Word>,
}

// SAFETY: `ptr` points into `buf`, which the builder owns.
unsafe impl Send for Builder {}

impl Default for Builder {
    fn default() -> Self {
        let mut buf = Vec::new();
        Builder { ptr: buf.as_mut_ptr(), len: 0, cap: buf.capacity(), buf }
    }
}

impl Builder {
    /// Forgets the words pushed, as machine code's `BuildStart` does.
    fn clear(&mut self) {
        self.len = 0;
    }

    /// Whether the next word needs room made for it first.
    #[inline]
    fn full(&self) -> bool {
        self.len == self.cap
    }

    /// Puts `w` after the words pushed. The builder isn't full.
    #[inline]
    fn put(&mut self, w: Word) {
        debug_assert!(self.len < self.cap);
        // SAFETY: `len` is below `cap`, which is at most `buf`'s capacity.
        unsafe { self.ptr.add(self.len).write(w) };
        self.len += 1;
    }

    /// Makes room for more words, up to `max` in all. The builder holds fewer.
    fn grow(&mut self, max: usize) {
        let more = self.len.max(8).min(max - self.len);
        self.with_words(|words| words.reserve(more));
        self.cap = self.cap.min(max);
    }

    /// The words pushed.
    fn words(&self) -> &[Word] {
        // SAFETY: the first `len` words of `buf` are written.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// Runs `f` on the words pushed, as a vector it may change.
    fn with_words<R>(&mut self, f: impl FnOnce(&mut Vec<Word>) -> R) -> R {
        // SAFETY: the first `len` words of `buf` are written, and words need no drop.
        unsafe { self.buf.set_len(self.len) };
        let r = f(&mut self.buf);
        self.len = self.buf.len();
        self.ptr = self.buf.as_mut_ptr();
        self.cap = self.buf.capacity();
        // SAFETY: as above.
        unsafe { self.buf.set_len(0) };
        r
    }
}

pub(crate) struct Vm<'c, 's> {
    code: &'c Code,
    pub regs: Vec<Word>,
    iters: Vec<Iter<'s>>,
    /// How many times each loop has started: a value cached in a loop's iterations is good
    /// until it starts again.
    epochs: Vec<u64>,
    builders: Vec<Builder>,
    stack: Vec<u32>,
    frames: Vec<Frame>,
    /// Reusable flat stacks for recursive `CallFn` frame saves (zero per-call heap allocs).
    saved_regs: Vec<Word>,
    saved_iters: Vec<Iter<'s>>,
    saved_builders: Vec<Builder>,
    /// Pool of pre-allocated builders recycled across recursive `CallFn` frames (zero malloc/free).
    free_builders: Vec<Builder>,
    /// How many of the frames are calls to each function.
    running: Vec<u32>,
    args: Vec<Word>,
    /// The state being built, or the next state of a step being checked.
    pub next: Vec<Word>,
    /// The map fields of the next state that hold a key outside their slots.
    next_overflow: Overflow,
    /// The same for the current state, when checking a state outside its types.
    cur_overflow: Overflow,
    /// When running `init` on several workers: which of its units are this worker's.
    pub split: Option<Splitter<'c>>,
    /// The states the model's `log` action has set aside so far (`Inst::Note`).
    notes: Vec<Noted>,
    /// Loop iterations this machine may still start, counted when a loop starts: unbounded
    /// but for a run at compile time ([`Vm::budgeted`]).
    fuel: u64,
    /// The `Try` regions the code is in, innermost last.
    tries: Vec<Try>,
    /// How many of `tries` are a run's that this run is inside: this run catches none of them.
    try_base: usize,
    /// Optional loop/call budget for bounded compile-time constant folding (`usize::MAX` = unlimited).
    step_budget: usize,
    /// The action instances `Inst::SleepGate` skips, as bits.
    pub sleep: u64,
    /// The bits of the instances up to the last whose gate the run reached, skipped or not: none
    /// before the first gate, and in code without gates.
    pub gates: u64,
}

/// A `Try` region the code is in: where an undefined error in it goes on, and how deep the
/// subroutine stack and the calls were when it began.
struct Try {
    handler: usize,
    site: u32,
    stack: usize,
    frames: usize,
}

impl<'c, 's> Vm<'c, 's> {
    /// A machine for `code`, over states of `vars` words.
    pub fn new(code: &'c Code, vars: usize) -> Self {
        let mut regs = vec![Word::FALSE; code.regs as usize];
        for (reg, w) in &code.consts {
            regs[*reg as usize] = *w;
        }
        Vm {
            code,
            regs,
            iters: (0..code.iters).map(|_| Iter::empty()).collect(),
            epochs: vec![0; code.iters as usize],
            builders: (0..code.builders).map(|_| Builder::default()).collect(),
            stack: Vec::with_capacity(64),
            frames: Vec::new(),
            saved_regs: Vec::new(),
            saved_iters: Vec::new(),
            saved_builders: Vec::new(),
            free_builders: Vec::new(),
            running: vec![0; code.functions.len()],
            args: Vec::new(),
            next: vec![Word::FALSE; vars],
            next_overflow: Overflow::new(code.layout.fields.len()),
            cur_overflow: Overflow::new(code.layout.fields.len()),
            split: None,
            notes: Vec::new(),
            fuel: u64::MAX,
            tries: Vec::new(),
            try_base: 0,
            step_budget: usize::MAX,
            sleep: 0,
            gates: 0,
        }
    }

    /// Spends the fuel of a loop of `n` iterations starting.
    #[inline]
    fn spend(&mut self, n: usize) -> Result<()> {
        match self.fuel.checked_sub(n as u64) {
            Some(left) => {
                self.fuel = left;
                Ok(())
            }
            None => Err(Error::limit("a run past its budget of loop iterations")),
        }
    }

    /// Runs `entry` on the VM loop with a step budget (for bounded compile-time folding).
    pub fn run_bounded(
        &mut self,
        heap: &mut Heap<'s>,
        entry: &Entry,
        budget: usize,
    ) -> Result<bool> {
        let prev = self.step_budget;
        self.step_budget = budget;
        let base = self.stack.len();
        let pc = self.code.pos(entry.at);
        let r = self.exec(heap, pc, &[], &mut |_, _, _| Ok(true), base);
        self.stack.truncate(base);
        for frame in self.frames.drain(..) {
            self.running[frame.func as usize] -= 1;
        }
        self.saved_regs.clear();
        self.saved_iters.clear();
        self.saved_builders.clear();
        self.step_budget = prev;
        r
    }

    /// Runs the code at `entry` in the current state `cur`. Returns `false` if `emit` stopped
    /// it.
    pub fn run(
        &mut self,
        heap: &mut Heap<'s>,
        entry: &Entry,
        cur: &[Word],
        emit: Sink<'_, 's>,
    ) -> Result<bool> {
        let base = self.stack.len();
        let outer = std::mem::replace(&mut self.try_base, self.tries.len());
        let code = self.code;
        self.gates = 0;
        let pc = code.pos(entry.at);
        let r = match code.native.get() {
            Some(native) => native.run(self, heap, pc, cur, emit, base),
            None => self.exec(heap, pc, cur, emit, base),
        };
        self.tries.truncate(self.try_base);
        self.try_base = outer;
        self.stack.truncate(base);
        for frame in self.frames.drain(..) {
            self.running[frame.func as usize] -= 1;
        }
        self.saved_regs.clear();
        self.saved_iters.clear();
        self.saved_builders.clear();
        r
    }

    /// [`Vm::run`] of `param`'s code with `args` in its parameters' registers.
    pub fn run_with(
        &mut self,
        heap: &mut Heap<'s>,
        param: &Param,
        args: &[Word],
        cur: &[Word],
        emit: Sink<'_, 's>,
    ) -> Result<bool> {
        for (reg, arg) in param.params.iter().zip(args) {
            self.regs[*reg as usize] = *arg;
        }
        self.notes.clear();
        self.run(heap, &param.entry, cur, emit)
    }

    /// Calls function `func` with the arguments at `args`, to return to `ret` with the result
    /// in `dst`, and returns where its body starts. Only a function's own body uses its
    /// registers, loops and builders, so they are kept for its return only when the function
    /// is already running: a recursive call.
    pub(crate) fn enter(&mut self, func: u32, args: u32, dst: Reg, ret: usize) -> usize {
        let code = self.code;
        let f = &code.functions[func as usize];
        let nparams = f.params.len();
        let mut stack_args = [Word::FALSE; 8];
        if nparams <= 8 {
            for (i, dst_a) in stack_args[..nparams].iter_mut().enumerate() {
                *dst_a = self.regs[code.args[args as usize + i] as usize];
            }
        } else {
            self.args.clear();
            for i in 0..nparams {
                self.args.push(self.regs[code.args[args as usize + i] as usize]);
            }
        }
        let saved = (self.running[func as usize] > 0).then(|| {
            let (r, i, b) = (f.regs, f.iters, f.builders);
            let rs = self.saved_regs.len();
            let is = self.saved_iters.len();
            let bs = self.saved_builders.len();
            self.saved_regs.extend_from_slice(&self.regs[r.0 as usize..r.1 as usize]);
            for k in i.0..i.1 {
                self.saved_iters
                    .push(std::mem::replace(&mut self.iters[k as usize], Iter::empty()));
            }
            for k in b.0..b.1 {
                let mut fresh = self.free_builders.pop().unwrap_or_default();
                fresh.len = 0;
                fresh.cap = fresh.buf.capacity();
                self.saved_builders.push(std::mem::replace(&mut self.builders[k as usize], fresh));
            }
            (rs, is, bs)
        });
        self.running[func as usize] += 1;
        self.frames.push(Frame { func, ret, dst, saved });
        if nparams <= 8 {
            for (p, &v) in f.params.iter().zip(&stack_args[..nparams]) {
                self.regs[*p as usize] = v;
            }
        } else {
            for (p, &v) in f.params.iter().zip(&self.args) {
                self.regs[*p as usize] = v;
            }
        }
        code.pos(f.at)
    }

    /// `CallFn`: [`Vm::enter`], unless the calls already go [`MAX_DEPTH`] deep.
    fn call_fn(&mut self, func: u32, args: u32, dst: Reg, ret: usize) -> Result<usize> {
        if self.frames.len() >= MAX_DEPTH {
            return Err(Error::limit(format!("a recursion deeper than {MAX_DEPTH} calls")));
        }
        Ok(self.enter(func, args, dst, ret))
    }

    /// `Ret`: where to return to, or `None` when the run returns, its subroutine stack back
    /// at `base`.
    fn ret(&mut self, base: usize) -> Option<u32> {
        if self.stack.len() == base {
            return None;
        }
        Some(self.stack.pop().expect("a return address"))
    }

    /// `Fail`: the instruction's error.
    fn fail(&self, message: u32) -> Error {
        match &self.code.messages[message as usize] {
            crate::code::Failure::Message(text, kind) => {
                Error { kind: *kind, ..Error::new(text.clone()) }
            }
            crate::code::Failure::Contract { name, post, values } => {
                let clause = if *post { "ensures" } else { "requires" };
                let mut err = Error::new(format!("{clause} clause of {name} failed"));
                err.contract = Some(Box::new(crate::rt::ContractFault {
                    name: name.clone(),
                    post: *post,
                    values: values.iter().map(|&(reg, ty)| (self.regs[reg as usize], ty)).collect(),
                }));
                err
            }
        }
    }

    /// `Fresh`: the next state holds no map field whole.
    fn fresh(&mut self) {
        self.next_overflow.clear();
    }

    /// `Split`: whether this worker runs the iteration of loop `it` that starts, when `init`
    /// is split among workers; it runs every one otherwise.
    fn split(&mut self, it: u32, nested: bool) -> Enter {
        let n = self.iters[it as usize].total_len();
        match &mut self.split {
            Some(split) => split.enter(n, nested),
            None => Enter::Run,
        }
    }

    /// `Unsplit`: the iteration `Split` entered is done.
    fn unsplit(&mut self) {
        if let Some(split) = &mut self.split {
            split.leave();
        }
    }

    /// `Emit`, once the slots of its mask are copied: hands the next state to `emit`.
    /// Returns `false` if the sink or the split stopped the run.
    fn emit(&mut self, heap: &mut Heap<'s>, site: u32, emit: Sink<'_, 's>) -> Result<bool> {
        let mut pos = 0;
        if let Some(split) = &mut self.split {
            match split.emit() {
                Ok(p) => pos = p,
                Err(Enter::Skip) => return Ok(true),
                Err(_) => return Ok(false),
            }
        }
        let overflow = self.next_overflow.fields();
        emit(
            heap,
            &self.next,
            Emitted {
                site,
                pos,
                overflow,
                regs: &self.regs,
                notes: &self.notes,
                gates: self.gates,
            },
        )
    }

    /// `Note`: sets the state being built aside, as made by `code.sites[site]`.
    pub(crate) fn note(&mut self, site: u32) {
        let args = self.code.sites[site as usize].args.iter().map(|arg| match arg {
            Arg::Reg(reg) => self.regs[*reg as usize],
            Arg::Cur | Arg::Next => Word::ABSENT,
        });
        let args = args.collect();
        self.notes.push(Noted { site, slots: Box::from(&self.next[..]), args });
    }

    /// `Unnote`: takes back the last state `Note` set aside.
    pub(crate) fn unnote(&mut self) {
        self.notes.pop();
    }

    /// `IterRange`: loop `it` goes over `lo..=hi` (`inclusive`) or `lo..hi`, as small
    /// integers when both ends are, and as the set's words otherwise.
    fn iter_range(
        &mut self,
        heap: &mut Heap<'s>,
        it: u32,
        lo: Word,
        hi: Word,
        inclusive: bool,
    ) -> Result<()> {
        self.epochs[it as usize] += 1;
        let iter = match (lo.as_small(), hi.as_small()) {
            (Some(l), Some(h)) => {
                let n = if inclusive {
                    if h < l { 0 } else { (h - l + 1) as usize }
                } else if h <= l {
                    0
                } else {
                    (h - l) as usize
                };
                self.spend(n)?;
                Iter::range(l, n)
            }
            _ => {
                let set = if inclusive { heap.range(lo, hi)? } else { heap.range_excl(lo, hi)? };
                let iter = Iter::from_collection(heap.store, set);
                self.spend(iter.n as usize)?;
                iter
            }
        };
        self.iters[it as usize] = iter;
        Ok(())
    }

    /// `IterMaps`: loop `it` goes over the indices `0..|vals|^|keys|` of `maps(keys, vals)`.
    fn iter_maps(&mut self, heap: &Heap<'s>, it: u32, keys: Word, vals: Word) -> Result<()> {
        self.epochs[it as usize] += 1;
        let n = heap.maps_count(keys, vals)?;
        self.iters[it as usize] = Iter::range(0, n);
        Ok(())
    }

    /// `IterSubsets`: loop `it` goes over the indices `0..2^|src|` of `src.subsets()`.
    fn iter_subsets(&mut self, heap: &Heap<'s>, it: u32, src: Word) -> Result<()> {
        self.epochs[it as usize] += 1;
        let n = heap.subsets_count(src)?;
        self.iters[it as usize] = Iter::range(0, n);
        Ok(())
    }

    /// `BuildPush`: `w` goes after the words builder `b` holds.
    #[inline]
    fn build_push(&mut self, heap: &Heap<'s>, b: u32, w: Word) -> Result<()> {
        if self.builders[b as usize].full() {
            self.build_room(heap, b)?;
        }
        self.builders[b as usize].put(w);
        Ok(())
    }

    /// Room for a word in builder `b`, which is full.
    ///
    /// A builder whose loops no collection bounds (`Code::limited`) holds at most
    /// [`MAX_WORDS`] words. When it has that many, a set drops its duplicates, and goes on if
    /// what is left is a set the runtime builds, of [`MAX_ELEMENTS`] elements at most: so a
    /// set is refused exactly when it has more, however many times its loops ran, and the
    /// builder's memory stays bounded. A map's keys are distinct as they come, so it is
    /// refused at the key after [`MAX_ELEMENTS`].
    #[cold]
    fn build_room(&mut self, heap: &Heap<'s>, b: u32) -> Result<()> {
        let builder = &mut self.builders[b as usize];
        let Some(kind) = self.code.limited[b as usize] else {
            builder.grow(usize::MAX);
            return Ok(());
        };
        if builder.len >= MAX_WORDS {
            let too_many_already = match kind {
                Build::Set => {
                    builder.with_words(|words| heap.distinct(words));
                    builder.cap = builder.cap.min(MAX_WORDS);
                    builder.len > MAX_ELEMENTS
                }
                // The word to push is a key past the last a map may have.
                _ => true,
            };
            if too_many_already {
                return Err(too_many(kind));
            }
        }
        if builder.full() {
            builder.grow(MAX_WORDS);
        }
        Ok(())
    }

    /// `BuildFinish`: what builder `b` holds, as a `kind`.
    fn build_finish(&mut self, heap: &mut Heap<'s>, b: u32, kind: Build) -> Result<Word> {
        let limited = self.code.limited[b as usize].is_some();
        build(heap, kind, &mut self.builders[b as usize], limited)
    }

    /// `StackMark`: the subroutine stack's depth and how many `Try` regions are open, as a
    /// word.
    fn stack_mark(&self) -> Word {
        debug_assert!(self.stack.len() < 1 << 28 && self.tries.len() < 1 << 27);
        Word::small((self.tries.len() << 28 | self.stack.len()) as i64).expect("a small mark")
    }

    /// `StackReset`: the subroutine stack back at the depth `StackMark` gave, and the `Try`
    /// regions opened since then ended: a jump out of them, as `enabled` takes once it finds
    /// a successor.
    fn stack_reset(&mut self, mark: Word) {
        let mark = mark.as_small().expect("a stack mark") as usize;
        self.stack.truncate(mark & ((1 << 28) - 1));
        self.tries.truncate(mark >> 28);
    }

    /// Returns from the last call with the result in `src`, and returns where to go on.
    pub(crate) fn leave(&mut self, src: Reg) -> usize {
        let v = self.regs[src as usize];
        let (dst, ret) = self.pop_frame();
        self.regs[dst as usize] = v;
        ret
    }

    /// Ends the last call, putting back the registers, loops and builders it saved, and
    /// returns where its result goes and where it returns to.
    fn pop_frame(&mut self) -> (Reg, usize) {
        let frame = self.frames.pop().expect("a frame");
        self.running[frame.func as usize] -= 1;
        if let Some((rs, is, bs)) = frame.saved {
            let f = &self.code.functions[frame.func as usize];
            let (r, i, b) = (f.regs, f.iters, f.builders);
            self.regs[r.0 as usize..r.1 as usize].copy_from_slice(&self.saved_regs[rs..]);
            self.saved_regs.truncate(rs);
            for (k, iter) in (i.0..i.1).zip(self.saved_iters.drain(is..)) {
                self.iters[k as usize] = iter;
            }
            for (k, builder) in (b.0..b.1).zip(self.saved_builders.drain(bs..)) {
                let mut old = std::mem::replace(&mut self.builders[k as usize], builder);
                if old.buf.capacity() > 0 && self.free_builders.len() < 64 {
                    old.len = 0;
                    self.free_builders.push(old);
                }
            }
        }
        (frame.dst, frame.ret)
    }

    /// `Try`: an error that is undefined from here to the next `EndTry` goes on at `handler`
    /// (an instruction for the loop, a dispatch number for machine code).
    pub(crate) fn try_start(&mut self, handler: usize, site: u32) {
        let (stack, frames) = (self.stack.len(), self.frames.len());
        self.tries.push(Try { handler, site, stack, frames });
    }

    /// `Hit`: arm `arm` of a decision is taken.
    pub(crate) fn hit(&mut self, arm: u32) {
        // Stored only while still false: workers that all write the flags' cache line on
        // every arm would contend for it.
        let flag = &self.code.hits[arm as usize];
        if !flag.load(std::sync::atomic::Ordering::Relaxed) {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// `EndTry`: the last `Try`'s region is done.
    pub(crate) fn try_end(&mut self) {
        self.tries.pop();
    }

    /// Where to go on after `error`: the handler of the innermost `Try` of this run whose
    /// region it is in, if it is undefined, with the calls and subroutines its region began
    /// ended. None for any other error, which ends the run.
    pub(crate) fn catch(&mut self, error: &Error) -> Option<usize> {
        if error.kind != ErrorKind::Undefined || self.tries.len() <= self.try_base {
            return None;
        }
        let t = self.tries.pop().expect("a try");
        self.code.caught[t.site as usize].store(true, std::sync::atomic::Ordering::Relaxed);
        while self.frames.len() > t.frames {
            self.pop_frame();
        }
        self.stack.truncate(t.stack);
        Some(t.handler)
    }

    /// Whether a check holds: in `cur`, or on the step from `cur` to `next`.
    pub fn holds(
        &mut self,
        heap: &mut Heap<'s>,
        entry: &Entry,
        cur: &[Word],
        next: Option<&[Word]>,
    ) -> Result<bool> {
        if let Some(next) = next {
            self.next.copy_from_slice(next);
        }
        self.run(heap, entry, cur, &mut |_, _, _| Ok(true))?;
        Ok(heap.as_bool(self.regs[entry.result as usize]))
    }

    /// Evaluates a 1-state function (such as `view = State::view`) on `cur` and returns its word.
    pub fn eval(&mut self, heap: &mut Heap<'s>, entry: &Entry, cur: &[Word]) -> Result<Word> {
        self.run(heap, entry, cur, &mut |_, _, _| Ok(true))?;
        Ok(self.regs[entry.result as usize])
    }

    /// The value of `param` with `args` in its parameters: in `cur`, or on the step from `cur`
    /// to `next`. A domain reads no state; `cur` is then any state.
    pub fn value_with(
        &mut self,
        heap: &mut Heap<'s>,
        param: &Param,
        args: &[Word],
        cur: &[Word],
        next: Option<&[Word]>,
    ) -> Result<Word> {
        if let Some(next) = next {
            self.next.copy_from_slice(next);
        }
        for (reg, arg) in param.params.iter().zip(args) {
            self.regs[*reg as usize] = *arg;
        }
        self.run(heap, &param.entry, cur, &mut |_, _, _| Ok(true))?;
        Ok(self.regs[param.entry.result as usize])
    }

    /// The slots of the map field `field`, and its keys.
    #[inline]
    fn map_field(&self, field: u32) -> (std::ops::Range<usize>, &'c Domain) {
        let layout = &self.code.layout;
        let f = layout.fields[field as usize];
        let domain = &layout.domains[f.keys.expect("a map field with a slot per key") as usize];
        let start = f.slot as usize;
        (start..start + domain.keys.len(), domain)
    }

    /// The map field `field` of the state `src`, if it holds a key outside its slots.
    #[inline]
    fn overflowed(&self, src: Src, field: u32) -> Option<Word> {
        match src {
            Src::Cur => self.cur_overflow.get(field),
            Src::Next => self.next_overflow.get(field),
        }
    }

    /// The slots of the state `src`.
    #[inline]
    fn state<'v>(&'v self, cur: &'v [Word], src: Src) -> &'v [Word] {
        match src {
            Src::Cur => cur,
            Src::Next => &self.next,
        }
    }

    fn get_slot(&self, heap: &Heap, cur: &[Word], src: Src, field: u32, key: Word) -> Result<Word> {
        if let Some(map) = self.overflowed(src, field) {
            return heap.get(map, key);
        }
        let (slots, domain) = self.map_field(field);
        match domain.index(heap.store, key).map(|i| self.state(cur, src)[slots.start + i]) {
            Some(w) if w != Word::ABSENT => Ok(w),
            _ => Err(Error::undefined("the key isn't in the map")),
        }
    }

    fn has_slot(&self, heap: &Heap, cur: &[Word], src: Src, field: u32, key: Word) -> bool {
        if let Some(map) = self.overflowed(src, field) {
            return heap.has_key(map, key);
        }
        let (slots, domain) = self.map_field(field);
        let state = self.state(cur, src);
        domain.index(heap.store, key).is_some_and(|i| state[slots.start + i] != Word::ABSENT)
    }

    fn put_slot(&mut self, heap: &mut Heap, field: u32, key: Word, v: Word) {
        if let Some(map) = self.next_overflow.get(field) {
            let map = heap.put(map, key, v);
            self.next_overflow.set(field, Some(map));
            return;
        }
        let (slots, domain) = self.map_field(field);
        match domain.index(heap.store, key) {
            Some(i) => self.next[slots.start + i] = v,
            None => {
                // A key outside the slots: the state is outside its types, and this field is
                // kept as a whole map while it is built.
                let map = domain.map(heap, &self.next[slots]);
                let map = heap.put(map, key, v);
                self.next_overflow.set(field, Some(map));
            }
        }
    }

    fn load_field(&self, heap: &mut Heap, cur: &[Word], src: Src, field: u32) -> Word {
        if let Some(map) = self.overflowed(src, field) {
            return map;
        }
        let (slots, domain) = self.map_field(field);
        domain.map(heap, &self.state(cur, src)[slots])
    }

    fn store_map_at(&mut self, heap: &mut Heap<'s>, field: u32, keys: Word, vals: Word, idx: Word) {
        let (slots, domain) = self.map_field(field);
        let mut kbuf = [Word::FALSE; 56];
        let ks = crate::rt::set_words(heap.store, keys, &mut kbuf);
        if ks == domain.keys.as_slice() {
            let mut vbuf = [Word::FALSE; 56];
            let vs = crate::rt::set_words(heap.store, vals, &mut vbuf);
            let base = vs.len() as u64;
            let mut rem = heap.as_int(idx) as u64;
            for i in (0..ks.len()).rev() {
                let d = (rem % base) as usize;
                rem /= base;
                self.next[slots.start + i] = vs[d];
            }
            self.next_overflow.set(field, None);
        } else {
            let map = heap.map_at(keys, vals, idx);
            self.store_field(heap, field, map);
        }
    }

    fn store_field(&mut self, heap: &mut Heap, field: u32, map: Word) {
        let (slots, domain) = self.map_field(field);
        let fits = domain.spread(heap.store, map, &mut self.next[slots]);
        self.next_overflow.set(field, (!fits).then_some(map));
    }

    /// Compares map `a` with map `b` overlaid with `n` `(key, value)` pairs from
    /// `code.args[puts .. puts + 2 * n]` (later pairs win), in slots where possible.
    fn map_eq(
        &self,
        heap: &mut Heap<'s>,
        cur: &[Word],
        a: MapSrc,
        b: MapSrc,
        puts: u32,
        n: u16,
    ) -> bool {
        let put_args = &self.code.args[puts as usize..puts as usize + 2 * usize::from(n)];

        let materialize = |heap: &mut Heap<'s>, src: MapSrc| match src {
            MapSrc::Slot(s, field) => self.load_field(heap, cur, s, field),
            MapSrc::Reg(r) => self.regs[r as usize],
        };
        let fallback = |heap: &mut Heap<'s>| {
            let ma = materialize(heap, a);
            let mut mb = materialize(heap, b);
            for &[kr, vr] in put_args.as_chunks::<2>().0 {
                let k = self.regs[kr as usize];
                let v = self.regs[vr as usize];
                mb = heap.put(mb, k, v);
            }
            ma == mb
        };
        let slots_eq_map =
            |store: &crate::store::Store, keys: &[Word], slots: &[Word], map: Word| {
                let pairs = store.words(map);
                let mut j = 0;
                for (&k, &v) in keys.iter().zip(slots) {
                    if v == Word::ABSENT {
                        continue;
                    }
                    if j + 2 > pairs.len() || pairs[j] != k || pairs[j + 1] != v {
                        return false;
                    }
                    j += 2;
                }
                j == pairs.len()
            };

        match (a, b) {
            (MapSrc::Slot(sa, fa), MapSrc::Slot(sb, fb)) => {
                if self.overflowed(sa, fa).is_some() || self.overflowed(sb, fb).is_some() {
                    return fallback(heap);
                }
                let (slots_a, dom_a) = self.map_field(fa);
                let (slots_b, dom_b) = self.map_field(fb);
                if dom_a.keys != dom_b.keys {
                    return fallback(heap);
                }
                let slice_a = &self.state(cur, sa)[slots_a];
                let slice_b = &self.state(cur, sb)[slots_b];
                match n {
                    0 => slice_a == slice_b,
                    1 => {
                        let k = self.regs[put_args[0] as usize];
                        let v = self.regs[put_args[1] as usize];
                        // `a` has no overflow, so a key outside the shared domain cannot be in `a`.
                        let Some(idx) = dom_b.index(heap.store, k) else {
                            return false;
                        };
                        slice_a[idx] == v
                            && slice_a[..idx] == slice_b[..idx]
                            && slice_a[idx + 1..] == slice_b[idx + 1..]
                    }
                    _ => {
                        let len = slice_b.len();
                        let mut tmp = [Word::ABSENT; crate::layout::MAX_KEYS];
                        tmp[..len].copy_from_slice(slice_b);
                        for &[kr, vr] in put_args.as_chunks::<2>().0 {
                            let k = self.regs[kr as usize];
                            let v = self.regs[vr as usize];
                            let Some(idx) = dom_b.index(heap.store, k) else {
                                return false;
                            };
                            tmp[idx] = v;
                        }
                        slice_a == &tmp[..len]
                    }
                }
            }
            (MapSrc::Slot(sa, fa), MapSrc::Reg(rb)) => {
                if self.overflowed(sa, fa).is_some() {
                    return fallback(heap);
                }
                let (slots_a, dom_a) = self.map_field(fa);
                let slice_a = &self.state(cur, sa)[slots_a];
                let mut mb = self.regs[rb as usize];
                for &[kr, vr] in put_args.as_chunks::<2>().0 {
                    let k = self.regs[kr as usize];
                    let v = self.regs[vr as usize];
                    mb = heap.put(mb, k, v);
                }
                slots_eq_map(heap.store, &dom_a.keys, slice_a, mb)
            }
            (MapSrc::Reg(ra), MapSrc::Slot(sb, fb)) => {
                if self.overflowed(sb, fb).is_some() {
                    return fallback(heap);
                }
                let (slots_b, dom_b) = self.map_field(fb);
                let slice_b = &self.state(cur, sb)[slots_b];
                let ma = self.regs[ra as usize];
                if n == 0 {
                    slots_eq_map(heap.store, &dom_b.keys, slice_b, ma)
                } else {
                    let len = slice_b.len();
                    let mut tmp = [Word::ABSENT; crate::layout::MAX_KEYS];
                    tmp[..len].copy_from_slice(slice_b);
                    for &[kr, vr] in put_args.as_chunks::<2>().0 {
                        let k = self.regs[kr as usize];
                        let v = self.regs[vr as usize];
                        // `a` is a materialized map and may contain keys outside `dom_b`.
                        let Some(idx) = dom_b.index(heap.store, k) else {
                            return fallback(heap);
                        };
                        tmp[idx] = v;
                    }
                    slots_eq_map(heap.store, &dom_b.keys, &tmp[..len], ma)
                }
            }
            (MapSrc::Reg(_), MapSrc::Reg(_)) => fallback(heap),
        }
    }

    /// Runs `f` with the map fields in `overflow`, which hold a key outside their slots, read
    /// whole in the state `src`: to check a state outside its types.
    pub fn with_overflow<T>(
        &mut self,
        src: Src,
        overflow: &[Option<Word>],
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let table = match src {
            Src::Cur => &mut self.cur_overflow,
            Src::Next => &mut self.next_overflow,
        };
        for (field, map) in overflow.iter().enumerate() {
            table.set(field as u32, *map);
        }
        let result = f(self);
        self.cur_overflow.clear();
        self.next_overflow.clear();
        result
    }

    /// Runs the code from instruction `pc` in the current state `cur`, the subroutine stack at
    /// `base`: what machine code does, an instruction at a time. Returns `false` if `emit`
    /// stopped it.
    ///
    /// Every field of every instruction is named, so a new instruction or a new field doesn't
    /// build until the loop does it too.
    fn exec(
        &mut self,
        heap: &mut Heap<'s>,
        mut pc: usize,
        cur: &[Word],
        emit: Sink<'_, 's>,
        base: usize,
    ) -> Result<bool> {
        let code = self.code;
        let tracing = crate::cov::enabled();
        loop {
            let at = pc;
            let inst = code.insts[pc];
            if tracing {
                crate::cov::record_vm_step(at, code);
            }
            pc += 1;
            // An operation that fails reports where its instruction came from, and goes on at
            // the handler of the `Try` it is in, if it is undefined.
            macro_rules! tri {
                ($e:expr) => {
                    match $e {
                        Ok(v) => v,
                        Err(e) => {
                            let e = e.at(code.spans[at]);
                            match self.catch(&e) {
                                Some(handler) => {
                                    pc = handler;
                                    continue;
                                }
                                None => return Err(e),
                            }
                        }
                    }
                };
            }
            match inst {
                Inst::Const { dst, w } => self.regs[dst as usize] = w,
                Inst::Move { dst, src } => self.regs[dst as usize] = self.regs[src as usize],
                Inst::LoadCur { dst, var } => self.regs[dst as usize] = cur[var as usize],
                Inst::LoadNext { dst, var } => self.regs[dst as usize] = self.next[var as usize],
                Inst::StoreNext { var, src } => self.next[var as usize] = self.regs[src as usize],
                Inst::Fresh => self.fresh(),
                Inst::GetSlot { dst, src, field, key } => {
                    let key = self.regs[key as usize];
                    self.regs[dst as usize] = tri!(self.get_slot(heap, cur, src, field, key));
                }
                Inst::HasSlot { dst, src, field, key } => {
                    let key = self.regs[key as usize];
                    let has = self.has_slot(heap, cur, src, field, key);
                    self.regs[dst as usize] = Word::bool(has);
                }
                Inst::PutSlot { field, key, src } => {
                    let (key, v) = (self.regs[key as usize], self.regs[src as usize]);
                    self.put_slot(heap, field, key, v);
                }
                Inst::LoadField { dst, src, field } => {
                    self.regs[dst as usize] = self.load_field(heap, cur, src, field);
                }
                Inst::StoreField { field, src } => {
                    let map = self.regs[src as usize];
                    self.store_field(heap, field, map);
                }
                Inst::StoreMapAt { field, keys, vals, idx } => {
                    let (keys, vals, idx) = (
                        self.regs[keys as usize],
                        self.regs[vals as usize],
                        self.regs[idx as usize],
                    );
                    self.store_map_at(heap, field, keys, vals, idx);
                }
                Inst::CopyField { field } => {
                    // Slot by slot, as machine code does: `Fresh` let go of every field held
                    // whole, and a field is copied before anything writes it.
                    let layout = &code.layout;
                    let first = layout.fields[field as usize].slot as usize;
                    let slots = first..first + layout.width(field as usize);
                    self.next[slots.clone()].copy_from_slice(&cur[slots]);
                }
                Inst::MapEq { dst, a, b, puts, n } => {
                    let eq = self.map_eq(heap, cur, a, b, puts, n);
                    self.regs[dst as usize] = Word::bool(eq);
                }
                Inst::Jump { to } => pc = to.0 as usize,
                Inst::Test { cond, when, to } => {
                    if (self.regs[cond as usize] == Word::TRUE) == when {
                        pc = to.0 as usize;
                    }
                }
                Inst::Call { to } => {
                    self.stack.push(pc as u32);
                    pc = to.0 as usize;
                }
                Inst::Ret => match self.ret(base) {
                    Some(to) => pc = to as usize,
                    None => return Ok(true),
                },
                Inst::Emit { mask, site } => {
                    for &v in &code.masks[mask as usize] {
                        self.next[v as usize] = cur[v as usize];
                    }
                    if !tri!(self.emit(heap, site, emit)) {
                        return Ok(false);
                    }
                }
                Inst::Note { mask, site } => {
                    for &v in &code.masks[mask as usize] {
                        self.next[v as usize] = cur[v as usize];
                    }
                    self.note(site);
                }
                Inst::Unnote => self.unnote(),
                Inst::Split { it, nested, skip } => match self.split(it, nested) {
                    Enter::Run => {}
                    Enter::Skip => pc = skip.0 as usize,
                    Enter::Stop => return Ok(false),
                },
                Inst::Unsplit => self.unsplit(),
                Inst::Fail { message } => {
                    tri!(Err::<(), Error>(self.fail(message)));
                }
                Inst::Try { handler, site } => self.try_start(handler.0 as usize, site),
                Inst::EndTry => self.try_end(),
                Inst::Hit { arm } => self.hit(arm),
                Inst::Gate { gate, to } => {
                    if self.code.closed[gate as usize].load(std::sync::atomic::Ordering::Relaxed) {
                        pc = to.0 as usize;
                    }
                }
                Inst::IterStart { it, src } => {
                    self.epochs[it as usize] += 1;
                    let w = self.regs[src as usize];
                    let iter = Iter::from_collection(heap.store, w);
                    tri!(self.spend(iter.n as usize));
                    self.iters[it as usize] = iter;
                }
                Inst::IterRange { it, lo, hi, inclusive } => {
                    let (lo, hi) = (self.regs[lo as usize], self.regs[hi as usize]);
                    tri!(self.iter_range(heap, it, lo, hi, inclusive));
                }
                Inst::IterMaps { it, keys, vals } => {
                    let (keys, vals) = (self.regs[keys as usize], self.regs[vals as usize]);
                    tri!(self.iter_maps(heap, it, keys, vals));
                }
                Inst::IterSubsets { it, src } => {
                    let src = self.regs[src as usize];
                    tri!(self.iter_subsets(heap, it, src));
                }
                Inst::IterNext { it, dst, done } => {
                    if self.step_budget != usize::MAX {
                        if self.step_budget == 0 {
                            return Err(Error::new("compile-time fold budget exceeded"));
                        }
                        self.step_budget -= 1;
                    }
                    match self.iters[it as usize].next() {
                        Some(w) => self.regs[dst as usize] = w,
                        None => pc = done.0 as usize,
                    }
                }
                Inst::Cached { epoch, it, to } => {
                    // A loop has started at least once inside it, and registers start as
                    // false, raw 0: nothing is cached at first.
                    if self.regs[epoch as usize] == Word::from_bits(self.epochs[it as usize]) {
                        pc = to.0 as usize;
                    }
                }
                Inst::Cache { dst, src, epoch, it } => {
                    self.regs[dst as usize] = self.regs[src as usize];
                    self.regs[epoch as usize] = Word::from_bits(self.epochs[it as usize]);
                }
                Inst::BuildStart { b } => self.builders[b as usize].clear(),
                Inst::BuildPush { b, src } => {
                    let w = self.regs[src as usize];
                    tri!(self.build_push(heap, b, w));
                }
                Inst::BuildFinish { b, dst, kind } => {
                    let w = tri!(self.build_finish(heap, b, kind));
                    self.regs[dst as usize] = w;
                }
                Inst::Op1 { op, dst, a } => {
                    self.regs[dst as usize] = tri!(op1(heap, op, self.regs[a as usize]));
                }
                Inst::Op2 { op, dst, a, b } => {
                    let (a, b) = (self.regs[a as usize], self.regs[b as usize]);
                    self.regs[dst as usize] = tri!(op2(heap, op, a, b));
                }
                Inst::Op3 { op, dst, a, b, c } => {
                    let (a, b, c) =
                        (self.regs[a as usize], self.regs[b as usize], self.regs[c as usize]);
                    self.regs[dst as usize] = tri!(op3(heap, op, a, b, c));
                }
                Inst::BitVec { op, dst, a, b } => {
                    let a = self.regs[a as usize];
                    let b = b.map(|r| self.regs[r as usize]);
                    self.regs[dst as usize] = tri!(crate::bitvec::eval(heap, op, a, b));
                }
                Inst::Float { op, dst, a, b } => {
                    let a = self.regs[a as usize];
                    let b = b.map(|r| self.regs[r as usize]);
                    self.regs[dst as usize] = tri!(crate::float::eval(heap, op, a, b));
                }
                Inst::Rational { op, dst, a, b } => {
                    let a = self.regs[a as usize];
                    let b = b.map(|r| self.regs[r as usize]);
                    self.regs[dst as usize] = tri!(crate::rational::eval(heap, op, a, b));
                }
                Inst::Text { op, dst, a, b, c, option_ty } => {
                    let a = self.regs[a as usize];
                    let b = b.map(|r| self.regs[r as usize]);
                    let c = c.map(|r| self.regs[r as usize]);
                    self.regs[dst as usize] = tri!(crate::text::eval(heap, op, a, b, c, option_ty));
                }
                Inst::Field { dst, src, index } => {
                    self.regs[dst as usize] = heap.field(self.regs[src as usize], index);
                }
                Inst::SetField { dst, src, index, value } => {
                    let (t, v) = (self.regs[src as usize], self.regs[value as usize]);
                    self.regs[dst as usize] = heap.set_field(t, index, v);
                }
                Inst::Payload { dst, src, index } => {
                    self.regs[dst as usize] = heap.payload(self.regs[src as usize], index);
                }
                Inst::CallFn { func, args, dst } => {
                    if self.step_budget != usize::MAX {
                        if self.step_budget == 0 {
                            return Err(Error::new("compile-time fold budget exceeded"));
                        }
                        self.step_budget -= 1;
                    }
                    pc = tri!(self.call_fn(func, args, dst, pc));
                }
                Inst::RetFn { src } => pc = self.leave(src),
                Inst::StackMark { dst } => self.regs[dst as usize] = self.stack_mark(),
                Inst::StackReset { src } => self.stack_reset(self.regs[src as usize]),
                Inst::SleepGate { bit, to } => {
                    self.gates = gates_through(bit);
                    if self.sleep >> bit & 1 != 0 {
                        pc = to.0 as usize;
                    }
                }
            }
        }
    }
}

fn op3(heap: &mut Heap, op: Op3, a: Word, b: Word, c: Word) -> Result<Word> {
    match op {
        Op3::Put => Ok(heap.put(a, b, c)),
        Op3::SetIndex => heap.set_index(a, b, c),
        Op3::Slice => heap.slice(a, b, c),
        Op3::MapAt => Ok(heap.map_at(a, b, c)),
        Op3::InMaps => Ok(Word::bool(heap.in_maps(a, b, c))),
        Op3::RelImage => Ok(heap.rel_image(a, b, c)),
        Op3::RelImageSet => Ok(heap.rel_image_set(a, b, c)),
    }
}

/// The most words a builder whose loops no collection bounds holds: a map's keys and values,
/// or twice the elements of a set, whose duplicates go when it gets there.
const MAX_WORDS: usize = 2 * MAX_ELEMENTS;

/// The error for a comprehension that builds more than the runtime does.
fn too_many(kind: Build) -> Error {
    Error::limit(match kind {
        Build::Map | Build::SortedMap => "this map has more keys than spock builds",
        _ => "this set has more elements than spock builds",
    })
}

/// What `builder` holds, as a `kind`. A `limited` builder's loops no collection bounds, so
/// what it built may be more than the runtime builds (`Vm::build_room`).
fn build(heap: &mut Heap, kind: Build, builder: &mut Builder, limited: bool) -> Result<Word> {
    if limited {
        if kind == Build::Set {
            builder.with_words(|words| heap.distinct(words));
        }
        if builder.len > kind.words(MAX_ELEMENTS) {
            return Err(too_many(kind));
        }
    }
    let words = builder.words();
    Ok(match kind {
        Build::Set if limited => heap.set_sorted(words),
        Build::Set => builder.with_words(|words| heap.set(words)),
        Build::Seq => heap.seq(words),
        Build::Map => {
            let chunks = words.as_chunks::<2>().0;
            if chunks.len() <= 16 {
                let mut stack = [(Word::FALSE, Word::FALSE); 16];
                for (i, p) in chunks.iter().enumerate() {
                    stack[i] = (p[0], p[1]);
                }
                heap.map(&mut stack[..chunks.len()])?
            } else {
                let mut pairs: Vec<(Word, Word)> = chunks.iter().map(|p| (p[0], p[1])).collect();
                heap.map(&mut pairs)?
            }
        }
        Build::SortedMap => heap.map_sorted(words),
        Build::Tuple => heap.tuple(words),
        Build::Data => heap.data_words(words),
    })
}

fn op1(heap: &mut Heap, op: Op1, a: Word) -> Result<Word> {
    Ok(match op {
        Op1::Not => Word::bool(a != Word::TRUE),
        Op1::Neg => heap.neg(a)?,
        Op1::Len => heap.len(a),
        Op1::Keys => heap.keys(a),
        Op1::Head => heap.head(a)?,
        Op1::Tail => heap.tail(a)?,
        Op1::Elements => heap.elements(a),
        Op1::UnionAll => heap.union_all(a),
        Op1::Subsets => heap.subsets(a)?,
        Op1::Min => heap.min(a)?,
        Op1::Max => heap.max(a)?,
        Op1::CtorOf => heap.ctor_of(a),
        Op1::ToNat => heap.to_nat(a)?,
        Op1::SubsetsLen => heap.subsets_len(a)?,
        Op1::RelClosure => heap.rel_closure(a),
    })
}

fn op2(heap: &mut Heap, op: Op2, a: Word, b: Word) -> Result<Word> {
    Ok(match op {
        Op2::Eq => Word::bool(a == b),
        Op2::Ne => Word::bool(a != b),
        Op2::Lt => Word::bool(heap.as_int(a) < heap.as_int(b)),
        Op2::Le => Word::bool(heap.as_int(a) <= heap.as_int(b)),
        Op2::Gt => Word::bool(heap.as_int(a) > heap.as_int(b)),
        Op2::Ge => Word::bool(heap.as_int(a) >= heap.as_int(b)),
        Op2::Add => heap.arith(Arith::Add, a, b)?,
        Op2::Sub => heap.arith(Arith::Sub, a, b)?,
        Op2::Mul => heap.arith(Arith::Mul, a, b)?,
        Op2::Div => heap.arith(Arith::Div, a, b)?,
        Op2::Rem => heap.arith(Arith::Rem, a, b)?,
        Op2::Union => heap.set_op(SetOp::Union, a, b),
        Op2::Intersect => heap.set_op(SetOp::Intersect, a, b),
        Op2::Diff => heap.set_op(SetOp::Diff, a, b),
        Op2::In => Word::bool(heap.contains(b, a)),
        Op2::Subset => Word::bool(heap.subset(a, b)),
        Op2::Concat => heap.concat(a, b),
        Op2::Get => heap.get(a, b)?,
        Op2::HasKey => Word::bool(heap.has_key(a, b)),
        Op2::Remove => heap.remove(a, b),
        Op2::Index => heap.index(a, b)?,
        Op2::Push => heap.push(a, b),
        Op2::Range => heap.range(a, b)?,
        Op2::RangeExcl => heap.range_excl(a, b)?,
        Op2::RangeLen => heap.range_len(a, b, true)?,
        Op2::RangeLenExcl => heap.range_len(a, b, false)?,
        Op2::Maps => heap.maps(a, b)?,
        Op2::With => heap.with_element(a, b),
        Op2::Without => heap.without_element(a, b),
        Op2::SubsetAt => heap.subset_at(a, b),
        Op2::MapsLen => heap.maps_len(a, b)?,
        Op2::RelReachable => heap.rel_reachable(a, b),
        Op2::RelJoin => heap.rel_join(a, b),
        Op2::Ctor1 => heap.data(a, &[b]),
        Op2::AddMag => heap.add_mag(a, b),
        Op2::MulMag => heap.mul_mag(a, b),
    })
}
