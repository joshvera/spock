//! Values as machine words (RFD0004).
//!
//! A word is an 8-bit tag and a 56-bit payload. Booleans, integers of magnitude under 2^55,
//! atoms and constructors without a payload are the payload itself. Every other value is an
//! id into the [`crate::store::Store`], which keeps one copy of each distinct value, so two
//! values are equal exactly when their words are. Types are static, so a word says how to
//! read it, not what type it has.

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Word(u64);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[repr(u8)]
pub enum Tag {
    Bool = 0,
    /// An integer of magnitude under 2^55, in the payload.
    Int = 1,
    /// An atom: its type's id and its index.
    Atom = 2,
    /// A constructor without a payload: its type's id and its index.
    Ctor = 3,
    /// An integer too large for the payload, in the store.
    Big = 4,
    /// A constructor with a payload, in the store: its `Ctor` word, then its fields.
    Data = 5,
    /// A struct or a tuple: its fields in order.
    Tuple = 6,
    /// A set: its elements, sorted.
    Set = 7,
    /// A sequence: its elements in order.
    Seq = 8,
    /// A map: its keys and values, alternating, sorted by key.
    Map = 9,
    /// A fixed-width scalar, in the store.
    BitVec = 10,
    /// A Unicode scalar value, unboxed in the payload.
    Char = 11,
    /// A UTF-8 string, packed in the store.
    String = 12,
    /// A sized floating-point scalar (`f8`, `f16`, `f32`, `f64`), in the store.
    Float = 13,
    /// An exact canonical rational number (`num / den`), in the store (overflowing small range).
    Rational = 14,
    /// An exact canonical small rational (`|num| < 2^27`, `1 <= den < 2^28`), unboxed in payload.
    SmallRat = 15,
    /// An unboxed 1-payload constructor (`Option<T>`, `Result<T, E>`, 1-field variants) when
    /// `ty < 2^14`, `ctor < 2^6`, and payload is `Bool`, 34-bit signed `Int`, `Atom(ty<2^14, idx<2^20)`,
    /// or 0-payload `Ctor(ty<2^14, idx<2^20)`. Mechanized in `TypedTLA.smallCtor1_*` (Part 10).
    SmallCtor1 = 16,
    /// An unboxed bitset of small non-negative integers in `0..56` (56-bit mask in payload).
    /// `mask == 0` (`Word::EMPTY_SET`) is the universal canonical empty set for every `Set<T>`.
    /// Soundness mechanized in `formal/TypedTLA/TypedTLA/TypeDirectedOpts.lean` (Part 7).
    SmallIntSet = 17,
    /// An unboxed non-empty bitset of atoms of one type `ty < 2^24` with indices `< 32`.
    /// Payload: `(ty << 32) | mask` with `mask != 0`.
    SmallAtomSet = 18,
    /// An unboxed non-empty bitset of 0-payload constructors of one type `ty < 2^24` with
    /// indices `< 32`. Payload: `(ty << 32) | mask` with `mask != 0`.
    SmallCtorSet = 19,
}

pub(crate) const TAG_SHIFT: u32 = 56;
const PAYLOAD: u64 = (1 << TAG_SHIFT) - 1;
/// The least integer a payload holds.
pub const SMALL_MIN: i64 = -(1 << 55);
/// The greatest integer a payload holds.
pub const SMALL_MAX: i64 = (1 << 55) - 1;
/// Bounds for unboxed inline [`Tag::SmallRat`] (`num` signed 28-bit, `den` unsigned 28-bit).
pub const SMALL_RAT_NUM_MIN: i64 = -(1 << 27);
pub const SMALL_RAT_NUM_MAX: i64 = (1 << 27) - 1;
pub const SMALL_RAT_DEN_MAX: i64 = (1 << 28) - 1;
const SMALL_RAT_MASK: u64 = (1 << 28) - 1;

impl Word {
    pub const FALSE: Word = Word(0);
    pub const TRUE: Word = Word(1);
    /// The slot of a key that a map field with a slot per key lacks (`crate::layout`). No
    /// value has this word.
    pub const ABSENT: Word = Word(2);
    /// The unique canonical empty set `{}` for every `Set<T>` (unboxed `SmallIntSet` with mask 0).
    pub const EMPTY_SET: Word = Word((Tag::SmallIntSet as u64) << TAG_SHIFT);

