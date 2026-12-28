//! Type-directed hybrid bit-packing for CPU [`SeenSet`](crate::seen::SeenSet) states.
//!
//! Because Spock's types are static, any state slot whose declared type is a small exact finite
//! type (`Bool`, `Atom(ty)`, all-unit `Variant(ty)`, or `Set<Atom/UnitVariant>` with `<= 32`
//! elements — and optional variants of those inside key-indexed map fields) has a canonical
//! lossless bit encoding of `1..=32` bits. Packing all such slots tightly into `u64` words and
//! keeping remaining slots verbatim as trailing `Word`s gives a 100% exact bijection on states
//! (mechanized in `formal/TypedTLA/TypedTLA/TypeDirectedOpts.lean`, Part 11:
//! `packBitFields_roundtrip` and `hybridSeenPack_injective`), reducing `SeenSet` arena memory,
//! hash bandwidth, and comparison cost by 2×–16× with identical distinct/generated/depth counts.
//!
//! Integer ranges and interned values pack too, as [`Run`]s: a type predicts that a slot's word
//! is one of a few runs of consecutive words, such as the integers `lo..=hi`, or the ids the
//! store can give a tuple. The slot's code is the word's place in those runs, and codes may
//! straddle two `u64`s. A prediction can be wrong, since a range's slot can hold an integer
//! outside the range, which the search reports (RFD0001). So when a packer has runs, bit 0 of
//! its first word says how the entry is stored: 0 for codes, 1 for a state with a word its type
//! didn't predict, whose words are interned as one tuple, with the tuple's id in the bits above.
//! A wrong prediction costs time and memory, but never merges two states. This part is tested,
//! not mechanized.

use spock_ir::{Program, Ty, Type, TypeDefKind};

use crate::{
    layout::Layout,
    order::int_of,
    rt::Heap,
    store::{Kind, Store, WRITER_SHIFT},
    word::{TAG_SHIFT, Tag, Word},
};

/// A non-optional scalar slot (`Bool`, `Atom`, or unit-only `Variant`).
///
/// Pack:   `acc |= (state[slot].raw() & val_mask) << shift`
/// Unpack: `Word::from_bits(header | ((word >> shift) & val_mask))`
#[derive(Clone, Copy, Debug)]
struct DirectScalar {
    slot: u16,
    shift: u8,
    val_mask: u64,
    header: u64,
}

/// A non-optional small bitset slot (`Set<Atom>` or `Set<UnitVariant>` with `<= 32` elements).
///
/// Pack:   `acc |= (state[slot].raw() & val_mask) << shift`
/// Unpack: `let m = (word >> shift) & val_mask; if m == 0 { EMPTY_SET } else { header | m }`
#[derive(Clone, Copy, Debug)]
struct DirectSet {
    slot: u16,
    shift: u8,
    val_mask: u64,
    header: u64,
}

/// An optional map-slot scalar (`Bool`, `Atom`, or unit-only `Variant`, plus `Word::ABSENT`).
///
/// Encoding uses `val_bits + 1` bits: `0` = `ABSENT`, `present_bit | (raw & val_mask)` = present.
#[derive(Clone, Copy, Debug)]
struct OptScalar {
    slot: u16,
    shift: u8,
    val_mask: u64,
    present_bit: u64,
    header: u64,
}

/// An optional map-slot small bitset (`Set<Atom>` or `Set<UnitVariant>` with `<= 31` elements).
///
/// Encoding uses `count + 1` bits: `0` = `ABSENT`, `present_bit | mask` = present.
#[derive(Clone, Copy, Debug)]
struct OptSet {
    slot: u16,
    shift: u8,
    val_mask: u64,
    present_bit: u64,
    header: u64,
}

/// All bit-fields packed into one `u64` prefix word, grouped so `pack` accumulates in a single
/// register with zero per-slot `match` dispatch and writes memory once per word.
#[derive(Clone, Debug, Default)]
struct WordPlan {
    direct_scalars: Vec<DirectScalar>,
    direct_sets: Vec<DirectSet>,
    opt_scalars: Vec<OptScalar>,
    opt_sets: Vec<OptSet>,
}

#[derive(Clone, Copy, Debug)]
enum Classified {
    DirectScalar { bits: u8, val_mask: u64, header: u64 },
    DirectSet { bits: u8, val_mask: u64, header: u64 },
    OptScalar { bits: u8, val_mask: u64, present_bit: u64, header: u64 },
    OptSet { bits: u8, val_mask: u64, present_bit: u64, header: u64 },
}

#[inline]
fn bits_for_count(count: usize) -> u8 {
    if count <= 1 { 1 } else { (usize::BITS - (count - 1).leading_zeros()) as u8 }
}

