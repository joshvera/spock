//! Spock's order on values (RFD0001), on words: `false < true`; integers by number; atoms
//! and constructors by index, then a constructor's fields in order; structs and tuples field
//! by field; sets, maps and sequences shorter first, then element by element, a map as its
//! sorted `(key, value)` pairs.
//!
//! Equal words are equal values, so only words that differ are looked into. A word's bits
//! never decide the order of two compound values: the store's ids depend on which worker
//! interned a value first, and the order must not.
//!
//! Sets and maps are sorted and searched by [`cmp`] alone. An immediate word's raw bits are
//! in its value's order only for some tags, so nothing else may order words by their bits.

use std::cmp::Ordering;

use crate::{
    store::Store,
    word::{Tag, Word},
};

/// The integer `w` is: in its payload, or in the store.
#[inline(always)]
pub(crate) fn int_of(store: &Store, w: Word) -> i64 {
    match w.as_small() {
        Some(n) => n,
        None => store.words(w)[0].raw() as i64,
    }
}

/// Stack-allocated or store-borrowed payload fields of a constructor value (zero heap allocation).
pub(crate) enum CtorFields<'a> {
    Slice(&'a [Word]),
    One([Word; 1]),
}

impl CtorFields<'_> {
    #[inline(always)]
    pub(crate) fn as_slice(&self) -> &[Word] {
        match self {
            CtorFields::Slice(s) => s,
            CtorFields::One(a) => a,
        }
    }
}

/// A constructor value's `Ctor` word and its payload fields.
#[inline(always)]
pub(crate) fn data_of(store: &Store, w: Word) -> (Word, CtorFields<'_>) {
    match w.tag() {
        Tag::Ctor => (w, CtorFields::Slice(&[])),
        Tag::SmallCtor1 => (w.small_ctor1_ctor(), CtorFields::One([w.small_ctor1_payload()])),
        _ => {
            let words = store.words(w);
            (words[0], CtorFields::Slice(&words[1..]))
        }
    }
}

/// A constructor value's `Ctor` word.
#[inline(always)]
pub(crate) fn ctor_of(store: &Store, w: Word) -> Word {
    match w.tag() {
        Tag::Ctor => w,
        Tag::SmallCtor1 => w.small_ctor1_ctor(),
        _ => store.words(w)[0],
    }
}

/// Field `i` of a constructor value's payload.
#[inline(always)]
pub(crate) fn payload_of(store: &Store, w: Word, i: u32) -> Word {
    if w.tag() == Tag::SmallCtor1 {
        debug_assert_eq!(i, 0);
        w.small_ctor1_payload()
    } else {
        store.words(w)[i as usize + 1]
    }
}

#[inline(always)]
pub(crate) fn cmp(store: &Store, a: Word, b: Word) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (ta, tb) = (a.tag(), b.tag());
    if ta == tb {
        match ta {
            Tag::Bool | Tag::Atom | Tag::Ctor | Tag::Char => return a.raw().cmp(&b.raw()),
            Tag::Int => {
                // Both are immediate small ints (signed 56-bit in low 56 bits; tag in high 8 bits).
                return ((a.raw() << 8) as i64).cmp(&((b.raw() << 8) as i64));
            }
            Tag::SmallCtor1 => return a.small_ctor1_order().cmp(&b.small_ctor1_order()),
            Tag::SmallRat => {
                if let (Some((na, da)), Some((nb, db))) =
                    (a.as_small_rational(), b.as_small_rational())
                {
                    // Both denominators are positive, and each product has at most 55 bits.
                    return (na * db).cmp(&(nb * da));
                }
            }
            _ => {}
        }
    }
    cmp_slow(store, a, b, ta, tb)
}

