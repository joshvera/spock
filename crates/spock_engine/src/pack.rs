//! Seen-set entries packed into bits (RFD0004).
//!
//! A state's slots are 64-bit words, but most hold one of few values: a slot of a range,
//! `Bool`, an atom type or a variant without payloads has a small finite domain, and a slot of
//! a set, a map, a sequence or a struct holds a store id, whose bits above the store's writers
//! are always zero. A [`Codec`] gives each slot a code of as few bits as its type allows and
//! packs a state's codes into whole `u64`s, which the seen set stores, hashes against and
//! compares in place of the state. A code is the value's word itself, or its index in the
//! slot's domain, so packing is exact: two states pack alike exactly when they are equal.
//!
//! A slot may hold a word its type doesn't predict: a range's integer outside the range, in a
//! state the search reports as outside its types (RFD0001). Such a state can't be packed. Its
//! entry is the escape bit and nothing else, and the seen set keeps its words aside
//! ([`crate::seen`]). Every other state has the escape bit clear.

use spock_ir::{Program, Type, TypeDefKind};

use crate::{
    layout::Layout,
    order::int_of,
    store::{Store, WRITER_SHIFT},
    word::{Tag, Word},
};

/// The most values a slot's domain enumerates; a larger range is stored as a whole word.
const MAX_DOMAIN: i64 = 1 << 32;

/// How a slot's word becomes its code.
#[derive(Clone, Copy, Debug)]
enum Code {
    /// The word itself, in 64 bits.
    Raw,
    /// One of `absent` (then `Word::ABSENT` is code 0), the small values `small`, and the
    /// store ids of words with the tags `compound` (at most two; `NO_TAG` pads): code
    /// `base + j * 2^id_bits + id` for the `j`th tag, where `base` follows the small values.
    Coded { absent: bool, small: Small, compound: [u64; 2], id_bits: u32 },
}

/// No tag: a word's tag is at most 255.
const NO_TAG: u64 = u64::MAX;

/// The small values of a slot, those a word holds without the store.
#[derive(Clone, Copy, Debug)]
enum Small {
    None,
    Bool,
    /// The integers `lo..lo + n`.
    Range {
        lo: i64,
        n: u64,
    },
    /// The atoms or payload-less constructors of one type: `high` is a word's high 32 bits.
    Named {
        high: u64,
        n: u64,
    },
}

impl Small {
    fn len(self) -> u64 {
        match self {
            Small::None => 0,
            Small::Bool => 2,
            Small::Range { n, .. } | Small::Named { n, .. } => n,
        }
    }

    #[inline]
    fn index(self, w: Word) -> Option<u64> {
        let i = match self {
            Small::None => return None,
            Small::Bool => return w.as_bool().map(u64::from),
            Small::Range { lo, n } => {
                let i = w.as_small()?.wrapping_sub(lo) as u64;
                return (i < n).then_some(i);
            }
            Small::Named { high, n } => {
                if w.raw() >> 32 != high {
                    return None;
                }
                let i = w.raw() & 0xffff_ffff;
                (i < n).then_some(i)?
            }
        };
        Some(i)
    }

    fn word(self, i: u64) -> Word {
        match self {
            Small::None => unreachable!("no small values"),
            Small::Bool => Word::bool(i == 1),
            Small::Range { lo, .. } => Word::small(lo + i as i64).expect("a range's integer"),
            Small::Named { high, .. } => Word::from_bits(high << 32 | i),
        }
    }
}

/// A slot's code. Most words a slot holds are of one run of words, its primary run: words
/// `base..base + n` that differ only in the payload, coded `off..off + n` in order. Packing
/// and unpacking those is a subtraction and a comparison; `code` says the rest.
#[derive(Clone, Copy, Debug)]
struct Slot {
    base: u64,
    n: u64,
    off: u64,
    code: Code,
    /// Where the code starts, in bits from the start of the entry.
    at: u32,
    bits: u32,
}

/// How a check's states pack.
#[derive(Clone, Debug)]
pub(crate) struct Codec {
    slots: Vec<Slot>,
    /// `u64`s in a packed entry.
    words: usize,
}