    pub const fn bool(b: bool) -> Word {
        Word(b as u64)
    }

    /// An integer of 32 bits, which always fits in the payload.
    pub const fn int(n: i32) -> Word {
        Word(((Tag::Int as u64) << TAG_SHIFT) | (n as i64 as u64 & PAYLOAD))
    }

    /// An integer, if it fits in the payload. Every integer that fits must be written this
    /// way, so each integer has one word.
    pub const fn small(n: i64) -> Option<Word> {
        if n < SMALL_MIN || n > SMALL_MAX {
            return None;
        }
        Some(Word(((Tag::Int as u64) << TAG_SHIFT) | (n as u64 & PAYLOAD)))
    }

    /// The atom `index` of the atom type `ty`.
    pub const fn atom(ty: u32, index: u32) -> Word {
        Word(((Tag::Atom as u64) << TAG_SHIFT) | ((ty as u64) << 32) | index as u64)
    }

    /// The constructor `index` of the variant `ty`, without its payload.
    pub const fn ctor(ty: u32, index: u32) -> Word {
        Word(((Tag::Ctor as u64) << TAG_SHIFT) | ((ty as u64) << 32) | index as u64)
    }

    /// Packs a 1-payload constructor `(ctor, payload)` into an unboxed immediate `Tag::SmallCtor1`
    /// word if `ty < 2^14`, `ctor_idx < 2^6`, and `payload` is an eligible scalar immediate
    /// (`Bool`, 34-bit signed `Int`, `Atom(ty<2^14, idx<2^20)`, or 0-payload `Ctor(ty<2^14, idx<2^20)`).
    #[inline]
    pub fn try_small_ctor1(ctor: Word, payload: Word) -> Option<Word> {
        debug_assert_eq!(ctor.tag(), Tag::Ctor);
        let ty = ctor.type_id();
        let idx = ctor.index();
        if ty >= (1 << 14) || idx >= (1 << 6) {
            return None;
        }
        let (pkind, pay): (u64, u64) = match payload.tag() {
            Tag::Bool => (0, payload.0 & 1),
            Tag::Int => {
                let n = ((payload.0 << 8) as i64) >> 8;
                if !(-(1i64 << 33)..(1i64 << 33)).contains(&n) {
                    return None;
                }
                (1, (n as u64) & ((1u64 << 34) - 1))
            }
            Tag::Atom => {
                let aty = payload.type_id();
                let aidx = payload.index();
                if aty >= (1 << 14) || aidx >= (1 << 20) {
                    return None;
                }
                (2, ((aty as u64) << 20) | (aidx as u64))
            }
            Tag::Ctor => {
                let cty = payload.type_id();
                let cidx = payload.index();
                if cty >= (1 << 14) || cidx >= (1 << 20) {
                    return None;
                }
                (3, ((cty as u64) << 20) | (cidx as u64))
            }
            _ => return None,
        };
        Some(Word(
            ((Tag::SmallCtor1 as u64) << TAG_SHIFT)
                | ((ty as u64) << 42)
                | ((idx as u64) << 36)
                | (pkind << 34)
                | pay,
        ))
    }

    /// A `Tag::SmallCtor1` word's bits with an integer payload's sign bit flipped, which are in
    /// spock's order among such words. The raw bits hold the payload in two's complement, so
    /// they put a negative integer after the others.
    #[inline(always)]
    pub(crate) const fn small_ctor1_order(self) -> u64 {
        let int = (self.0 >> 34) & 3 == 1;
        self.0 ^ ((int as u64) << 33)
    }

    /// Extracts the `Tag::Ctor` word of a `Tag::SmallCtor1` value.
    #[inline(always)]
    pub const fn small_ctor1_ctor(self) -> Word {
        let ty = ((self.0 >> 42) & 0x3FFF) as u32;
        let idx = ((self.0 >> 36) & 0x3F) as u32;
        Word::ctor(ty, idx)
    }

    /// Order by constructor, then by its payload, as in `order::cmp`.
    #[cfg(test)]
    #[inline]
    pub(crate) fn small_ctor1_order_key(self) -> u64 {
        debug_assert_eq!(self.tag(), Tag::SmallCtor1);
        self.small_ctor1_order()
    }

