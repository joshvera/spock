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

use spock_ir::{Program, Ty, Type, TypeDefKind};

use crate::{layout::Layout, word::Word};

/// How one slot of `state[0..vars]` is encoded inside the packed `SeenSet` representation.
#[derive(Clone, Copy, Debug)]
struct BitSlot {
    /// Index in the unpacked `state: &[Word]` slice.
    slot: u16,
    /// Target `u64` word index in the packed prefix `0..bit_words`.
    word: u16,
    /// Bit offset within `packed[word]` (`0..64`, never crossing a word boundary).
    shift: u8,
    /// Bit width (`1..=32`).
    bits: u8,
    kind: PackKind,
}

#[derive(Clone, Copy, Debug)]
enum PackKind {
    /// `Bool`: `0` = false, `1` = true (1 bit).
    Bool,
    /// Optional `Bool` (map slot): `0` = ABSENT, `1` = false, `2` = true (2 bits).
    OptBool,
    /// `Atom(ty)`: index in `0..count` (`bits_for_count(count)` bits).
    Atom { ty: u32 },
    /// Optional `Atom(ty)`: `0` = ABSENT, `idx + 1` = present (`bits_for_count(count + 1)` bits).
    OptAtom { ty: u32 },
    /// Unit-only `Variant(ty)`: ctor index in `0..count`.
    Ctor0 { ty: u32 },
    /// Optional unit-only `Variant(ty)`: `0` = ABSENT, `idx + 1` = present.
    OptCtor0 { ty: u32 },
    /// `Set<Atom(ty)>` with `count <= 32`: low `count` bits of `SmallAtomSet` / `EMPTY_SET`.
    SmallAtomSet { ty: u32 },
    /// Optional `Set<Atom(ty)>` with `count <= 31`: bit `count` = present, low `count` bits = mask.
    OptSmallAtomSet { ty: u32, count: u8 },
    /// `Set<UnitVariant(ty)>` with `count <= 32`: low `count` bits of `SmallCtorSet` / `EMPTY_SET`.
    SmallCtorSet { ty: u32 },
    /// Optional `Set<UnitVariant(ty)>` with `count <= 31`: bit `count` = present, low `count` bits = mask.
    OptSmallCtorSet { ty: u32, count: u8 },
}

#[inline]
fn bits_for_count(count: usize) -> u8 {
    if count <= 1 { 1 } else { (usize::BITS - (count - 1).leading_zeros()) as u8 }
}

