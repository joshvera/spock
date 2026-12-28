//! Runtime representation and evaluation for sized floating-point values (`f8`, `f16`, `f32`, `f64`).

use spock_ir::bitvec::BitVec;
use spock_ir::float::{FloatOp, FloatType, FloatVal};

use crate::rt::{Error, Heap, Result};
use crate::store::Store;
use crate::word::{Tag, Word};

/// Encodes a [`FloatVal`] into the 2 raw store words `[ty_code, canonical_bits]`.
pub(crate) fn entry(v: FloatVal) -> [Word; 2] {
    [Word::from_bits(v.ty.code()), Word::from_bits(v.bits)]
}

/// Reads a [`FloatVal`] back from `store` under `Tag::Float`.
pub(crate) fn read(store: &Store, w: Word) -> FloatVal {
    debug_assert_eq!(w.tag(), Tag::Float);
    let words = store.words(w);
    let ty = FloatType::from_code(words[0].raw()).expect("valid FloatType code in Store");
    FloatVal { ty, bits: words[1].raw() }
}

/// Evaluates one [`FloatOp`] instruction in both the bytecode VM and the Cranelift JIT.
pub(crate) fn eval(heap: &mut Heap, op: FloatOp, a: Word, b: Option<Word>) -> Result<Word> {
    use FloatOp as F;
    match op {
        F::Add | F::Sub | F::Mul | F::Div | F::Rem | F::Min | F::Max => {
            let lhs = read(heap.store, a);
            let rhs = read(heap.store, b.expect("binary float op rhs"));
            Ok(heap.float(lhs.eval_binary(op, rhs)))
        }
        F::Neg | F::Abs | F::Floor | F::Ceil | F::Round | F::Trunc | F::Sqrt => {
            let lhs = read(heap.store, a);
            Ok(heap.float(lhs.eval_unary(op)))
        }
        F::Eq => {
            let lhs = read(heap.store, a);
            let rhs = read(heap.store, b.expect("float eq rhs"));
            Ok(Word::bool(lhs.ieee_eq(rhs)))
        }
        F::Ne => {
            let lhs = read(heap.store, a);
            let rhs = read(heap.store, b.expect("float ne rhs"));
            Ok(Word::bool(!lhs.ieee_eq(rhs)))
        }
        F::Lt => {
            let lhs = read(heap.store, a);
            let rhs = read(heap.store, b.expect("float lt rhs"));
            Ok(Word::bool(lhs.ieee_lt(rhs)))
        }
        F::Le => {
            let lhs = read(heap.store, a);
            let rhs = read(heap.store, b.expect("float le rhs"));
            Ok(Word::bool(lhs.ieee_le(rhs)))
        }
        F::Gt => {
            let lhs = read(heap.store, a);
            let rhs = read(heap.store, b.expect("float gt rhs"));
            Ok(Word::bool(lhs.ieee_gt(rhs)))
        }
        F::Ge => {
            let lhs = read(heap.store, a);
            let rhs = read(heap.store, b.expect("float ge rhs"));
            Ok(Word::bool(lhs.ieee_ge(rhs)))
        }
        F::TotalEq => {
            let rhs = b.expect("float total_eq rhs");
            // Because canonical bits are interned in Store, Word equality IS bitwise total equality!
            Ok(Word::bool(a == rhs))
        }
        F::IsNan => Ok(Word::bool(read(heap.store, a).is_nan())),
        F::IsInfinite => Ok(Word::bool(read(heap.store, a).is_infinite())),
        F::IsFinite => Ok(Word::bool(read(heap.store, a).is_finite())),
        F::ToBits => {
            let v = read(heap.store, a);
            let bv = BitVec::from_bits(v.ty.bitvec_type(), v.bits)
                .expect("float bits fit in matching unsigned bitvec");
            Ok(heap.bitvec(bv))
        }
        F::FromBits(ft) => {
            let bv = crate::bitvec::read(heap.store, a);
            Ok(heap.float(FloatVal::from_bits(ft, bv.bits())))
        }
        F::Cast(target) => {
            let v = read(heap.store, a);
            if v.ty == target {
                Ok(a)
            } else {
                Ok(heap.float(FloatVal::from_f64(target, v.to_f64())))
            }
        }
        F::FromInt(ft) => {
            let n = heap.as_int(a);
            Ok(heap.float(FloatVal::from_i64(ft, n)))
        }
        F::ToInt => {
            let v = read(heap.store, a);
            let f = v.to_f64();
            if !f.is_finite() {
                return Err(Error::new(format!("cannot convert non-finite {v} to Int")));
            }
            let t = f.trunc();
            // `i64::MIN` is exact in f64 (-2^63), `i64::MAX + 1` is exact (+2^63).
            if t < (i64::MIN as f64) || t >= 9223372036854775808.0 {
                return Err(Error::new(format!("{v} does not fit in Int")));
            }
            Ok(heap.int(t as i64))
        }
        F::Nan(ft) => Ok(heap.float(FloatVal::nan(ft))),
        F::Inf(ft) => Ok(heap.float(FloatVal::inf(ft))),
        F::NegInf(ft) => Ok(heap.float(FloatVal::neg_inf(ft))),
    }
}
