//! Runtime representation and operations for Unicode [`spock_ir::Type::Char`] and UTF-8
//! [`spock_ir::Type::String`] values.

use std::cmp::Ordering;

use spock_ir::TextOp;
use spock_ir::bitvec::{BitVec, BitVecType, IntWidth, Signedness};

use crate::rt::{Error, Heap, Result};
use crate::store::{Kind, Store};
use crate::word::{Tag, Word};

/// Packs a valid UTF-8 string into canonical `Store` words: `[byte_len, packed_le_u64s...]`.
pub(crate) fn encode_str(s: &str) -> Vec<Word> {
    let bytes = s.as_bytes();
    let mut words = Vec::with_capacity(1 + bytes.len().div_ceil(8));
    words.push(Word::from_bits(bytes.len() as u64));
    for chunk in bytes.chunks(8) {
        let mut buf = [0u8; 8];
        buf[..chunk.len()].copy_from_slice(chunk);
        words.push(Word::from_bits(u64::from_le_bytes(buf)));
    }
    words
}

/// Reads back a UTF-8 string stored in `store` under `Tag::String`.
pub(crate) fn read_str(store: &Store, w: Word) -> String {
    debug_assert_eq!(w.tag(), Tag::String);
    let words = store.words(w);
    let len = words[0].raw() as usize;
    let mut bytes = Vec::with_capacity(len);
    for &word in &words[1..] {
        let remaining = len - bytes.len();
        let take = remaining.min(8);
        let buf = word.raw().to_le_bytes();
        bytes.extend_from_slice(&buf[..take]);
    }
    String::from_utf8(bytes).expect("Tag::String store entries are always valid UTF-8")
}

/// Compares two `Tag::String` words in Unicode scalar (lexicographic UTF-8) order.
pub(crate) fn cmp_str(store: &Store, a: Word, b: Word) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    read_str(store, a).cmp(&read_str(store, b))
}

/// Interns a UTF-8 string into `heap`.
pub(crate) fn intern_str(heap: &mut Heap, s: &str) -> Word {
    let words = encode_str(s);
    heap.intern_raw(Kind::String, &words)
}

/// Evaluates one [`TextOp`] instruction in both the bytecode VM and the Cranelift JIT.
pub(crate) fn eval(
    heap: &mut Heap,
    op: TextOp,
    a: Word,
    b: Option<Word>,
    c: Option<Word>,
    option_ty: Option<u32>,
) -> Result<Word> {
    match op {
        TextOp::CharCode => Ok(heap.int(a.as_char() as u32 as i64)),
        TextOp::CharFromCode => {
            let tid = option_ty.expect("CharFromCode requires Option<Char> TypeId");
            let code = heap.as_int(a);
            match u32::try_from(code).ok().and_then(char::from_u32) {
                Some(ch) => Ok(heap.data(Word::ctor(tid, 1), &[Word::char(ch)])),
                None => Ok(Word::ctor(tid, 0)),
            }
        }
        TextOp::CharLenUtf8 => Ok(heap.int(a.as_char().len_utf8() as i64)),
        TextOp::CharIsAscii => Ok(Word::bool(a.as_char().is_ascii())),
        TextOp::CharToString => {
            let mut buf = [0u8; 4];
            let s = a.as_char().encode_utf8(&mut buf);
            Ok(intern_str(heap, s))
        }
        TextOp::StrLen => {
            let s = read_str(heap.store, a);
            Ok(heap.int(s.chars().count() as i64))
        }
        TextOp::StrByteLen => {
            let words = heap.store.words(a);
            Ok(heap.int(words[0].raw() as i64))
        }
        TextOp::StrConcat => {
            let sa = read_str(heap.store, a);
            let sb = read_str(heap.store, b.expect("StrConcat rhs"));
            let mut combined = String::with_capacity(sa.len() + sb.len());
            combined.push_str(&sa);
            combined.push_str(&sb);
            Ok(intern_str(heap, &combined))
        }
        TextOp::StrIndex => {
            let s = read_str(heap.store, a);
            let idx = heap.as_int(b.expect("StrIndex index"));
            if idx < 0 {
                return Err(Error::new(format!("string index {idx} is negative")));
            }
            match s.chars().nth(idx as usize) {
                Some(ch) => Ok(Word::char(ch)),
                None => Err(Error::new(format!(
                    "string index {idx} out of bounds for length {}",
                    s.chars().count()
                ))),
            }
        }
        TextOp::StrSlice => {
            let s = read_str(heap.store, a);
            let lo = heap.as_int(b.expect("StrSlice lo"));
            let hi = heap.as_int(c.expect("StrSlice hi"));
            let len = s.chars().count() as i64;
            if lo < 0 || hi < lo || hi > len {
                return Err(Error::new(format!(
                    "string slice {lo}..{hi} out of bounds for length {len}"
                )));
            }
            let sliced: String = s.chars().skip(lo as usize).take((hi - lo) as usize).collect();
            Ok(intern_str(heap, &sliced))
        }
        TextOp::StrChars => {
            let s = read_str(heap.store, a);
            let chars: Vec<Word> = s.chars().map(Word::char).collect();
            Ok(heap.seq(&chars))
        }
        TextOp::StrBytes => {
            let s = read_str(heap.store, a);
            let u8_ty = BitVecType { signedness: Signedness::Unsigned, width: IntWidth::W8 };
            let bytes: Vec<Word> = s
                .bytes()
                .map(|byte| {
                    heap.bitvec(BitVec::from_bits(u8_ty, byte as u64).expect("u8 fits in 8 bits"))
                })
                .collect();
            Ok(heap.seq(&bytes))
        }
        TextOp::StrFromChars => {
            let words: Vec<Word> = heap.store.words(a).to_vec();
            let s: String = words.into_iter().map(Word::as_char).collect();
            Ok(intern_str(heap, &s))
        }
        TextOp::StrContains => {
            let sa = read_str(heap.store, a);
            let sb = read_str(heap.store, b.expect("StrContains needle"));
            Ok(Word::bool(sa.contains(&sb)))
        }
        TextOp::StrStartsWith => {
            let sa = read_str(heap.store, a);
            let sb = read_str(heap.store, b.expect("StrStartsWith prefix"));
            Ok(Word::bool(sa.starts_with(&sb)))
        }
        TextOp::StrEndsWith => {
            let sa = read_str(heap.store, a);
            let sb = read_str(heap.store, b.expect("StrEndsWith suffix"));
            Ok(Word::bool(sa.ends_with(&sb)))
        }
        TextOp::Lt | TextOp::Le | TextOp::Gt | TextOp::Ge => {
            let rhs = b.expect("Text comparison rhs");
            let ord = if a.tag() == Tag::Char {
                a.as_char().cmp(&rhs.as_char())
            } else {
                cmp_str(heap.store, a, rhs)
            };
            let res = match op {
                TextOp::Lt => ord == Ordering::Less,
                TextOp::Le => ord != Ordering::Greater,
                TextOp::Gt => ord == Ordering::Greater,
                TextOp::Ge => ord != Ordering::Less,
                _ => unreachable!(),
            };
            Ok(Word::bool(res))
        }
    }
}