fn classify_slot(program: &Program, ty: Ty, optional: bool) -> Option<(u8, PackKind)> {
    match program.ty(ty) {
        Type::Bool => {
            if optional {
                Some((2, PackKind::OptBool))
            } else {
                Some((1, PackKind::Bool))
            }
        }
        Type::Def(id) => match &program.def(*id).kind {
            TypeDefKind::Atoms(atoms) if !atoms.is_empty() && id.0 < (1 << 24) => {
                let n = atoms.len();
                let card = if optional { n.checked_add(1)? } else { n };
                let bits = bits_for_count(card);
                if bits > 30 {
                    return None;
                }
                let kind = if optional {
                    PackKind::OptAtom { ty: id.0 }
                } else {
                    PackKind::Atom { ty: id.0 }
                };
                Some((bits, kind))
            }
            TypeDefKind::Variant(ctors)
                if !ctors.is_empty()
                    && id.0 < (1 << 24)
                    && ctors.iter().all(|c| c.fields.is_empty()) =>
            {
                let n = ctors.len();
                let card = if optional { n.checked_add(1)? } else { n };
                let bits = bits_for_count(card);
                if bits > 30 {
                    return None;
                }
                let kind = if optional {
                    PackKind::OptCtor0 { ty: id.0 }
                } else {
                    PackKind::Ctor0 { ty: id.0 }
                };
                Some((bits, kind))
            }
            _ => None,
        },
        Type::Set(elem_ty) => match program.ty(*elem_ty) {
            Type::Def(id) if id.0 < (1 << 24) => match &program.def(*id).kind {
                TypeDefKind::Atoms(atoms) if !atoms.is_empty() => {
                    let n = atoms.len();
                    if optional && n <= 31 {
                        Some((
                            (n + 1) as u8,
                            PackKind::OptSmallAtomSet { ty: id.0, count: n as u8 },
                        ))
                    } else if !optional && n <= 32 {
                        Some((n as u8, PackKind::SmallAtomSet { ty: id.0 }))
                    } else {
                        None
                    }
                }
                TypeDefKind::Variant(ctors)
                    if !ctors.is_empty() && ctors.iter().all(|c| c.fields.is_empty()) =>
                {
                    let n = ctors.len();
                    if optional && n <= 31 {
                        Some((
                            (n + 1) as u8,
                            PackKind::OptSmallCtorSet { ty: id.0, count: n as u8 },
                        ))
                    } else if !optional && n <= 32 {
                        Some((n as u8, PackKind::SmallCtorSet { ty: id.0 }))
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

/// Lossless type-directed packer between unpacked `state[0..vars]` and compact `SeenSet` `Word`s.
#[derive(Clone, Debug)]
pub(crate) struct StatePacker {
    pub(crate) vars: usize,
    pub(crate) bit_words: usize,
    pub(crate) packed_words: usize,
    bit_slots: Vec<BitSlot>,
    raw_slots: Vec<u16>,
}

impl StatePacker {
    /// Builds a `StatePacker` if bit-packing strictly saves at least 2 `Word`s per state
    /// (`packed_words + 2 <= vars`). Returns `None` otherwise so tiny or all-raw states pay
    /// zero packing overhead.
    pub(crate) fn new(program: &Program, layout: &Layout) -> Option<Self> {
        let vars = layout.slots;
        if vars < 3 || vars > u16::MAX as usize {
            return None;
        }
        let mut bit_slots = Vec::new();
        let mut raw_slots = Vec::new();
        let mut cur_word: u16 = 0;
        let mut cur_shift: u8 = 0;

        for (fi, field) in program.state_fields().iter().enumerate() {
            let fl = layout.fields[fi];
            let base = fl.slot as usize;
            let (slot_ty, optional, count) = match (fl.keys, program.ty(field.ty)) {
                (Some(dom), Type::Map(_, val_ty)) => {
                    (*val_ty, true, layout.domains[dom as usize].keys.len())
                }
                _ => (field.ty, false, 1),
            };
            if let Some((bits, kind)) = classify_slot(program, slot_ty, optional) {
                for k in 0..count {
                    if cur_shift + bits > 64 {
                        cur_word += 1;
                        cur_shift = 0;
                    }
                    bit_slots.push(BitSlot {
                        slot: (base + k) as u16,
                        word: cur_word,
                        shift: cur_shift,
                        bits,
                        kind,
                    });
                    cur_shift += bits;
                }
            } else {
                for k in 0..count {
                    raw_slots.push((base + k) as u16);
                }
            }
        }

        if bit_slots.is_empty() {
            return None;
        }
        let bit_words = if cur_shift > 0 { cur_word as usize + 1 } else { cur_word as usize };
        let packed_words = bit_words + raw_slots.len();
        // Require saving at least 2 full 64-bit words per state so packing always wins on RAM & cache.
        if packed_words + 2 > vars {
            return None;
        }
        Some(StatePacker { vars, bit_words, packed_words, bit_slots, raw_slots })
    }

    /// Packs `state[..self.vars]` into `out[..self.packed_words]`.
    #[inline]
    pub(crate) fn pack(&self, state: &[Word], out: &mut [Word]) {
        debug_assert_eq!(state.len(), self.vars);
        debug_assert_eq!(out.len(), self.packed_words);
        for w in &mut out[..self.bit_words] {
            *w = Word::from_bits(0);
        }
        for s in &self.bit_slots {
            let w = state[s.slot as usize];
            let code: u64 = match s.kind {
                PackKind::Bool => w.raw() & 1,
                PackKind::OptBool => {
                    if w == Word::ABSENT {
                        0
                    } else {
                        (w.raw() & 1) + 1
                    }
                }
                PackKind::Atom { .. } | PackKind::Ctor0 { .. } => u64::from(w.index()),
                PackKind::OptAtom { .. } | PackKind::OptCtor0 { .. } => {
                    if w == Word::ABSENT {
                        0
                    } else {
                        u64::from(w.index()) + 1
                    }
                }
                PackKind::SmallAtomSet { .. } | PackKind::SmallCtorSet { .. } => {
                    // `Word::EMPTY_SET` has low 32 bits == 0 (`encodeNamedSmallSet_low32`).
                    w.raw() & 0xFFFF_FFFF
                }
                PackKind::OptSmallAtomSet { count, .. }
                | PackKind::OptSmallCtorSet { count, .. } => {
                    if w == Word::ABSENT {
                        0
                    } else {
                        (1u64 << count) | (w.raw() & 0xFFFF_FFFF)
                    }
                }
            };
            let dst = &mut out[s.word as usize];
            *dst = Word::from_bits(dst.raw() | (code << s.shift));
        }
        for (i, &slot) in self.raw_slots.iter().enumerate() {
            out[self.bit_words + i] = state[slot as usize];
        }
    }

    /// Unpacks `packed[..self.packed_words]` into `out[..self.vars]`.
    #[inline]
    pub(crate) fn unpack(&self, packed: &[Word], out: &mut [Word]) {
        debug_assert!(packed.len() >= self.packed_words);
        debug_assert_eq!(out.len(), self.vars);
        for s in &self.bit_slots {
            let mask = if s.bits >= 64 { u64::MAX } else { (1u64 << s.bits) - 1 };
            let code = (packed[s.word as usize].raw() >> s.shift) & mask;
            out[s.slot as usize] = match s.kind {
                PackKind::Bool => Word::bool(code != 0),
                PackKind::OptBool => match code {
                    0 => Word::ABSENT,
                    1 => Word::FALSE,
                    _ => Word::TRUE,
                },
                PackKind::Atom { ty } => Word::atom(ty, code as u32),
                PackKind::OptAtom { ty } => {
                    if code == 0 {
                        Word::ABSENT
                    } else {
                        Word::atom(ty, (code - 1) as u32)
                    }
                }
                PackKind::Ctor0 { ty } => Word::ctor(ty, code as u32),
                PackKind::OptCtor0 { ty } => {
                    if code == 0 {
                        Word::ABSENT
                    } else {
                        Word::ctor(ty, (code - 1) as u32)
                    }
                }
                PackKind::SmallAtomSet { ty } => {
                    if code == 0 {
                        Word::EMPTY_SET
                    } else {
                        Word::small_atom_set(ty, code as u32)
                    }
                }
                PackKind::OptSmallAtomSet { ty, count } => {
                    if code == 0 {
                        Word::ABSENT
                    } else {
                        let m = (code & ((1u64 << count) - 1)) as u32;
                        if m == 0 { Word::EMPTY_SET } else { Word::small_atom_set(ty, m) }
                    }
                }
                PackKind::SmallCtorSet { ty } => {
                    if code == 0 {
                        Word::EMPTY_SET
                    } else {
                        Word::small_ctor_set(ty, code as u32)
                    }
                }
                PackKind::OptSmallCtorSet { ty, count } => {
                    if code == 0 {
                        Word::ABSENT
                    } else {
                        let m = (code & ((1u64 << count) - 1)) as u32;
                        if m == 0 { Word::EMPTY_SET } else { Word::small_ctor_set(ty, m) }
                    }
                }
            };
        }
        for (i, &slot) in self.raw_slots.iter().enumerate() {
            out[slot as usize] = packed[self.bit_words + i];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rt::Heap, store::Store};

    #[test]
    fn hybrid_packer_compresses_and_roundtrips_finite_and_raw_slots() {
        let src = r#"
            type Node;
            type Phase = Idle | Ready | Done;
            struct State {
                status: Map<Node, Phase>,
                seen: Set<Node>,
                flag: Bool,
                counter: Int,
            }
            impl State {
                action init() -> State {
                    State {
                        status: { n -> Phase::Idle for n: Node },
                        seen: {},
                        flag: false,
                        counter: 0,
                    }
                }
                action next(self) -> State { self }
            }
            model m {
                type Node = {n1, n2, n3, n4};
                init = State::init;
                next = State::next;
            }
        "#;
        let prog = spock_types::load("pack_test.spock", src, None).unwrap();
        let store = Store::new(8, 1);
        let mut heap = Heap::new(store.writer(0));
        let layout = Layout::new(&prog, &mut heap, &[]);
        // 4 map slots (Phase + Absent) + 1 Set<Node> + 1 Bool + 1 raw Int = 7 slots -> 2 words!
        assert_eq!(layout.slots, 7);
        let packer = StatePacker::new(&prog, &layout).expect("must compress 7 slots -> 2 words");
        assert_eq!(packer.bit_words, 1);
        assert_eq!(packer.packed_words, 2);

        let phase_ty = prog.types.iter().position(|d| d.name == "Phase").unwrap() as u32;
        let node_ty = prog.types.iter().position(|d| d.name == "Node").unwrap() as u32;
        let state = vec![
            Word::ABSENT,
            Word::ctor(phase_ty, 0),
            Word::ctor(phase_ty, 1),
            Word::ctor(phase_ty, 2),
            Word::small_atom_set(node_ty, 0b1011),
            Word::TRUE,
            Word::int(-42),
        ];
        let mut packed = vec![Word::FALSE; packer.packed_words];
        let mut unpacked = vec![Word::FALSE; packer.vars];
        packer.pack(&state, &mut packed);
        packer.unpack(&packed, &mut unpacked);
        assert_eq!(unpacked, state);
    }
}
