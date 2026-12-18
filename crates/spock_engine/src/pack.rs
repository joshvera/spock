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

use crate::{
    layout::Layout,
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

/// Lossless type-directed packer between unpacked `state[0..vars]` and compact `SeenSet` `Word`s.
#[derive(Clone, Debug)]
pub(crate) struct StatePacker {
    pub(crate) vars: usize,
    pub(crate) bit_words: usize,
    pub(crate) packed_words: usize,
    words: Vec<WordPlan>,
    raw_slots: Vec<u16>,
}

impl StatePacker {
    /// Builds a `StatePacker` if bit-packing strictly saves at least 2 `Word`s AND at least 25%
    /// of state width (`packed_words + 2 <= vars && packed_words * 4 <= vars * 3`).
    /// Returns `None` otherwise so tiny or mostly-raw states pay zero packing overhead.
    pub(crate) fn new(program: &Program, layout: &Layout) -> Option<Self> {
        let vars = layout.slots;
        if vars < 3 || vars > u16::MAX as usize {
            return None;
        }
        let mut words: Vec<WordPlan> = Vec::new();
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

        for (fi, field) in program.state_fields().iter().enumerate() {
            let fl = layout.fields[fi];
            let base = fl.slot as usize;
            let (slot_ty, optional, count) = match (fl.keys, program.ty(field.ty)) {
                (Some(dom), Type::Map(_, val_ty)) => {
                    (*val_ty, true, layout.domains[dom as usize].keys.len())
                }
                _ => (field.ty, false, 1),
            };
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
            } else {
                for k in 0..count {
                    raw_slots.push((base + k) as u16);
                }
            }
        }

        if words.is_empty() {
            return None;
        }
        let bit_words = words.len();
        let packed_words = bit_words + raw_slots.len();
        if packed_words + 2 > vars || packed_words * 4 > vars * 3 {
            return None;
        }
        Some(StatePacker { vars, bit_words, packed_words, words, raw_slots })
    }

    /// Packs `state[..self.vars]` into `out[..self.packed_words]` with zero per-slot branches.
    #[inline]
    pub(crate) fn pack(&self, state: &[Word], out: &mut [Word]) {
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
        let base = self.bit_words;
        for (i, &slot) in self.raw_slots.iter().enumerate() {
            // SAFETY: `slot < self.vars <= state.len()` and `base + i < self.packed_words <= out.len()`.
            unsafe {
                *out.get_unchecked_mut(base + i) = *state.get_unchecked(slot as usize);
            }
        }
    }

    /// Unpacks `packed[..self.packed_words]` into `out[..self.vars]`.
    #[inline]
    pub(crate) fn unpack(&self, packed: &[Word], out: &mut [Word]) {
        assert!(packed.len() >= self.packed_words && out.len() >= self.vars);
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
        let packer = StatePacker::new(&program, &layout).expect("packer should activate");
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
        packer.pack(&state, &mut packed);

        let mut unpacked = vec![Word::FALSE; layout.slots];
        packer.unpack(&packed, &mut unpacked);
        assert_eq!(unpacked, state, "pack -> unpack must be an exact bijection");

        // Flip every slot and verify empty->nonempty and absent->present transitions round-trip.
        state[layout.fields[0].slot as usize] = Word::FALSE;
        state[layout.fields[3].slot as usize] = Word::EMPTY_SET;
        state[layout.fields[4].slot as usize] = Word::small_ctor_set(phase_ty, 0b111);
        state[map_base] = Word::ctor(phase_ty, 1);
        state[map_base + 2] = Word::ABSENT;
        state[layout.fields[6].slot as usize] = Word::int(-99);

        packer.pack(&state, &mut packed);
        packer.unpack(&packed, &mut unpacked);
        assert_eq!(unpacked, state);
    }
}
