//! Fixed-width scalar storage and evaluation, shared by the VM and machine code.

use spock_ir::bitvec::{BitVec, BitVecType, BvOp, IntWidth, Signedness};

use crate::{
    order::int_of,
    rt::{Error, Heap, Result},
    store::Store,
    word::{Tag, Word},
};

const WIDTHS: [IntWidth; 4] = [IntWidth::W8, IntWidth::W16, IntWidth::W32, IntWidth::W64];

pub(super) fn entry(value: BitVec) -> [Word; 2] {
    let ty = value.ty();
    let width = match ty.width {
        IntWidth::W8 => 0,
        IntWidth::W16 => 1,
        IntWidth::W32 => 2,
        IntWidth::W64 => 3,
    };
    let signed = if ty.signedness == Signedness::Signed { 4 } else { 0 };
    [Word::from_bits(signed | width), Word::from_bits(value.bits())]
}

/// Only `Heap::bitvec` makes these entries, from already-validated scalar values.
pub(super) fn read(store: &Store, value: Word) -> BitVec {
    assert_eq!(value.tag(), Tag::BitVec);
    let [code, raw] = store.words(value) else { unreachable!("a fixed-width store entry") };
    let code = code.raw() as usize;
    debug_assert!(code < 8);
    let signedness = if code < 4 { Signedness::Unsigned } else { Signedness::Signed };
    let ty = BitVecType { signedness, width: WIDTHS[code % 4] };
    BitVec::from_bits(ty, raw.raw()).expect("a valid fixed-width store entry")
}

fn scalar(store: &Store, w: Word) -> Result<BitVec> {
    if w.tag() == Tag::BitVec {
        Ok(read(store, w))
    } else {
        Err(Error::new("expected a fixed-width integer operand"))
    }
}

pub(super) fn eval(heap: &mut Heap, op: BvOp, a: Word, b: Option<Word>) -> Result<Word> {
    use BvOp::*;
    if op.arity() != 1 + usize::from(b.is_some()) {
        return Err(Error::new("wrong number of fixed-width integer operands"));
    }
    // A value outside its width, an overflow, a division by zero or a shift past the width is
    // undefined on these operands; operands of the wrong type are the engine's own error.
    let error = |e: spock_ir::bitvec::BitVecError| match e {
        spock_ir::bitvec::BitVecError::TypeMismatch { .. } => Error::new(e.to_string()),
        _ => Error::undefined(e.to_string()),
    };
    if let Cast(ty) = op {
        let n = match a.tag() {
            Tag::BitVec => read(heap.store, a).to_int(),
            Tag::Int | Tag::Big => i128::from(int_of(heap.store, a)),
            _ => return Err(Error::new("a fixed-width cast requires an integer operand")),
        };
        return Ok(heap.bitvec(BitVec::from_int(ty, n).map_err(error)?));
    }

    let a = scalar(heap.store, a)?;
    let value = if let Some(b) = b {
        let b = scalar(heap.store, b)?;
        match op {
            Arith(op, mode) => a.arith(op, mode, b),
            DivRem(op) => a.div_rem(op, b),
            Bits(op) => a.bitwise(op, b),
            Lt | Le | Gt | Ge => {
                let cmp = a.compare(b).map_err(error)?;
                return Ok(Word::bool(match op {
                    Lt => cmp.is_lt(),
                    Le => cmp.is_le(),
                    Gt => cmp.is_gt(),
                    Ge => cmp.is_ge(),
                    _ => unreachable!(),
                }));
            }
            _ => unreachable!("arity already checked"),
        }
    } else {
        match op {
            Not => Ok(a.bit_not()),
            Neg => BitVec::from_int(a.ty(), -a.to_int())
                .map_err(|_| spock_ir::bitvec::BitVecError::Overflow),
            ToInt => {
                let n = i64::try_from(a.to_int())
                    .map_err(|_| Error::undefined("fixed-width integer does not fit in Int"))?;
                return Ok(heap.int(n));
            }
            _ => unreachable!("arity already checked"),
        }
    };
    Ok(heap.bitvec(value.map_err(error)?))
}