const TAG_SHIFT: u32 = 56;
const PAYLOAD: u64 = (1 << TAG_SHIFT) - 1;

impl Codec {
    /// The codec of `program`'s states laid out as `layout`, with `consts` the constants'
    /// values, for a store of `writers` writers. None if packing saves no word.
    pub(crate) fn new(
        program: &Program,
        layout: &Layout,
        store: &Store,
        consts: &[Word],
        writers: usize,
    ) -> Option<Codec> {
        let id_bits = WRITER_SHIFT + usize::BITS - (writers.max(2) - 1).leading_zeros();
        let mut codes = Vec::with_capacity(layout.slots);
        let fields = program.state_fields();
        for (i, (field, place)) in fields.iter().zip(&layout.fields).enumerate() {
            let (ty, absent) = match (place.keys, program.ty(field.ty)) {
                (Some(_), Type::Map(_, v)) => (*v, true),
                _ => (field.ty, false),
            };
            let code = code_of(program, store, consts, ty, absent, id_bits);
            codes.extend(std::iter::repeat_n(code, layout.width(i)));
        }
        let codec = Codec::of(codes)?;
        (codec.slots.len() == layout.slots && codec.words < layout.slots).then_some(codec)
    }

    /// The codec of states whose slots are coded `codes`, if every code fits in a word.
    fn of(codes: Vec<Code>) -> Option<Codec> {
        let mut slots = Vec::with_capacity(codes.len());
        // Bit 0 is the escape bit.
        let mut at = 1u32;
        for code in codes {
            let bits = match code {
                Code::Raw => 64,
                Code::Coded { absent, small, compound, id_bits } => {
                    let tags = compound.iter().filter(|t| **t != NO_TAG).count();
                    let n =
                        u128::from(absent) + u128::from(small.len()) + ((tags as u128) << id_bits);
                    if n <= 1 { 0 } else { 128 - (n - 1).leading_zeros() }
                }
            };
            if bits > 64 {
                return None;
            }
            let (base, n, off) = primary(&code);
            slots.push(Slot { base, n, off, code, at, bits });
            at += bits;
        }
        let words = (at as usize).div_ceil(64).max(1);
        Some(Codec { slots, words })
    }

    /// `u64`s in a packed entry.
    pub(crate) fn words(&self) -> usize {
        self.words
    }

    /// Packs `state` into `out`, which has [`Codec::words`] words, or writes the escape entry
    /// and returns false if a slot holds a word its type doesn't predict.
    #[inline]
    pub(crate) fn pack(&self, state: &[u64], out: &mut [u64]) -> bool {
        debug_assert_eq!(state.len(), self.slots.len());
        debug_assert_eq!(out.len(), self.words);
        // Each word is built in a register and written once.
        let (mut acc, mut at) = (0u64, 0usize);
        for (slot, &raw) in self.slots.iter().zip(state) {
            let Some(code) = slot.encode(Word::from_bits(raw)) else {
                out.fill(0);
                out[0] = 1;
                return false;
            };
            let (w, b) = ((slot.at / 64) as usize, slot.at % 64);
            while at < w {
                out[at] = acc;
                (acc, at) = (0, at + 1);
            }
            acc |= code << b;
            // A code may straddle two words.
            if b + slot.bits > 64 {
                out[at] = acc;
                (acc, at) = (code >> (64 - b), at + 1);
            }
        }
        while at < out.len() {
            out[at] = acc;
            (acc, at) = (0, at + 1);
        }
        true
    }