fn classify_slot(program: &Program, ty: Ty, optional: bool) -> Option<Classified> {
    match program.ty(ty) {
        Type::Bool => {
            if optional {
                Some(Classified::OptScalar { bits: 2, val_mask: 1, present_bit: 2, header: 0 })
            } else {
                Some(Classified::DirectScalar { bits: 1, val_mask: 1, header: 0 })
            }
        }
        Type::Def(id) => match &program.def(*id).kind {
            TypeDefKind::Atoms(atoms) if !atoms.is_empty() && id.0 < (1 << 24) => {
                let val_bits = bits_for_count(atoms.len());
                if val_bits > 30 {
                    return None;
                }
                let val_mask = (1u64 << val_bits) - 1;
                let header = ((Tag::Atom as u64) << TAG_SHIFT) | (u64::from(id.0) << 32);
                if optional {
                    Some(Classified::OptScalar {
                        bits: val_bits + 1,
                        val_mask,
                        present_bit: 1u64 << val_bits,
                        header,
                    })
                } else {
                    Some(Classified::DirectScalar { bits: val_bits, val_mask, header })
                }
            }
            TypeDefKind::Variant(ctors)
                if !ctors.is_empty()
                    && id.0 < (1 << 24)
                    && ctors.iter().all(|c| c.fields.is_empty()) =>
            {
                let val_bits = bits_for_count(ctors.len());
                if val_bits > 30 {
                    return None;
                }
                let val_mask = (1u64 << val_bits) - 1;
                let header = ((Tag::Ctor as u64) << TAG_SHIFT) | (u64::from(id.0) << 32);
                if optional {
                    Some(Classified::OptScalar {
                        bits: val_bits + 1,
                        val_mask,
                        present_bit: 1u64 << val_bits,
                        header,
                    })
                } else {
                    Some(Classified::DirectScalar { bits: val_bits, val_mask, header })
                }
            }
            _ => None,
        },
        Type::Set(elem_ty) => match program.ty(*elem_ty) {
            Type::Def(id) if id.0 < (1 << 24) => match &program.def(*id).kind {
                TypeDefKind::Atoms(atoms) if !atoms.is_empty() => {
                    let n = atoms.len();
                    let header =
                        ((Tag::SmallAtomSet as u64) << TAG_SHIFT) | (u64::from(id.0) << 32);
                    if optional && n <= 31 {
                        let val_mask = (1u64 << n) - 1;
                        Some(Classified::OptSet {
                            bits: (n + 1) as u8,
                            val_mask,
                            present_bit: 1u64 << n,
                            header,
                        })
                    } else if !optional && n <= 32 {
                        let val_mask = if n == 32 { u32::MAX as u64 } else { (1u64 << n) - 1 };
                        Some(Classified::DirectSet { bits: n as u8, val_mask, header })
                    } else {
                        None
                    }
                }
                TypeDefKind::Variant(ctors)
                    if !ctors.is_empty() && ctors.iter().all(|c| c.fields.is_empty()) =>
                {
                    let n = ctors.len();
                    let header =
                        ((Tag::SmallCtorSet as u64) << TAG_SHIFT) | (u64::from(id.0) << 32);
                    if optional && n <= 31 {
                        let val_mask = (1u64 << n) - 1;
                        Some(Classified::OptSet {
                            bits: (n + 1) as u8,
                            val_mask,
                            present_bit: 1u64 << n,
                            header,
                        })
                    } else if !optional && n <= 32 {
                        let val_mask = if n == 32 { u32::MAX as u64 } else { (1u64 << n) - 1 };
                        Some(Classified::DirectSet { bits: n as u8, val_mask, header })
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// The sign bit of a small integer's payload. With it flipped, small integers' words are in the
/// integers' order, and words of the other tags stay in theirs.
const SIGN: u64 = 1 << (TAG_SHIFT - 1);

/// `len` consecutive words, in the order of their bits with [`SIGN`] flipped, all with one tag.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Run {
    /// The first word's bits, with `SIGN` flipped.
    base: u64,
    len: u64,
}

impl Run {
    /// No word is in it.
    const NONE: Run = Run { base: 0, len: 0 };

    fn new(first: Word, len: u64) -> Run {
        Run { base: first.raw() ^ SIGN, len }
    }

    fn is_absent(self) -> bool {
        self.word(0) == Word::ABSENT
    }

    fn tag(self) -> usize {
        (self.base >> TAG_SHIFT) as usize
    }

    /// How far `w` is from the run's first word, and whether it is in the run.
    #[inline(always)]
    fn place(self, w: Word) -> (u64, bool) {
        let place = (w.raw() ^ SIGN).wrapping_sub(self.base);
        (place, place < self.len)
    }

    #[inline(always)]
    fn word(self, place: u64) -> Word {
        Word::from_bits(self.base.wrapping_add(place) ^ SIGN)
    }
}

/// The most runs a slot's words may be in, each with a tag of its own.
const MAX_RUNS: usize = 4;
/// A code wider than this isn't worth its time: its slot stays a whole word.
const MAX_CODE_BITS: u32 = 48;
/// Maximum weighted run-packing work per generated state (`singles + optionals + 2 * unions`).
///
/// Run-packing executes on every generated state before seen-set lookup, including duplicates.
/// Compact models (`Philosophers7`, `MCBoulanger`, `MCBakery`) have <= ~15 simple run slots and
/// keep full run-packing for 60–66% RSS savings, while wide run/union-heavy models (such as
/// `MCbtree` with ~87 run slots, ~78 of them multi-run unions) spend more time packing
/// duplicates than they save hashing raw words, so they fall back to bit-field-only or unpacked
/// storage.
const MAX_RUN_WORK: usize = 48;

fn run_work(run_slots: &[(Vec<Run>, Vec<u16>)]) -> usize {
    run_slots
        .iter()
        .map(|(runs, slots)| {
            let weight = match runs[..] {
                [_] => 1,
                [absent, _] if absent.is_absent() => 1,
                _ => 2,
            };
            weight * slots.len()
        })
        .sum()
}

/// Where a slot's code is: from bit `shift` of word `word`, going on in word `next` if it
/// straddles two. If it doesn't, `next` is `word`, so that reading it takes no branch.
#[derive(Clone, Copy, Debug)]
struct Place {
    slot: u16,
    shift: u8,
    /// Whether the code reaches the end of `word`.
    last: bool,
    word: u32,
    next: u32,
    mask: u64,
}

impl Place {
    /// The slot's word.
    ///
    /// # Safety
    /// `state` must have all of the packer's `vars` slots.
    #[inline(always)]
    unsafe fn read(&self, state: &[Word]) -> Word {
        // SAFETY: `slot < vars <= state.len()`.
        unsafe { *state.get_unchecked(self.slot as usize) }
    }

    /// Sets the slot to the word that `word` gives for its code.
    ///
    /// # Safety
    /// `packed` must have all of the packer's `packed_words`, and `state` all of its `vars`.
    #[inline(always)]
    unsafe fn write(&self, packed: &[Word], state: &mut [Word], word: impl Fn(u64) -> Word) {
        // SAFETY: `word <= next < bit_words <= packed.len()`.
        let (low, high) = unsafe {
            (packed.get_unchecked(self.word as usize), packed.get_unchecked(self.next as usize))
        };
        // What `high` adds is outside the mask if the code doesn't straddle.
        let code = (low.raw() >> self.shift) | ((high.raw() << 1) << (63 - self.shift));
        // SAFETY: `slot < vars <= state.len()`.
        unsafe { *state.get_unchecked_mut(self.slot as usize) = word(code & self.mask) };
    }
}

/// Writes codes in the order of their places, each word once.
struct Codes<'a> {
    out: &'a mut [Word],
    word: usize,
    bits: u64,
}

impl Codes<'_> {
    #[inline(always)]
    fn put(&mut self, at: &Place, code: u64) {
        self.bits |= code << at.shift;
        if at.last {
            self.out[self.word] = Word::from_bits(self.bits);
            self.word += 1;
            // Zero if the code doesn't straddle.
            self.bits = (code >> 1) >> (63 - at.shift);
        }
    }
}

/// The codes of a slot whose words are in several runs. Run `k`'s codes start at `starts[k]`.
#[derive(Clone, Debug)]
struct Union {
    /// The run with each tag, or `MAX_RUNS`, which has no words.
    by_tag: [u8; 32],
    runs: [Run; MAX_RUNS + 1],
    /// Past the last run, more than any code.
    starts: [u64; MAX_RUNS],
}

impl Union {
    fn new(given: &[Run]) -> Union {
        let mut by_tag = [MAX_RUNS as u8; 32];
        let mut runs = [Run::NONE; MAX_RUNS + 1];
        let mut starts = [u64::MAX; MAX_RUNS];
        let mut start = 0;
        for (k, run) in given.iter().enumerate() {
            let tag = &mut by_tag[run.tag()];
            assert_eq!(*tag, MAX_RUNS as u8, "two runs with one tag");
            *tag = k as u8;
            runs[k] = *run;
            starts[k] = start;
            start += run.len;
        }
        Union { by_tag, runs, starts }
    }

    #[inline(always)]
    fn code(&self, w: Word) -> (u64, bool) {
        let k = self.by_tag[(w.raw() >> TAG_SHIFT) as usize & 31] as usize;
        let (place, fits) = self.runs[k].place(w);
        (self.starts[k & (MAX_RUNS - 1)].wrapping_add(place), fits)
    }

    #[inline(always)]
    fn word(&self, code: u64) -> Word {
        let k = self.starts[1..].iter().map(|&start| usize::from(code >= start)).sum::<usize>();
        self.runs[k].word(code - self.starts[k])
    }
}

/// Finds the runs that a type's words are in.
struct Runs<'a> {
    program: &'a Program,
    store: &'a Store,
    consts: &'a [Word],
    /// How many ids the store can give.
    ids: u64,
}

impl Runs<'_> {
    /// The runs of the words of a slot of type `ty`, or none if it is better left whole.
    fn slot(&self, ty: Ty, optional: bool) -> Option<Vec<Run>> {
        let mut runs = if optional { vec![Run::new(Word::ABSENT, 1)] } else { Vec::new() };
        self.add(ty, &mut runs)?;
        debug_assert!(runs.len() <= MAX_RUNS);
        if runs.is_empty() {
            // A variant without constructors has no words.
            return None;
        }
        (code_bits(&runs) <= MAX_CODE_BITS).then_some(runs)
    }

    fn id(&self, tag: Tag) -> Run {
        Run::new(Word::compound(tag, 0), self.ids)
    }

    fn range(&self, ty: Ty) -> Option<(i64, i64)> {
        let Type::Range { lo, hi } = self.program.ty(ty) else { return None };
        let bound = |c: usize| self.consts.get(c).map(|w| int_of(self.store, *w));
        let (lo, hi) = (bound(lo.index())?, bound(hi.index())?);
        Word::small(lo)?;
        Word::small(hi)?;
        (lo <= hi).then_some((lo, hi))
    }

    fn add(&self, ty: Ty, runs: &mut Vec<Run>) -> Option<()> {
        match self.program.ty(ty) {
            Type::Range { .. } => {
                let (lo, hi) = self.range(ty)?;
                let len = u64::try_from(hi - lo).expect("a range's width") + 1;
                runs.push(Run::new(Word::small(lo)?, len));
            }
            Type::Char => runs.push(Run::new(Word::char('\0'), char::MAX as u64 + 1)),
            Type::Tuple(_) => runs.push(self.id(Tag::Tuple)),
            Type::Map(..) => runs.push(self.id(Tag::Map)),
            Type::Seq(_) => runs.push(self.id(Tag::Seq)),
            Type::BitVec(_) => runs.push(self.id(Tag::BitVec)),
            Type::Float(_) => runs.push(self.id(Tag::Float)),
            Type::String => runs.push(self.id(Tag::String)),
            Type::Set(element) => self.set(*element, runs)?,
            Type::Def(id) => match &self.program.def(*id).kind {
                TypeDefKind::Struct(_) => runs.push(self.id(Tag::Tuple)),
                TypeDefKind::Variant(ctors) => self.variant(id.0, ctors, runs),
                TypeDefKind::Atoms(_) | TypeDefKind::Abstract => return None,
            },
            // Any integer or rational: most of a word, or a large one's id.
            Type::Bool | Type::Int | Type::Nat | Type::Rational => return None,
        }
        Some(())
    }

    /// The runs of a set's words. Small sets of small elements are masks
    /// ([`Word::try_small_set`]), and the empty set is always `EMPTY_SET`.
    fn set(&self, element: Ty, runs: &mut Vec<Run>) -> Option<()> {
        let empty = Run::new(Word::EMPTY_SET, 1);
        match self.program.ty(element) {
            Type::Int | Type::Nat => return None,
            Type::Range { .. } => {
                let (lo, hi) = self.range(element)?;
                if lo < 0 || hi >= 56 {
                    return None;
                }
                // The empty set is the mask 0.
                runs.push(Run::new(Word::EMPTY_SET, 2 << hi));
            }
            Type::Def(id) if id.0 < (1 << 24) => {
                runs.push(empty);
                let (tag, n) = match &self.program.def(*id).kind {
                    TypeDefKind::Atoms(atoms) => (Tag::SmallAtomSet, atoms.len()),
                    TypeDefKind::Variant(ctors) => (Tag::SmallCtorSet, ctors.len()),
                    TypeDefKind::Struct(_) => (Tag::Set, 0),
                    TypeDefKind::Abstract => return None,
                };
                if tag != Tag::Set {
                    let first = Word::compound(tag, u64::from(id.0) << 32);
                    runs.push(Run::new(first, 1 << n.min(32)));
                }
                let all_small = match &self.program.def(*id).kind {
                    TypeDefKind::Variant(ctors) => ctors.iter().all(|c| c.fields.is_empty()),
                    TypeDefKind::Atoms(_) => true,
                    _ => false,
                };
                if n > 32 || !all_small {
                    runs.push(self.id(Tag::Set));
                }
            }
            _ => runs.extend([empty, self.id(Tag::Set)]),
        }
        Some(())
    }

    /// The runs of a variant's words: a constructor alone, one with a small payload in the word
    /// ([`Word::try_small_ctor1`]), and one whose payload is interned.
    fn variant(&self, ty: u32, ctors: &[spock_ir::Ctor], runs: &mut Vec<Run>) {
        if ctors.iter().any(|c| c.fields.is_empty()) {
            runs.push(Run::new(Word::ctor(ty, 0), ctors.len() as u64));
        }
        // The first and last words with a payload in them.
        let mut small: Option<(u64, u64)> = None;
        let mut interned = false;
        for (i, ctor) in ctors.iter().enumerate() {
            let [field] = ctor.fields.as_slice() else {
                interned |= !ctor.fields.is_empty();
                continue;
            };
            let (words, all) = self.payload(field.ty);
            interned |= !all;
            for payload in words.into_iter().flatten() {
                match Word::try_small_ctor1(Word::ctor(ty, i as u32), payload) {
                    Some(w) => {
                        let (lo, hi) = small.unwrap_or((w.raw(), w.raw()));
                        small = Some((lo.min(w.raw()), hi.max(w.raw())));
                    }
                    None => interned = true,
                }
            }
        }
        if let Some((lo, hi)) = small {
            runs.push(Run::new(Word::from_bits(lo), hi - lo + 1));
        }
        if interned {
            runs.push(self.id(Tag::Data));
        }
    }

    /// Payloads of type `ty` that a constructor's word can hold, those with the least and the
    /// greatest words among them, and whether a constructor's word can hold every payload.
    fn payload(&self, ty: Ty) -> (Option<[Word; 2]>, bool) {
        const LIMIT: i64 = 1 << 33;
        match self.program.ty(ty) {
            Type::Bool => (Some([Word::FALSE, Word::TRUE]), true),
            // Negative integers are above the others in a word.
            Type::Int | Type::Nat => (Some([Word::int(0), Word::int(-1)]), false),
            Type::Range { .. } => match self.range(ty) {
                Some((lo, hi)) if lo >= 0 && hi < LIMIT => {
                    (Some([Word::small(lo), Word::small(hi)].map(|w| w.expect("under 2^33"))), true)
                }
                range => (
                    Some([Word::int(0), Word::int(-1)]),
                    range.is_some_and(|(lo, hi)| lo >= -LIMIT && hi < LIMIT),
                ),
            },
            Type::Def(id) => match &self.program.def(*id).kind {
                TypeDefKind::Atoms(atoms) if !atoms.is_empty() => {
                    let last = atoms.len() as u32 - 1;
                    (Some([Word::atom(id.0, 0), Word::atom(id.0, last)]), true)
                }
                TypeDefKind::Variant(ctors) if !ctors.is_empty() => {
                    let last = ctors.len() as u32 - 1;
                    let all = ctors.iter().all(|c| c.fields.is_empty());
                    (Some([Word::ctor(id.0, 0), Word::ctor(id.0, last)]), all)
                }
                _ => (None, false),
            },
            _ => (None, false),
        }
    }
}

/// How many bits a code of `runs` takes.
fn code_bits(runs: &[Run]) -> u32 {
    let codes: u64 = runs.iter().map(|run| run.len).sum();
    (u64::BITS - (codes - 1).leading_zeros()).max(1)
}

/// Lossless type-directed packer between unpacked `state[0..vars]` and compact `SeenSet` `Word`s.
#[derive(Clone, Debug)]
pub(crate) struct StatePacker {
    pub(crate) vars: usize,
    pub(crate) bit_words: usize,
    pub(crate) packed_words: usize,
    words: Vec<WordPlan>,
    /// The slots with one run of words, those with one or `Word::ABSENT`, whose code is 0, and
    /// the others with several.
    singles: Vec<(Place, Run)>,
    optionals: Vec<(Place, Run)>,
    unions: Vec<(Union, Vec<Place>)>,
    raw_slots: Vec<u16>,
}

/// Bit 0 of the first word, when a packer has runs: the entry is a tuple's id, not codes.
const INTERNED: u64 = 1;

impl StatePacker {
    /// Builds a `StatePacker` if bit-packing strictly saves at least 2 `Word`s AND at least 25%
    /// of state width (`packed_words + 2 <= vars && packed_words * 4 <= vars * 3`).
    /// Returns `None` otherwise so tiny or mostly-raw states pay zero packing overhead.
    ///
    /// `consts` are the constants' values, in `store`, which has `writers` writers.
    pub(crate) fn new(
        program: &Program,
        layout: &Layout,
        store: &Store,
        consts: &[Word],
        writers: usize,
    ) -> Option<Self> {
        let vars = layout.slots;
        if vars < 3 || vars > u16::MAX as usize {
            return None;
        }
        let find = Runs { program, store, consts, ids: (writers as u64) << WRITER_SHIFT };
        let mut words: Vec<WordPlan> = Vec::new();
        // The slots with runs, those with the same runs together.
        let mut run_slots: Vec<(Vec<Run>, Vec<u16>)> = Vec::new();
        let mut raw_slots = Vec::new();
        let mut cur_shift: u8 = 0;

        let push_plan = |words: &mut Vec<WordPlan>, cur_shift: &mut u8, bits: u8| -> (usize, u8) {
            if words.is_empty() || *cur_shift + bits > 64 {
                words.push(WordPlan::default());
                *cur_shift = 0;
            }
            let w = words.len() - 1;
            let sh = *cur_shift;
            *cur_shift += bits;
            (w, sh)
        };

        // Each field's first slot, how many it has, and their type.
        let fields = program.state_fields().iter().zip(&layout.fields).map(|(field, fl)| {
            let (slot_ty, optional, count) = match (fl.keys, program.ty(field.ty)) {
                (Some(dom), Type::Map(_, val_ty)) => {
                    (*val_ty, true, layout.domains[dom as usize].keys.len())
                }
                _ => (field.ty, false, 1),
            };
            (fl.slot as usize, count, slot_ty, optional)
        });
        for (base, count, slot_ty, optional) in fields.clone() {
            if classify_slot(program, slot_ty, optional).is_none()
                && let Some(runs) = find.slot(slot_ty, optional)
            {
                let slots = (base..base + count).map(|slot| slot as u16);
                match run_slots.iter_mut().find(|(same, _)| *same == runs) {
                    Some((_, with)) => with.extend(slots),
                    None => run_slots.push((runs, slots.collect())),
                }
            }
        }
        let use_runs = !run_slots.is_empty() && run_work(&run_slots) <= MAX_RUN_WORK;
        if use_runs {
            // Its first bit is `INTERNED`.
            words.push(WordPlan::default());
            cur_shift = 1;
        } else {
            run_slots.clear();
        }

        for (base, count, slot_ty, optional) in fields {
            if let Some(cls) = classify_slot(program, slot_ty, optional) {
                for k in 0..count {
                    let slot = (base + k) as u16;
                    match cls {
                        Classified::DirectScalar { bits, val_mask, header } => {
                            let (w, shift) = push_plan(&mut words, &mut cur_shift, bits);
                            words[w].direct_scalars.push(DirectScalar {
                                slot,
                                shift,
                                val_mask,
                                header,
                            });
                        }
                        Classified::DirectSet { bits, val_mask, header } => {
                            let (w, shift) = push_plan(&mut words, &mut cur_shift, bits);
                            words[w].direct_sets.push(DirectSet { slot, shift, val_mask, header });
                        }
                        Classified::OptScalar { bits, val_mask, present_bit, header } => {
                            let (w, shift) = push_plan(&mut words, &mut cur_shift, bits);
                            words[w].opt_scalars.push(OptScalar {
                                slot,
                                shift,
                                val_mask,
                                present_bit,
                                header,
                            });
                        }
                        Classified::OptSet { bits, val_mask, present_bit, header } => {
                            let (w, shift) = push_plan(&mut words, &mut cur_shift, bits);
                            words[w].opt_sets.push(OptSet {
                                slot,
                                shift,
                                val_mask,
                                present_bit,
                                header,
                            });
                        }
                    }
                }
            } else if !use_runs || find.slot(slot_ty, optional).is_none() {
                for k in 0..count {
                    raw_slots.push((base + k) as u16);
                }
            }
        }

        if words.is_empty() {
            return None;
        }
        // The codes of runs follow the other fields' bits.
        let mut bit = 64 * (words.len() - 1) + usize::from(cur_shift);
        let mut singles = Vec::new();
        let mut optionals = Vec::new();
        let mut unions = Vec::new();
        // In the order `pack_runs` writes them.
        run_slots.sort_by_key(|(runs, _)| match runs[..] {
            [_] => 0,
            [absent, _] if absent.is_absent() => 1,
            _ => 2,
        });
        for (runs, slots) in run_slots {
            let bits = code_bits(&runs) as usize;
            let places = slots.into_iter().map(|slot| {
                let at = Place {
                    slot,
                    shift: (bit % 64) as u8,
                    last: bit % 64 + bits >= 64,
                    word: (bit / 64) as u32,
                    next: ((bit + bits - 1) / 64) as u32,
                    mask: (1 << bits) - 1,
                };
                bit += bits;
                at
            });
            match runs[..] {
                [run] => singles.extend(places.map(|at| (at, run))),
                [absent, run] if absent.is_absent() => {
                    optionals.extend(places.map(|at| (at, run)));
                }
                _ => unions.push((Union::new(&runs), places.collect())),
            }
        }
        let bit_words = bit.div_ceil(64);
        // pack_runs starts in the last initialized word. When direct fields
        // fill it exactly, initialize the first code word with zero instead.
        if cur_shift == 64 && bit_words > words.len() {
            words.push(WordPlan::default());
        }
        let packed_words = bit_words + raw_slots.len();
        if packed_words + 2 > vars || packed_words * 4 > vars * 3 {
            return None;
        }
        Some(StatePacker {
            vars,
            bit_words,
            packed_words,
            words,
            singles,
            optionals,
            unions,
            raw_slots,
        })
    }

    fn has_runs(&self) -> bool {
        !(self.singles.is_empty() && self.optionals.is_empty() && self.unions.is_empty())
    }

    /// Packs `state[..self.vars]` into `out[..self.packed_words]` with zero per-slot branches.
    #[inline]
    pub(crate) fn pack(&self, heap: &mut Heap, state: &[Word], out: &mut [Word]) {
        assert!(state.len() >= self.vars && out.len() >= self.packed_words);
        let absent = Word::ABSENT.raw();
        for (wi, plan) in self.words.iter().enumerate() {
            let mut acc = 0u64;
            for f in &plan.direct_scalars {
                // SAFETY: `f.slot < self.vars <= state.len()`.
                let w = unsafe { state.get_unchecked(f.slot as usize) }.raw();
                acc |= (w & f.val_mask) << f.shift;
            }
            for f in &plan.direct_sets {
                // SAFETY: `f.slot < self.vars <= state.len()`.
                let w = unsafe { state.get_unchecked(f.slot as usize) }.raw();
                acc |= (w & f.val_mask) << f.shift;
            }
            for f in &plan.opt_scalars {
                // SAFETY: `f.slot < self.vars <= state.len()`.
                let w = unsafe { state.get_unchecked(f.slot as usize) }.raw();
                let code = if w == absent { 0 } else { (w & f.val_mask) | f.present_bit };
                acc |= code << f.shift;
            }
            for f in &plan.opt_sets {
                // SAFETY: `f.slot < self.vars <= state.len()`.
                let w = unsafe { state.get_unchecked(f.slot as usize) }.raw();
                let code = if w == absent { 0 } else { (w & f.val_mask) | f.present_bit };
                acc |= code << f.shift;
            }
            // SAFETY: `wi < self.bit_words <= self.packed_words <= out.len()`.
            unsafe { *out.get_unchecked_mut(wi) = Word::from_bits(acc) };
        }
        // SAFETY: `state.len() >= self.vars`.
        if self.has_runs() && !unsafe { self.pack_runs(state, out) } {
            return self.pack_interned(heap, state, out);
        }
        let base = self.bit_words;
        for (i, &slot) in self.raw_slots.iter().enumerate() {
            // SAFETY: `slot < self.vars <= state.len()` and `base + i < self.packed_words <= out.len()`.
            unsafe {
                *out.get_unchecked_mut(base + i) = *state.get_unchecked(slot as usize);
            }
        }
    }

    /// Adds the codes of the slots with runs, or returns false if a word isn't in its runs.
    ///
    /// # Safety
    /// `state` must have all `vars` slots.
    #[inline]
    unsafe fn pack_runs(&self, state: &[Word], out: &mut [Word]) -> bool {
        // The first codes may share a word with the other fields' bits.
        let word = self.words.len() - 1;
        let mut codes = Codes { bits: out[word].raw(), out, word };
        let mut fits = true;
        for (at, run) in &self.singles {
            // SAFETY: the caller's.
            let (code, fit) = run.place(unsafe { at.read(state) });
            fits &= fit;
            codes.put(at, code);
        }
        for (at, run) in &self.optionals {
            // SAFETY: the caller's.
            let w = unsafe { at.read(state) };
            let (place, fit) = run.place(w);
            let absent = w == Word::ABSENT;
            fits &= fit | absent;
            codes.put(at, if absent { 0 } else { place.wrapping_add(1) });
        }
        for (union, places) in &self.unions {
            for at in places {
                // SAFETY: the caller's.
                let (code, fit) = union.code(unsafe { at.read(state) });
                fits &= fit;
                codes.put(at, code);
            }
        }
        if codes.word < self.bit_words {
            codes.out[codes.word] = Word::from_bits(codes.bits);
        }
        fits
    }

    /// Packs a state with a word that isn't in its type's runs.
    #[cold]
    #[inline(never)]
    fn pack_interned(&self, heap: &mut Heap, state: &[Word], out: &mut [Word]) {
        let id = heap.intern_raw(Kind::Tuple, &state[..self.vars]).id();
        out[..self.packed_words].fill(Word::from_bits(0));
        out[0] = Word::from_bits(id << 1 | INTERNED);
    }

    #[cold]
    #[inline(never)]
    fn unpack_interned(&self, store: &Store, packed: &[Word], out: &mut [Word]) {
        let state = store.words(Word::compound(Tag::Tuple, packed[0].raw() >> 1));
        out[..self.vars].copy_from_slice(state);
    }

    /// Unpacks `packed[..self.packed_words]` into `out[..self.vars]`.
    #[inline]
    pub(crate) fn unpack(&self, store: &Store, packed: &[Word], out: &mut [Word]) {
        assert!(packed.len() >= self.packed_words && out.len() >= self.vars);
        if self.has_runs() {
            if packed[0].raw() & INTERNED != 0 {
                return self.unpack_interned(store, packed, out);
            }
            for (at, run) in &self.singles {
                // SAFETY: `packed` and `out` have the lengths asserted above.
                unsafe { at.write(packed, out, |code| run.word(code)) };
            }
            for (at, run) in &self.optionals {
                let word = |code: u64| {
                    let present = run.word(code.wrapping_sub(1));
                    if code == 0 { Word::ABSENT } else { present }
                };
                // SAFETY: as above.
                unsafe { at.write(packed, out, word) };
            }
            for (union, places) in &self.unions {
                for at in places {
                    // SAFETY: as above.
                    unsafe { at.write(packed, out, |code| union.word(code)) };
                }
            }
        }
        let empty = Word::EMPTY_SET;
        let absent = Word::ABSENT;
        for (wi, plan) in self.words.iter().enumerate() {
            // SAFETY: `wi < self.bit_words <= self.packed_words <= packed.len()`.
            let word = unsafe { packed.get_unchecked(wi) }.raw();
            for f in &plan.direct_scalars {
                let code = (word >> f.shift) & f.val_mask;
                // SAFETY: `f.slot < self.vars <= out.len()`.
                unsafe {
                    *out.get_unchecked_mut(f.slot as usize) = Word::from_bits(f.header | code)
                };
            }
            for f in &plan.direct_sets {
                let mask = (word >> f.shift) & f.val_mask;
                let w = if mask == 0 { empty } else { Word::from_bits(f.header | mask) };
                // SAFETY: `f.slot < self.vars <= out.len()`.
                unsafe { *out.get_unchecked_mut(f.slot as usize) = w };
            }
            for f in &plan.opt_scalars {
                let bits = word >> f.shift;
                let w = if (bits & f.present_bit) == 0 {
                    absent
                } else {
                    Word::from_bits(f.header | (bits & f.val_mask))
                };
                // SAFETY: `f.slot < self.vars <= out.len()`.
                unsafe { *out.get_unchecked_mut(f.slot as usize) = w };
            }
            for f in &plan.opt_sets {
                let bits = word >> f.shift;
                let w = if (bits & f.present_bit) == 0 {
                    absent
                } else {
                    let mask = bits & f.val_mask;
                    if mask == 0 { empty } else { Word::from_bits(f.header | mask) }
                };
                // SAFETY: `f.slot < self.vars <= out.len()`.
                unsafe { *out.get_unchecked_mut(f.slot as usize) = w };
            }
        }
        let base = self.bit_words;
        for (i, &slot) in self.raw_slots.iter().enumerate() {
            // SAFETY: `slot < self.vars <= out.len()` and `base + i < self.packed_words <= packed.len()`.
            unsafe {
                *out.get_unchecked_mut(slot as usize) = *packed.get_unchecked(base + i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use spock_ir::bitvec::{BitVec, BitVecType, IntWidth, Signedness};

    use super::*;
    use crate::{layout::Layout, word::Word};

    #[test]
    fn hybrid_packer_roundtrips_bool_atom_variant_smallset_opt_and_raw() {
        let src = r#"
            type Node;
            type Phase = | Idle | Busy | Done;
            struct State {
                flag: Bool,
                leader: Node,
                phase: Phase,
                voted: Set<Node>,
                phases: Set<Phase>,
                by_node: Map<Node, Phase>,
                counter: Int,
            }
            impl State {
                action init() -> State {
                    State {
                        flag: false,
                        leader: choose n: Node { true },
                        phase: Idle,
                        voted: {},
                        phases: {},
                        by_node: { n -> Idle for n: Node },
                        counter: 0,
                    }
                }
                action next(self) -> State { self }
            }
            model m {
                type Node = {n1, n2, n3};
                init = State::init;
                next = State::next;
            }
        "#;
        let program = spock_types::load("pack_test.spock", src, None).unwrap();
        let store = crate::store::Store::new(10, 1);
        let mut heap = crate::rt::Heap::new(store.writer(0));
        let layout = Layout::new(&program, &mut heap, &[]);
        let packer =
            StatePacker::new(&program, &layout, &store, &[], 1).expect("packer should activate");
        assert!(
            packer.packed_words < layout.slots,
            "expected packed_words ({}) < vars ({})",
            packer.packed_words,
            layout.slots
        );
        assert_eq!(packer.bit_words, 1, "all 8 small slots fit in 1 u64 word");
        assert_eq!(packer.packed_words, 2, "1 packed bit word + 1 raw counter word");

        let node_ty = program.types.iter().position(|d| d.name == "Node").unwrap() as u32;
        let phase_ty = program.types.iter().position(|d| d.name == "Phase").unwrap() as u32;

        let mut state = vec![Word::FALSE; layout.slots];
        state[layout.fields[0].slot as usize] = Word::TRUE;
        state[layout.fields[1].slot as usize] = Word::atom(node_ty, 2);
        state[layout.fields[2].slot as usize] = Word::ctor(phase_ty, 1);
        state[layout.fields[3].slot as usize] = Word::small_atom_set(node_ty, 0b101);
        state[layout.fields[4].slot as usize] = Word::EMPTY_SET;
        let map_base = layout.fields[5].slot as usize;
        state[map_base] = Word::ABSENT;
        state[map_base + 1] = Word::ctor(phase_ty, 0);
        state[map_base + 2] = Word::ctor(phase_ty, 2);
        state[layout.fields[6].slot as usize] = Word::int(42);

        let mut packed = vec![Word::FALSE; packer.packed_words];
        packer.pack(&mut heap, &state, &mut packed);

        let mut unpacked = vec![Word::FALSE; layout.slots];
        packer.unpack(&store, &packed, &mut unpacked);
        assert_eq!(unpacked, state, "pack -> unpack must be an exact bijection");

        // Flip every slot and verify empty->nonempty and absent->present transitions round-trip.
        state[layout.fields[0].slot as usize] = Word::FALSE;
        state[layout.fields[3].slot as usize] = Word::EMPTY_SET;
        state[layout.fields[4].slot as usize] = Word::small_ctor_set(phase_ty, 0b111);
        state[map_base] = Word::ctor(phase_ty, 1);
        state[map_base + 2] = Word::ABSENT;
        state[layout.fields[6].slot as usize] = Word::int(-99);

        packer.pack(&mut heap, &state, &mut packed);
        packer.unpack(&store, &packed, &mut unpacked);
        assert_eq!(unpacked, state);
    }

    /// Packs and unpacks states of `fields`, whose slots `states` gives in turn, and says for
    /// each whether it was stored as codes. Distinct states must have distinct entries.
    fn roundtrip(
        types: &str,
        fields: &str,
        writers: usize,
        states: impl Fn(&mut Heap, &dyn Fn(&str) -> u32) -> Vec<Vec<Word>>,
    ) -> (StatePacker, Vec<bool>) {
        let src = format!(
            "{types}
             const N: Int;
             struct State {{ {fields} }}
             impl State {{
                 action init() -> State {{ let none: Set<State> = {{}}; choose s in none {{ true }} }}
                 action next(self) -> State {{ self }}
             }}
             model m {{ const N = 5; init = State::init; next = State::next; }}"
        );
        let program = spock_types::load("pack_test.spock", &src, None)
            .unwrap_or_else(|d| panic!("{}", d.render("pack_test.spock", &src)));
        let store = Store::new(10, writers);
        let mut heap = Heap::new(store.writer(writers - 1));
        let compiled =
            crate::compile::compile(&program, &[], &[], &mut heap, crate::Backend::Vm, false, None)
                .unwrap();
        let layout = &compiled.code.layout;
        let packer = StatePacker::new(&program, layout, &store, &compiled.consts, writers)
            .expect("the packer should activate");
        let ty = |name: &str| program.types.iter().position(|d| d.name == name).unwrap() as u32;
        let mut seen: Vec<(Vec<Word>, Vec<Word>)> = Vec::new();
        let mut coded = Vec::new();
        for state in states(&mut heap, &ty) {
            assert_eq!(state.len(), layout.slots, "a word for each slot");
            // What was in the buffers before must not matter.
            let mut packed = vec![Word::from_bits(u64::MAX); packer.packed_words];
            packer.pack(&mut heap, &state, &mut packed);
            let mut unpacked = vec![Word::from_bits(u64::MAX); layout.slots];
            packer.unpack(&store, &packed, &mut unpacked);
            assert_eq!(unpacked, state);
            coded.push(packed[0].raw() & INTERNED == 0);
            for (other, entry) in &seen {
                assert_eq!(*other == state, *entry == packed, "{other:?} and {state:?}");
            }
            seen.push((state, packed));
        }
        (packer, coded)
    }

    #[test]
    fn range_codes_after_direct_slots_roundtrip_across_word_boundaries() {
        for n in [62, 63, 64, 127] {
            let mut fields: String = (0..n).map(|i| format!("b{i}: Bool, ")).collect();
            fields.push_str("counter: 0..=N");
            let (_, coded) = roundtrip("", &fields, 1, |_, _| {
                [0, 1, 5, 6]
                    .into_iter()
                    .map(|i| {
                        let mut state = vec![Word::FALSE; n];
                        state.push(Word::int(i));
                        state
                    })
                    .collect()
            });
            assert_eq!(coded, [true, true, true, false], "{n} direct slots");
        }
    }

    #[test]
    fn a_range_update_after_a_full_word_reaches_the_violating_state() {
        // The interned marker and 63 booleans fill one word. If the code
        // for 2 is ORed into that word, it aliases the already true b0.
        let fields: String = (0..63).map(|i| format!("b{i}: Bool, ")).collect();
        let init: String = (0..63).map(|i| format!("b{i}: {}, ", i == 0)).collect();
        let src = format!(
            "const N: Int;
             struct State {{ {fields} counter: 0..=N }}
             impl State {{
                 action init() -> State {{ State {{ {init} counter: 0 }} }}
                 action next(self) -> State {{ Self {{ ..self, counter: 2 }} }}
                 fn safe(self) -> Bool {{ self.counter != 2 }}
             }}
             model m {{ const N = 5; init = State::init; next = State::next;
                        invariants = [State::safe]; }}"
        );
        let program = spock_types::load("boundary.spock", &src, None)
            .unwrap_or_else(|d| panic!("{}", d.render("boundary.spock", &src)));
        let report =
            crate::check(&program, &crate::Options { workers: 1, ..crate::Options::exact() });
        assert!(
            matches!(&report.outcome, crate::Outcome::InvariantViolated { name, trace }
            if name == "State::safe" && trace.len() == 2),
            "{report:?}"
        );
        assert_eq!((report.distinct, report.generated), (2, 2));
    }

    #[test]
    fn ranges_pack_by_their_place_in_the_range() {
        let small = |n| Word::small(n).unwrap();
        let (packer, coded) =
            roundtrip("", "a: -3..=4, b: 0..=N, c: 7..=7, d: -1000000..=1000000", 1, |_, _| {
                let mut states = Vec::new();
                for a in -3..=4 {
                    for b in 0..=5 {
                        for d in [-1_000_000, -1, 0, 1, 1_000_000] {
                            states.push([a, b, 7, d].map(small).to_vec());
                        }
                    }
                }
                states
            });
        assert_eq!((packer.packed_words, packer.singles.len()), (1, 4));
        assert!(coded.iter().all(|c| *c));
    }

    #[test]
    fn integers_outside_their_range_stay_exact() {
        let small = |n| Word::small(n).unwrap();
        let (_, coded) = roundtrip("", "a: -3..=4, b: 0..=N, c: 0..=1", 1, |heap, _| {
            let mut states = vec![[0, 0, 0].map(small).to_vec()];
            for out in [-4, 5, 1 << 40, -(1 << 40), crate::word::SMALL_MAX] {
                states.push([out, 0, 0].map(small).to_vec());
                states.push([out, 0, 1].map(small).to_vec());
                states.push([0, if out == 5 { 6 } else { out }, 0].map(small).to_vec());
            }
            let big = heap.int(i64::MAX);
            states.push(vec![big, small(0), small(0)]);
            states
        });
        assert!(coded[0] && coded[1..].iter().all(|c| !c), "{coded:?}");
    }

    #[test]
    fn interned_values_pack_by_id_across_words() {
        let i32_ty = BitVecType { signedness: Signedness::Signed, width: IntWidth::W32 };
        // The last writer of 9 has ids of 40 bits.
        let (packer, coded) = roundtrip(
            "struct P { x: Int, y: Int }",
            "a: P, b: (Int, Int), c: Seq<Int>, d: Set<P>, e: Map<Int, Int>, f: String,
             g: Bool, h: 0..=100, i: i32, j: Int",
            9,
            |heap, _| {
                (0..=200)
                    .map(|n| {
                        let [x, y] = [Word::int(n), Word::int(n / 2)];
                        let p = heap.tuple(&[x, y]);
                        vec![
                            p,
                            heap.tuple(&[y, x]),
                            heap.seq(&[x][..(n % 2) as usize]),
                            if n % 3 == 0 { Word::EMPTY_SET } else { heap.set(&mut vec![p]) },
                            heap.map(&mut [(x, y)][..(n % 2) as usize]).unwrap(),
                            heap.string(&n.to_string()),
                            Word::bool(n % 5 == 0),
                            Word::int(n % 101),
                            heap.bitvec(BitVec::from_int(i32_ty, i128::from(n)).unwrap()),
                            Word::int(-n),
                        ]
                    })
                    .collect()
            },
        );
        assert!(coded.iter().all(|c| *c), "{coded:?}");
        assert_eq!(packer.raw_slots.len(), 1, "only the Int stays whole");
        assert!(packer.singles.iter().any(|(at, _)| at.word != at.next), "a code straddles");
        assert_eq!(packer.packed_words, 6);
    }

    #[test]
    fn variants_and_sets_pack_in_each_of_their_forms() {
        let (packer, coded) = roundtrip(
            "type Node = | N1 | N2 | N3;
             type Msg = | Nil | Ask(Node) | Num(0..=9) | Any(Int) | Two(Int, Int);",
            "a: Msg, b: Set<0..=N>, c: Set<Msg>, d: Map<Node, Msg>, e: Map<Node, 0..=N>",
            2,
            |heap, ty| {
                let (node, msg) = (ty("Node"), ty("Msg"));
                let n = Word::ctor(node, 2);
                let mut msgs = vec![Word::ctor(msg, 0)];
                for (ctor, payload) in [
                    (1, n),
                    (2, Word::int(0)),
                    (2, Word::int(9)),
                    (3, Word::int(-1)),
                    (3, Word::int(7)),
                    (3, Word::small(1 << 40).unwrap()),
                ] {
                    msgs.push(heap.data(Word::ctor(msg, ctor), &[payload]));
                }
                msgs.push(heap.data(Word::ctor(msg, 4), &[Word::int(1), Word::int(2)]));
                let mut states = Vec::new();
                for (i, &m) in msgs.iter().enumerate() {
                    for mask in [0, 1, 0b100001, 0b111111] {
                        let k = Word::int(i as i32 % 6);
                        states.push(vec![
                            m,
                            Word::small_int_set(mask),
                            heap.set(&mut msgs[..i].to_vec()),
                            Word::ABSENT,
                            m,
                            msgs[0],
                            Word::ABSENT,
                            k,
                            Word::int(5),
                        ]);
                    }
                }
                states
            },
        );
        assert!(coded.iter().all(|c| *c), "{coded:?}");
        assert!(packer.raw_slots.is_empty());
        let unions: usize = packer.unions.iter().map(|(_, places)| places.len()).sum();
        assert_eq!(unions + packer.optionals.len(), 8, "all but the set of a range");
    }

    fn with_packer(
        types: &str,
        fields: &str,
        writers: usize,
        check: impl FnOnce(&Program, &Store, &mut Heap<'_>, &Layout, Option<StatePacker>),
    ) {
        let src = format!(
            "{types}
             struct State {{ {fields} }}
             impl State {{
                 action init() -> State {{ let none: Set<State> = {{}}; choose s in none {{ true }} }}
                 action next(self) -> State {{ self }}
             }}
             model m {{ init = State::init; next = State::next; }}"
        );
        let program = spock_types::load("pack_cost_test.spock", &src, None)
            .unwrap_or_else(|d| panic!("{}", d.render("pack_cost_test.spock", &src)));
        let store = Store::new(10, writers);
        let mut heap = Heap::new(store.writer(writers - 1));
        let compiled =
            crate::compile::compile(&program, &[], &[], &mut heap, crate::Backend::Vm, false, None)
                .unwrap();
        let layout = &compiled.code.layout;
        let packer = StatePacker::new(&program, layout, &store, &compiled.consts, writers);
        check(&program, &store, &mut heap, layout, packer);
    }

    #[test]
    fn wide_run_heavy_state_skips_run_packing() {
        // 30 union slots (`Map<1..=30, Opt>` -> 60 weighted run work > MAX_RUN_WORK)
        // plus 2 Bool slots: run-packing is rejected and bit-fields alone save < 25%,
        // so the packer stays off (unpacked, matching `main`).
        with_packer(
            "type Opt = | None | Some(1..=30);",
            "a: Map<1..=30, Opt>, flag1: Bool, flag2: Bool",
            1,
            |_, _, _, layout, packer| {
                assert_eq!(layout.slots, 32);
                assert!(packer.is_none(), "wide union-heavy state must skip run packing");
            },
        );
    }

    #[test]
    fn run_work_boundary_48_packs_and_49_skips() {
        // 24 union slots => weighted run_work == 48 (inclusive MAX_RUN_WORK) -> packs with runs.
        with_packer(
            "type Opt = | None | Some(1..=24);",
            "a: Map<1..=24, Opt>",
            1,
            |_, _, _, layout, packer| {
                assert_eq!(layout.slots, 24);
                let packer = packer.expect("run_work == 48 must keep run packing");
                assert!(packer.has_runs());
            },
        );
        // 24 union slots + 1 single range => weighted run_work == 49 (> MAX_RUN_WORK) -> skips.
        with_packer(
            "type Opt = | None | Some(1..=24);",
            "a: Map<1..=24, Opt>, extra: 0..=10",
            1,
            |_, _, _, layout, packer| {
                assert_eq!(layout.slots, 25);
                assert!(packer.is_none(), "run_work == 49 must skip run packing");
            },
        );
    }

    #[test]
    fn wide_run_heavy_state_falls_back_to_bit_fields() {
        // 30 union slots (60 weighted run work > MAX_RUN_WORK) plus 20 Bool slots:
        // run-packing is rejected, but Tier-1 bit-field packing still compresses 50 -> 31 words
        // (>= 25% savings) with zero run overhead and lossless roundtrip.
        with_packer(
            "type Opt = | None | Some(1..=30);",
            "a: Map<1..=30, Opt>, flags: Map<1..=20, Bool>",
            1,
            |program, store, heap, layout, packer| {
                let packer = packer.expect("Tier-1 bit-field fallback should activate");
                assert!(!packer.has_runs(), "run packing must be disabled above MAX_RUN_WORK");
                assert_eq!(packer.raw_slots.len(), 30);
                assert_eq!(packer.packed_words, 31);

                let opt_ty = program.types.iter().position(|d| d.name == "Opt").unwrap() as u32;
                let mut state = vec![Word::ABSENT; layout.slots];
                for (i, slot) in state.iter_mut().enumerate().take(30) {
                    *slot = if i % 2 == 0 {
                        Word::ctor(opt_ty, 0)
                    } else {
                        heap.data(Word::ctor(opt_ty, 1), &[Word::int(i as i32 + 1)])
                    };
                }
                for (i, slot) in state[30..50].iter_mut().enumerate() {
                    *slot = Word::bool(i % 3 == 0);
                }
                let mut packed = vec![Word::FALSE; packer.packed_words];
                packer.pack(heap, &state, &mut packed);
                let mut unpacked = vec![Word::FALSE; layout.slots];
                packer.unpack(store, &packed, &mut unpacked);
                assert_eq!(unpacked, state);
            },
        );
    }

    #[test]
    fn compact_run_state_keeps_run_packing_and_fallback() {
        // Philosophers7-shaped state: 21 slots (7 Tier-1 + 14 optional ranges, run_work = 14)
        // packs into 1 word, and an out-of-range integer takes the interned fallback cleanly.
        with_packer(
            "type Phase = | Think | Wait | Eat;",
            "phase: Map<0..7, Phase>, owner: Map<0..7, 0..=7>, meals: Map<0..7, 0..=2>",
            1,
            |program, store, heap, layout, packer| {
                let packer = packer.expect("compact run state should pack");
                assert!(packer.has_runs());
                assert_eq!(layout.slots, 21);
                assert_eq!(packer.packed_words, 1);

                let phase_ty = program.types.iter().position(|d| d.name == "Phase").unwrap() as u32;
                let mut state = vec![Word::FALSE; layout.slots];
                for i in 0..7 {
                    state[i] = Word::ctor(phase_ty, (i % 3) as u32);
                    state[7 + i] = Word::int(i as i32);
                    state[14 + i] = Word::int((i % 3) as i32);
                }
                let mut packed = vec![Word::FALSE; packer.packed_words];
                packer.pack(heap, &state, &mut packed);
                assert_eq!(packed[0].raw() & INTERNED, 0, "in-range state packs as codes");
                let mut unpacked = vec![Word::FALSE; layout.slots];
                packer.unpack(store, &packed, &mut unpacked);
                assert_eq!(unpacked, state);

                // Push one meal count outside 0..=2 -> must take interned fallback and unpack identically.
                state[14] = Word::int(3);
                packer.pack(heap, &state, &mut packed);
                assert_ne!(
                    packed[0].raw() & INTERNED,
                    0,
                    "out-of-range state takes interned fallback"
                );
                packer.unpack(store, &packed, &mut unpacked);
                assert_eq!(unpacked, state);
            },
        );
    }
}