    /// Extracts the payload `Word` of a `Tag::SmallCtor1` value.
    #[inline(always)]
    pub const fn small_ctor1_payload(self) -> Word {
        let pkind = (self.0 >> 34) & 3;
        let pay = self.0 & ((1u64 << 34) - 1);
        match pkind {
            0 => Word(pay & 1),
            1 => {
                let n = ((pay << 30) as i64) >> 30;
                Word(((Tag::Int as u64) << TAG_SHIFT) | ((n as u64) & PAYLOAD))
            }
            2 => Word::atom((pay >> 20) as u32, (pay & 0xF_FFFF) as u32),
            _ => Word::ctor((pay >> 20) as u32, (pay & 0xF_FFFF) as u32),
        }
    }

    /// A Unicode scalar character, unboxed in the payload.
    pub const fn char(c: char) -> Word {
        Word(((Tag::Char as u64) << TAG_SHIFT) | (c as u32 as u64))
    }

    /// An exact canonical rational, unboxed in the payload when `num` fits in signed 28 bits
    /// and `den` fits in unsigned 28 bits (`1..=2^28-1`). Every canonical rational in range
    /// must use this representation so each rational has one unique `Word`.
    pub const fn small_rational(num: i64, den: i64) -> Option<Word> {
        if num < SMALL_RAT_NUM_MIN || num > SMALL_RAT_NUM_MAX || den <= 0 || den > SMALL_RAT_DEN_MAX
        {
            return None;
        }
        let n_bits = (num as u64) & SMALL_RAT_MASK;
        let d_bits = (den as u64) & SMALL_RAT_MASK;
        Some(Word(((Tag::SmallRat as u64) << TAG_SHIFT) | (n_bits << 28) | d_bits))
    }

    /// The `(num, den)` of an unboxed small rational word, if this word is `Tag::SmallRat`.
    #[inline]
    pub const fn as_small_rational(self) -> Option<(i64, i64)> {
        if (self.0 >> TAG_SHIFT) != Tag::SmallRat as u64 {
            return None;
        }
        let num = ((self.0 << 8) as i64) >> 36;
        let den = (self.0 & SMALL_RAT_MASK) as i64;
        Some((num, den))
    }

    /// An unboxed bitset of integers in `0..56`. `mask == 0` yields `Word::EMPTY_SET`.
    #[inline]
    pub const fn small_int_set(mask: u64) -> Word {
        Word(((Tag::SmallIntSet as u64) << TAG_SHIFT) | (mask & PAYLOAD))
    }

    /// An unboxed bitset of atoms of type `ty < 2^24` with indices in `0..32`.
    /// Returns `Word::EMPTY_SET` when `mask == 0` to maintain canonical uniqueness.
    #[inline]
    pub const fn small_atom_set(ty: u32, mask: u32) -> Word {
        if mask == 0 {
            return Word::EMPTY_SET;
        }
        Word(((Tag::SmallAtomSet as u64) << TAG_SHIFT) | ((ty as u64) << 32) | (mask as u64))
    }

    /// An unboxed bitset of 0-payload constructors of type `ty < 2^24` with indices in `0..32`.
    /// Returns `Word::EMPTY_SET` when `mask == 0` to maintain canonical uniqueness.
    #[inline]
    pub const fn small_ctor_set(ty: u32, mask: u32) -> Word {
        if mask == 0 {
            return Word::EMPTY_SET;
        }
        Word(((Tag::SmallCtorSet as u64) << TAG_SHIFT) | ((ty as u64) << 32) | (mask as u64))
    }

    /// Whether this word is an unboxed small bitset (`SmallIntSet`, `SmallAtomSet`, or
    /// `SmallCtorSet`), including `Word::EMPTY_SET`.
    #[inline]
    pub const fn is_small_set(self) -> bool {
        (self.0 >> TAG_SHIFT) >= Tag::SmallIntSet as u64
    }