    /// Packs `state` into `out` as [`Codec::pack`] does, from `near`, another state, and
    /// `near_packed`, its packing, which isn't the escape entry: only the slots in which the
    /// two differ are encoded. A successor differs from its parent in few slots, so this is
    /// most of a pack saved.
    #[inline]
    pub(crate) fn pack_near(
        &self,
        state: &[u64],
        near: &[u64],
        near_packed: &[u64],
        out: &mut [u64],
    ) -> bool {
        debug_assert_eq!(state.len(), self.slots.len());
        debug_assert_eq!(near.len(), self.slots.len());
        debug_assert!(!Codec::escaped(near_packed));
        out.copy_from_slice(near_packed);
        for ((slot, &raw), &was) in self.slots.iter().zip(state).zip(near) {
            if raw == was {
                continue;
            }
            let Some(code) = slot.encode(Word::from_bits(raw)) else {
                out.fill(0);
                out[0] = 1;
                return false;
            };
            if slot.bits == 0 {
                continue;
            }
            let (w, b) = ((slot.at / 64) as usize, slot.at % 64);
            let mask = if slot.bits == 64 { u64::MAX } else { (1u64 << slot.bits) - 1 };
            out[w] = (out[w] & !(mask << b)) | (code << b);
            // A code may straddle two words.
            if b + slot.bits > 64 {
                let high = mask >> (64 - b);
                out[w + 1] = (out[w + 1] & !high) | (code >> (64 - b));
            }
        }
        true
    }

    /// Whether `packed` is the escape entry, of a state kept aside.
    #[inline]
    pub(crate) fn escaped(packed: &[u64]) -> bool {
        packed[0] & 1 == 1
    }

    /// Slots in a state.
    pub(crate) fn slots(&self) -> usize {
        self.slots.len()
    }

    /// Unpacks `packed`, which isn't the escape entry, into `state`, each slot's word as two
    /// `u32`s, the low first, as the search lays them out.
    #[inline]
    pub(crate) fn unpack(&self, packed: &[u64], state: &mut [u32]) {
        debug_assert!(!Codec::escaped(packed));
        for (slot, out) in self.slots.iter().zip(state.chunks_exact_mut(2)) {
            let (w, b) = ((slot.at / 64) as usize, slot.at % 64);
            let mut word = packed[w] >> b;
            if b + slot.bits > 64 {
                word |= packed[w + 1] << (64 - b);
            }
            let code = if slot.bits == 64 { word } else { word & ((1 << slot.bits) - 1) };
            let raw = slot.decode(code).raw();
            out[0] = raw as u32;
            out[1] = (raw >> 32) as u32;
        }
    }
}

/// A code's primary run: its first word, its length and its first code. A run of none for
/// `Code::Raw`.
fn primary(code: &Code) -> (u64, u64, u64) {
    let Code::Coded { absent, small, compound, id_bits } = *code else { return (0, 0, 0) };
    let absent = u64::from(absent);
    if compound[0] != NO_TAG {
        return (compound[0] << TAG_SHIFT, 1 << id_bits, absent + small.len());
    }
    match small {
        Small::None => (0, 0, 0),
        Small::Bool => (Word::FALSE.raw(), 2, absent),
        Small::Range { lo, n } => (Word::small(lo).expect("a small integer").raw(), n, absent),
        Small::Named { high, n } => (high << 32, n, absent),
    }
}

impl Slot {
    #[inline(always)]
    fn encode(&self, w: Word) -> Option<u64> {
        let raw = w.raw();
        let c = raw.wrapping_sub(self.base) & PAYLOAD;
        if c < self.n && (raw ^ self.base) >> TAG_SHIFT == 0 {
            return Some(self.off + c);
        }
        self.encode_rest(w)
    }

    #[inline(always)]
    fn decode(&self, code: u64) -> Word {
        let c = code.wrapping_sub(self.off);
        if c < self.n {
            let raw = (self.base & !PAYLOAD) | (self.base.wrapping_add(c) & PAYLOAD);
            return Word::from_bits(raw);
        }
        self.decode_rest(code)
    }

    #[inline(never)]
    fn encode_rest(&self, w: Word) -> Option<u64> {
        let Code::Coded { absent, small, compound, id_bits } = self.code else {
            return Some(w.raw());
        };
        let mut base = 0;
        if absent {
            if w == Word::ABSENT {
                return Some(0);
            }
            base = 1;
        }
        if let Some(i) = small.index(w) {
            return Some(base + i);
        }
        base += small.len();
        let (tag, id) = (w.raw() >> TAG_SHIFT, w.raw() & PAYLOAD);
        if id >> id_bits != 0 {
            return None;
        }
        if tag == compound[0] {
            Some(base + id)
        } else if tag == compound[1] {
            Some(base + (1 << id_bits) + id)
        } else {
            None
        }
    }

