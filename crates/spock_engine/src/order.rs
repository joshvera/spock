//! Spock's order on values (RFD0001), on words: `false < true`; integers by number; atoms
//! and constructors by index, then a constructor's fields in order; structs and tuples field
//! by field; sets, maps and sequences shorter first, then element by element, a map as its
//! sorted `(key, value)` pairs.
//!
//! Equal words are equal values, so only words that differ are looked into. A word's bits
//! never decide the order of two compound values: the store's ids depend on which worker
//! interned a value first, and the order must not.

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

/// A constructor value's `Ctor` word and its fields.
#[inline(always)]
pub(crate) fn data_of(store: &Store, w: Word) -> (Word, &[Word]) {
    if w.tag() == Tag::Ctor {
        (w, &[])
    } else {
        let words = store.words(w);
        (words[0], &words[1..])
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
            Tag::Bool | Tag::Atom | Tag::Ctor => return a.raw().cmp(&b.raw()),
            Tag::Int => {
                // Both are immediate small ints (signed 56-bit in low 56 bits; tag in high 8 bits).
                return ((a.raw() << 8) as i64).cmp(&((b.raw() << 8) as i64));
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
        (Tag::Ctor | Tag::Data, Tag::Ctor | Tag::Data) => {
            let ((ca, fa), (cb, fb)) = (data_of(store, a), data_of(store, b));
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
        (Tag::Char, Tag::Char) => a.as_char().cmp(&b.as_char()),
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