    /// Unpacks an unboxed small set into `(mask, elem_base, limit)`, where every set bit `i`
    /// in `mask` corresponds to element word `Word(elem_base | i)` and `i < limit`.
    #[inline]
    pub const fn small_set_parts(self) -> Option<(u64, u64, u64)> {
        const INT_SET: u64 = Tag::SmallIntSet as u64;
        const ATOM_SET: u64 = Tag::SmallAtomSet as u64;
        const CTOR_SET: u64 = Tag::SmallCtorSet as u64;
        match self.0 >> TAG_SHIFT {
            INT_SET => Some((self.0 & PAYLOAD, (Tag::Int as u64) << TAG_SHIFT, 56)),
            ATOM_SET => {
                let ty = (self.0 & PAYLOAD) >> 32;
                Some((self.0 & 0xFFFF_FFFF, ((Tag::Atom as u64) << TAG_SHIFT) | (ty << 32), 32))
            }
            CTOR_SET => {
                let ty = (self.0 & PAYLOAD) >> 32;
                Some((self.0 & 0xFFFF_FFFF, ((Tag::Ctor as u64) << TAG_SHIFT) | (ty << 32), 32))
            }
            _ => None,
        }
    }

    /// Unpacks a small set into `buf[..len]` in ascending canonical order.
    #[inline]
    pub fn unpack_small_set(self, buf: &mut [Word; 56]) -> Option<&[Word]> {
        let (mut mask, base, _) = self.small_set_parts()?;
        let mut n = 0usize;
        while mask != 0 {
            let idx = mask.trailing_zeros() as u64;
            mask &= mask - 1;
            buf[n] = Word(base | idx);
            n += 1;
        }
        Some(&buf[..n])
    }

    /// Fast O(1) membership test for an unboxed small set.
    #[inline]
    pub const fn small_set_contains(self, x: Word) -> bool {
        let Some((mask, base, limit)) = self.small_set_parts() else {
            return false;
        };
        let d = x.0 ^ base;
        d < limit && ((mask >> d) & 1) != 0
    }

    /// Canonical constructor: converts `elements` (sorted or unsorted) to an unboxed small
    /// set word whenever eligible, guaranteeing one unique `Word` per mathematical set.
    #[inline]
    pub fn try_small_set(elements: &[Word]) -> Option<Word> {
        let Some(&first) = elements.first() else {
            return Some(Word::EMPTY_SET);
        };
        match first.tag() {
            Tag::Int => {
                let base = (Tag::Int as u64) << TAG_SHIFT;
                let mut mask = 0u64;
                for &e in elements {
                    let d = e.0 ^ base;
                    if d >= 56 {
                        return None;
                    }
                    mask |= 1u64 << d;
                }
                Some(Word::small_int_set(mask))
            }
            Tag::Atom => {
                let ty = first.type_id();
                if ty >= (1 << 24) {
                    return None;
                }
                let base = ((Tag::Atom as u64) << TAG_SHIFT) | ((ty as u64) << 32);
                let mut mask = 0u32;
                for &e in elements {
                    let d = e.0 ^ base;
                    if d >= 32 {
                        return None;
                    }
                    mask |= 1u32 << d;
                }
                Some(Word::small_atom_set(ty, mask))
            }
            Tag::Ctor => {
                let ty = first.type_id();
                if ty >= (1 << 24) {
                    return None;
                }
                let base = ((Tag::Ctor as u64) << TAG_SHIFT) | ((ty as u64) << 32);
                let mut mask = 0u32;
                for &e in elements {
                    let d = e.0 ^ base;
                    if d >= 32 {
                        return None;
                    }
                    mask |= 1u32 << d;
                }
                Some(Word::small_ctor_set(ty, mask))
            }
            _ => None,
        }
    }

    /// A word of raw bits: a large integer's, inside its store entry. Never a value.
    pub(crate) const fn from_bits(bits: u64) -> Word {
        Word(bits)
    }

    /// A word for a value in the store.
    pub(crate) const fn compound(tag: Tag, id: u64) -> Word {
        Word(((tag as u64) << TAG_SHIFT) | id)
    }