    #[inline(never)]
    fn decode_rest(&self, code: u64) -> Word {
        let Code::Coded { absent, small, compound, id_bits } = self.code else {
            return Word::from_bits(code);
        };
        let mut code = code;
        if absent {
            if code == 0 {
                return Word::ABSENT;
            }
            code -= 1;
        }
        if code < small.len() {
            return small.word(code);
        }
        code -= small.len();
        let tag = compound[(code >> id_bits) as usize];
        Word::from_bits(tag << TAG_SHIFT | (code & ((1 << id_bits) - 1)))
    }
}

/// How a slot of type `ty` is coded.
fn code_of(
    program: &Program,
    store: &Store,
    consts: &[Word],
    ty: spock_ir::Ty,
    absent: bool,
    id_bits: u32,
) -> Code {
    let coded = |small, compound: &[Tag]| {
        let tag = |j: usize| compound.get(j).map_or(NO_TAG, |t| *t as u64);
        Code::Coded { absent, small, compound: [tag(0), tag(1)], id_bits }
    };
    let named = |tag: Tag, ty: u32, n: usize| Small::Named {
        high: (tag as u64) << 24 | u64::from(ty),
        n: n as u64,
    };
    match program.ty(ty) {
        Type::Bool => coded(Small::Bool, &[]),
        Type::Range { lo, hi } => {
            let (lo, hi) = (int_of(store, consts[lo.index()]), int_of(store, consts[hi.index()]));
            match hi.checked_sub(lo).and_then(|d| d.checked_add(1)) {
                Some(n)
                    if (1..=MAX_DOMAIN).contains(&n)
                        && Word::small(lo).is_some()
                        && Word::small(hi).is_some() =>
                {
                    coded(Small::Range { lo, n: n as u64 }, &[])
                }
                _ => Code::Raw,
            }
        }
        Type::Def(id) => match &program.def(*id).kind {
            TypeDefKind::Atoms(atoms) => coded(named(Tag::Atom, id.0, atoms.len()), &[]),
            TypeDefKind::Variant(ctors) => {
                let data = ctors.iter().any(|c| !c.fields.is_empty());
                coded(named(Tag::Ctor, id.0, ctors.len()), if data { &[Tag::Data] } else { &[] })
            }
            TypeDefKind::Struct(_) => coded(Small::None, &[Tag::Tuple]),
            TypeDefKind::Abstract => Code::Raw,
        },
        Type::Set(_) => coded(Small::None, &[Tag::Set]),
        Type::Map(..) => coded(Small::None, &[Tag::Map]),
        Type::Seq(_) => coded(Small::None, &[Tag::Seq]),
        Type::Tuple(_) => coded(Small::None, &[Tag::Tuple]),
        Type::BitVec(_) => coded(Small::None, &[Tag::BitVec]),
        Type::Int => Code::Raw,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A codec of a slot of each kind, for a store of 5 writers: a range crossing zero, a
    /// `Bool` map value (with `ABSENT`), an atom, a variant with payloads, a set, an `Int`, and
    /// a payload-less variant with one constructor (0 bits).
    pub(crate) fn codec() -> Codec {
        let id_bits = WRITER_SHIFT + 3;
        let coded = |absent, small, a: u64, b: u64| Code::Coded {
            absent,
            small,
            compound: [a, b],
            id_bits,
        };
        let named = |tag: Tag, ty: u64, n| Small::Named { high: (tag as u64) << 24 | ty, n };
        Codec::of(vec![
            coded(false, Small::Range { lo: -3, n: 7 }, NO_TAG, NO_TAG),
            coded(true, Small::Bool, NO_TAG, NO_TAG),
            coded(false, named(Tag::Atom, 4, 3), NO_TAG, NO_TAG),
            coded(true, named(Tag::Ctor, 5, 2), Tag::Data as u64, NO_TAG),
            coded(false, Small::None, Tag::Set as u64, NO_TAG),
            Code::Raw,
            coded(false, named(Tag::Ctor, 6, 1), NO_TAG, NO_TAG),
        ])
        .expect("every code fits")
    }

    fn id(tag: Tag, writer: u64, offset: u64) -> Word {
        Word::compound(tag, writer << WRITER_SHIFT | offset)
    }

    fn roundtrip(codec: &Codec, state: &[Word]) -> Option<Vec<Word>> {
        let raw: Vec<u64> = state.iter().map(|w| w.raw()).collect();
        let mut packed = vec![0; codec.words()];
        if !codec.pack(&raw, &mut packed) {
            assert_eq!(packed[0], 1, "the escape entry");
            assert!(packed[1..].iter().all(|w| *w == 0), "the escape entry");
            return None;
        }
        assert!(!Codec::escaped(&packed));
        let mut out = vec![0u32; 2 * state.len()];
        codec.unpack(&packed, &mut out);
        Some(
            out.chunks(2)
                .map(|p| Word::from_bits(u64::from(p[0]) | u64::from(p[1]) << 32))
                .collect(),
        )
    }

    #[test]
    fn every_kind_of_slot_unpacks_to_its_word() {
        let codec = codec();
        // 3 + 2 + 2 + 40 + 39 + 64 + 0 bits, after the escape bit: three words.
        assert_eq!(codec.words(), 3);
        let states = [
            [
                Word::small(-3).unwrap(),
                Word::ABSENT,
                Word::atom(4, 0),
                Word::ABSENT,
                id(Tag::Set, 0, 0),
                Word::small(i64::from(i32::MIN)).unwrap(),
                Word::ctor(6, 0),
            ],
            [
                Word::small(0).unwrap(),
                Word::TRUE,
                Word::atom(4, 2),
                Word::ctor(5, 1),
                id(Tag::Set, 4, (1 << WRITER_SHIFT) - 1),
                Word::small(crate::word::SMALL_MAX).unwrap(),
                Word::ctor(6, 0),
            ],
            [
                Word::small(3).unwrap(),
                Word::FALSE,
                Word::atom(4, 1),
                id(Tag::Data, 2, 77),
                id(Tag::Set, 3, 1),
                id(Tag::Big, 1, 5),
                Word::ctor(6, 0),
            ],
        ];
        for state in &states {
            assert_eq!(roundtrip(&codec, state).as_deref(), Some(&state[..]));
        }
    }

    #[test]
    fn a_word_the_type_does_not_predict_escapes() {
        let codec = codec();
        let ok = [
            Word::small(0).unwrap(),
            Word::TRUE,
            Word::atom(4, 0),
            Word::ctor(5, 0),
            id(Tag::Set, 0, 0),
            Word::small(0).unwrap(),
            Word::ctor(6, 0),
        ];
        assert!(roundtrip(&codec, &ok).is_some());
        let off = |i: usize, w: Word| {
            let mut s = ok;
            s[i] = w;
            roundtrip(&codec, &s)
        };
        // A range's integer outside it, either side, and a large one.
        assert_eq!(off(0, Word::small(4).unwrap()), None);
        assert_eq!(off(0, Word::small(-4).unwrap()), None);
        assert_eq!(off(0, Word::small(1 << 40).unwrap()), None);
        // An atom past its type's, or of another type; a set where only a map may be.
        assert_eq!(off(2, Word::atom(4, 3)), None);
        assert_eq!(off(2, Word::atom(7, 0)), None);
        assert_eq!(off(4, id(Tag::Map, 0, 0)), None);
        // An id of a writer the store doesn't have, and ABSENT where a slot can't lack it.
        assert_eq!(off(4, id(Tag::Set, 8, 0)), None);
        assert_eq!(off(0, Word::ABSENT), None);
    }

    /// A state of [`codec`]'s slots from `seeds`: mostly a value its slot's type predicts,
    /// sometimes one it doesn't, and sometimes any word at all.
    fn state_of(seeds: &[u64]) -> [Word; 7] {
        let seed = |i: usize| seeds.get(i).copied().unwrap_or(2);
        // Any word of a valid tag: a tag is at most `Tag::BitVec`.
        let any = |x: u64| Word::from_bits((x % 11) << 56 | (x >> 8));
        let pick = |i: usize, typed: Word| match seed(i) % 8 {
            0 => any(seed(i + 7)),
            1 => Word::small((seed(i + 7) as i64) >> 9).unwrap(),
            _ => typed,
        };
        let s = |i: usize| seed(i) >> 3;
        let offset = |i: usize| s(i) >> 3 & ((1 << WRITER_SHIFT) - 1);
        [
            pick(0, Word::small((s(0) % 7) as i64 - 3).unwrap()),
            pick(1, [Word::TRUE, Word::FALSE, Word::ABSENT][(s(1) % 3) as usize]),
            pick(2, Word::atom(4, (s(2) % 3) as u32)),
            pick(
                3,
                match s(3) % 4 {
                    0 => Word::ABSENT,
                    1 | 2 => Word::ctor(5, (s(3) % 2) as u32),
                    _ => id(Tag::Data, s(3) % 5, offset(3)),
                },
            ),
            pick(4, id(Tag::Set, s(4) % 5, offset(4))),
            pick(5, any(s(5))),
            pick(6, Word::ctor(6, 0)),
        ]
    }

    #[test]
    fn packing_is_exact_for_any_state() {
        fn prop(a: Vec<u64>, b: Vec<u64>) -> bool {
            let codec = codec();
            let (a, b) = (state_of(&a), state_of(&b));
            let pack = |s: &[Word]| {
                let raw: Vec<u64> = s.iter().map(|w| w.raw()).collect();
                let mut packed = vec![0; codec.words()];
                codec.pack(&raw, &mut packed).then_some(packed)
            };
            // A state packs only to an entry that unpacks to it, or escapes.
            let roundtrips = [a, b].iter().all(|s| match roundtrip(&codec, s) {
                Some(back) => back == s[..],
                None => pack(s).is_none(),
            });
            // Two states that both pack are equal exactly when their entries are.
            let exact = match (pack(&a), pack(&b)) {
                (Some(pa), Some(pb)) => (pa == pb) == (a == b),
                _ => true,
            };
            roundtrips && exact
        }
        quickcheck::QuickCheck::new()
            .tests(5000)
            .quickcheck(prop as fn(Vec<u64>, Vec<u64>) -> bool);
    }

    #[test]
    fn packing_near_another_state_is_packing() {
        fn prop(a: Vec<u64>, b: Vec<u64>, mix: u8) -> bool {
            let codec = codec();
            let near = state_of(&a);
            let other = state_of(&b);
            // A state sharing some of `near`'s slots, as a successor shares its parent's.
            let state: Vec<Word> = (0..7)
                .map(|i| if mix >> i & 1 == 0 { near[i] } else { other[i] })
                .collect();
            let raw = |s: &[Word]| s.iter().map(|w| w.raw()).collect::<Vec<u64>>();
            let mut near_packed = vec![0; codec.words()];
            if !codec.pack(&raw(&near), &mut near_packed) {
                return true;
            }
            let mut whole = vec![0; codec.words()];
            let packs = codec.pack(&raw(&state), &mut whole);
            let mut patched = vec![u64::MAX; codec.words()];
            let packs_near = codec.pack_near(&raw(&state), &raw(&near), &near_packed, &mut patched);
            packs == packs_near && whole == patched
        }
        quickcheck::QuickCheck::new()
            .tests(5000)
            .quickcheck(prop as fn(Vec<u64>, Vec<u64>, u8) -> bool);
    }

    #[test]
    fn every_state_its_types_predict_packs() {
        fn prop(seeds: Vec<u64>) -> bool {
            // Seeds that never pick an unpredicted word: their low three bits aren't 0 or 1.
            let typed: Vec<u64> = seeds.iter().map(|s| s | 2).collect();
            roundtrip(&codec(), &state_of(&typed)).is_some()
        }
        quickcheck::QuickCheck::new().tests(5000).quickcheck(prop as fn(Vec<u64>) -> bool);
    }
}