#[inline(never)]
fn cmp_slow(store: &Store, a: Word, b: Word, ta: Tag, tb: Tag) -> Ordering {
    match (ta, tb) {
        (Tag::Int | Tag::Big, Tag::Int | Tag::Big) => int_of(store, a).cmp(&int_of(store, b)),
        (Tag::Ctor | Tag::SmallCtor1 | Tag::Data, Tag::Ctor | Tag::SmallCtor1 | Tag::Data) => {
            let ((ca, fa_buf), (cb, fb_buf)) = (data_of(store, a), data_of(store, b));
            let (fa, fb) = (fa_buf.as_slice(), fb_buf.as_slice());
            let o = ca.raw().cmp(&cb.raw());
            if o.is_ne() {
                return o;
            }
            if fa.len() == fb.len() {
                match fa.len() {
                    0 => return Ordering::Equal,
                    1 => return cmp(store, fa[0], fb[0]),
                    2 => {
                        let o = cmp(store, fa[0], fb[0]);
                        return if o.is_ne() { o } else { cmp(store, fa[1], fb[1]) };
                    }
                    3 => {
                        let o = cmp(store, fa[0], fb[0]);
                        if o.is_ne() {
                            return o;
                        }
                        let o = cmp(store, fa[1], fb[1]);
                        return if o.is_ne() { o } else { cmp(store, fa[2], fb[2]) };
                    }
                    _ => {}
                }
            }
            cmp_all(store, fa, fb)
        }
        (Tag::BitVec, Tag::BitVec) => {
            crate::bitvec::read(store, a).cmp(&crate::bitvec::read(store, b))
        }
        (Tag::Float, Tag::Float) => {
            crate::float::read(store, a).total_cmp(crate::float::read(store, b))
        }
        (Tag::Rational | Tag::SmallRat, Tag::Rational | Tag::SmallRat) => {
            crate::rational::read(store, a).cmp(&crate::rational::read(store, b))
        }
        (Tag::String, Tag::String) => crate::text::cmp_str(store, a, b),
        (Tag::Tuple, Tag::Tuple) => {
            let (xa, xb) = (store.words(a), store.words(b));
            if xa.len() == 2 && xb.len() == 2 {
                let o = cmp(store, xa[0], xb[0]);
                return if o.is_ne() { o } else { cmp(store, xa[1], xb[1]) };
            }
            cmp_all(store, xa, xb)
        }
        (
            Tag::Set | Tag::SmallIntSet | Tag::SmallAtomSet | Tag::SmallCtorSet,
            Tag::Set | Tag::SmallIntSet | Tag::SmallAtomSet | Tag::SmallCtorSet,
        ) => {
            // Fast O(1) comparison for same-domain unboxed bitsets (proved in
            // `TypedTLA.bitset_lex_order_iff`): shorter first, then lowest differing bit.
            if let (Some((ma, ba, _)), Some((mb, bb, _))) =
                (a.small_set_parts(), b.small_set_parts())
                && ba == bb
            {
                let ord = ma.count_ones().cmp(&mb.count_ones());
                if ord.is_ne() {
                    return ord;
                }
                let diff = ma ^ mb;
                if diff == 0 {
                    return Ordering::Equal;
                }
                #[allow(clippy::manual_isolate_lowest_one)]
                let lsb = diff & diff.wrapping_neg();
                return if (ma & lsb) != 0 { Ordering::Less } else { Ordering::Greater };
            }
            let (mut ba, mut bb) = ([Word::FALSE; 56], [Word::FALSE; 56]);
            let x = a.unpack_small_set(&mut ba).unwrap_or_else(|| store.words(a));
            let y = b.unpack_small_set(&mut bb).unwrap_or_else(|| store.words(b));
            x.len().cmp(&y.len()).then_with(|| cmp_all(store, x, y))
        }
        (Tag::Seq, Tag::Seq) | (Tag::Map, Tag::Map) => {
            let (x, y) = (store.words(a), store.words(b));
            x.len().cmp(&y.len()).then_with(|| cmp_all(store, x, y))
        }
        // Values of different types are never compared; this keeps the order total.
        (ta, tb) => ta.cmp(&tb),
    }
}

#[inline]
fn cmp_all(store: &Store, x: &[Word], y: &[Word]) -> Ordering {
    for (a, b) in x.iter().zip(y) {
        let o = cmp(store, *a, *b);
        if o.is_ne() {
            return o;
        }
    }
    x.len().cmp(&y.len())
}