    pub fn tag(self) -> Tag {
        match self.0 >> TAG_SHIFT {
            0 => Tag::Bool,
            1 => Tag::Int,
            2 => Tag::Atom,
            3 => Tag::Ctor,
            4 => Tag::Big,
            5 => Tag::Data,
            6 => Tag::Tuple,
            7 => Tag::Set,
            8 => Tag::Seq,
            9 => Tag::Map,
            10 => Tag::BitVec,
            11 => Tag::Char,
            12 => Tag::String,
            13 => Tag::Float,
            14 => Tag::Rational,
            15 => Tag::SmallRat,
            16 => Tag::SmallCtor1,
            17 => Tag::SmallIntSet,
            18 => Tag::SmallAtomSet,
            19 => Tag::SmallCtorSet,
            tag => unreachable!("a word with tag {tag}"),
        }
    }

    pub fn as_bool(self) -> Option<bool> {
        match self.0 {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    /// The integer in the payload, if the word is a small integer.
    pub fn as_small(self) -> Option<i64> {
        (self.tag() == Tag::Int).then_some(((self.0 << 8) as i64) >> 8)
    }

    /// The Unicode scalar value in the payload of a `Tag::Char` word.
    pub fn as_char(self) -> char {
        debug_assert_eq!(self.tag(), Tag::Char);
        char::from_u32(self.0 as u32).expect("Tag::Char word holds a valid Unicode scalar")
    }

    /// The index of an atom or of a constructor.
    pub fn index(self) -> u32 {
        self.0 as u32
    }

    /// The type id of an atom or of a constructor.
    pub fn type_id(self) -> u32 {
        ((self.0 & PAYLOAD) >> 32) as u32
    }

    /// The store id of a compound value.
    pub(crate) fn id(self) -> u64 {
        self.0 & PAYLOAD
    }

    /// How far `self` lies after `first` in their type's order, when both are immediate
    /// words of one kind: two integers, two booleans, or two atoms or two constructors of
    /// one type. A sorted, gapless run of such keys holds `self` that far after `first`.
    #[inline]
    pub fn distance(self, first: Word) -> Option<i64> {
        const BOOL: u64 = Tag::Bool as u64;
        const INT: u64 = Tag::Int as u64;
        const ATOM: u64 = Tag::Atom as u64;
        const CTOR: u64 = Tag::Ctor as u64;
        let (a, b) = (self.0, first.0);
        if (a ^ b) >> TAG_SHIFT != 0 {
            return None;
        }
        // The payload, sign-extended from its 56 bits.
        let int = |w: u64| ((w << (64 - TAG_SHIFT)) as i64) >> (64 - TAG_SHIFT);
        match a >> TAG_SHIFT {
            BOOL => Some(a as i64 - b as i64),
            INT => Some(int(a) - int(b)),
            // The tag and the type id are the high 32 bits, the index the low 32.
            ATOM | CTOR if (a ^ b) >> 32 == 0 => Some(i64::from(a as u32) - i64::from(b as u32)),
            _ => None,
        }
    }

    pub fn is_compound(self) -> bool {
        !matches!(
            self.tag(),
            Tag::Bool
                | Tag::Int
                | Tag::Atom
                | Tag::Ctor
                | Tag::Char
                | Tag::SmallRat
                | Tag::SmallCtor1
                | Tag::SmallIntSet
                | Tag::SmallAtomSet
                | Tag::SmallCtorSet
        )
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl std::fmt::Debug for Word {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(n) = self.as_small() {
            return write!(f, "{n}");
        }
        match self.tag() {
            Tag::Bool if *self == Word::ABSENT => write!(f, "absent"),
            Tag::Bool => write!(f, "{}", self.0 == 1),
            Tag::Atom => write!(f, "atom{}#{}", self.type_id(), self.index()),
            Tag::Ctor => write!(f, "ctor{}#{}", self.type_id(), self.index()),
            tag => write!(f, "{tag:?}#{}", self.id()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_integers_round_trip() {
        for n in [0, 1, -1, i64::from(i32::MAX), i64::from(i32::MIN), SMALL_MIN, SMALL_MAX] {
            let w = Word::small(n).expect("it fits");
            assert_eq!(w.as_small(), Some(n));
            assert_eq!(w.tag(), Tag::Int);
        }
        assert_eq!(Word::int(-7), Word::small(-7).unwrap());
    }

    #[test]
    fn large_integers_dont_fit() {
        for n in [SMALL_MIN - 1, SMALL_MAX + 1, i64::MIN, i64::MAX] {
            assert_eq!(Word::small(n), None);
        }
    }

    #[test]
    fn atoms_and_constructors_keep_their_type_and_index() {
        let a = Word::atom(3, 7);
        assert_eq!((a.tag(), a.type_id(), a.index()), (Tag::Atom, 3, 7));
        let c = Word::ctor(4, 1);
        assert_eq!((c.tag(), c.type_id(), c.index()), (Tag::Ctor, 4, 1));
        assert_ne!(Word::atom(3, 7), Word::ctor(3, 7));
        assert!(!a.is_compound() && !c.is_compound());
        assert_eq!(Word::TRUE.as_bool(), Some(true));
        assert_eq!(Word::bool(false), Word::FALSE);
    }

    #[test]
    fn small_ctor1_round_trip_and_spill_at_bounds() {
        let ctor = Word::ctor(7, 3);
        let samples = [
            Word::FALSE,
            Word::TRUE,
            Word::small(0).unwrap(),
            Word::small(-1).unwrap(),
            Word::small(-(1i64 << 33)).unwrap(),
            Word::small((1i64 << 33) - 1).unwrap(),
            Word::atom(12, 99),
            Word::ctor(5, 42),
        ];
        for p in samples {
            let w = Word::try_small_ctor1(ctor, p).expect("fits SmallCtor1");
            assert_eq!(w.tag(), Tag::SmallCtor1);
            assert!(!w.is_compound());
            assert!(!w.is_small_set());
            assert_eq!(w.small_ctor1_ctor(), ctor);
            assert_eq!(w.small_ctor1_payload(), p);
        }
        // Out-of-range integer / type / ctor / compound payloads cleanly spill to heap Kind::Data.
        assert!(Word::try_small_ctor1(ctor, Word::small(1i64 << 33).unwrap()).is_none());
        assert!(Word::try_small_ctor1(ctor, Word::small(-(1i64 << 33) - 1).unwrap()).is_none());
        assert!(Word::try_small_ctor1(Word::ctor(1 << 14, 0), Word::TRUE).is_none());
        assert!(Word::try_small_ctor1(Word::ctor(1, 64), Word::TRUE).is_none());
        assert!(Word::try_small_ctor1(ctor, Word::EMPTY_SET).is_none());
    }

    #[test]
    fn small_rationals_round_trip_and_spill_at_bounds() {
        for (n, d) in [
            (0, 1),
            (1, 3),
            (-1, 3),
            (5, 3),
            (-7, 4),
            (SMALL_RAT_NUM_MIN, 1),
            (SMALL_RAT_NUM_MAX, 1),
            (SMALL_RAT_NUM_MIN, SMALL_RAT_DEN_MAX),
            (SMALL_RAT_NUM_MAX, SMALL_RAT_DEN_MAX),
        ] {
            let w = Word::small_rational(n, d).expect("fits inline");
            assert_eq!(w.tag(), Tag::SmallRat);
            assert!(!w.is_compound());
            assert_eq!(w.as_small_rational(), Some((n, d)));
        }
        for (n, d) in [
            (SMALL_RAT_NUM_MIN - 1, 1),
            (SMALL_RAT_NUM_MAX + 1, 1),
            (1, SMALL_RAT_DEN_MAX + 1),
            (1, 0),
            (1, -2),
        ] {
            assert_eq!(Word::small_rational(n, d), None);
        }
    }

    #[test]
    fn a_distance_is_between_immediate_words_of_one_kind() {
        let int = |n| Word::small(n).unwrap();
        assert_eq!(int(5).distance(int(1)), Some(4));
        assert_eq!(int(-3).distance(int(2)), Some(-5));
        assert_eq!(int(SMALL_MAX).distance(int(SMALL_MIN)), Some(SMALL_MAX - SMALL_MIN));
        assert_eq!(Word::TRUE.distance(Word::FALSE), Some(1));
        assert_eq!(Word::atom(3, 7).distance(Word::atom(3, 2)), Some(5));
        assert_eq!(Word::ctor(4, 0).distance(Word::ctor(4, 2)), Some(-2));
        assert_eq!(Word::atom(3, 7).distance(Word::atom(4, 2)), None);
        assert_eq!(Word::atom(3, 7).distance(Word::ctor(3, 2)), None);
        assert_eq!(int(1).distance(Word::TRUE), None);
    }
}
