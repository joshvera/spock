//! Compile pure expressions into functions of the bits of the parent.
//! A ground action becomes a disjoint list of guarded constant assignments.
//! Distinct ground actions must stay distinct even if their outputs coincide.
use crate::packed::layout::{PackedTy, StateLayout};
use crate::packed::lower::{
    FieldWrite, PBinOp, PExpr, PackedProgram, PreStep, ScalarKind, StateRef,
};
use crate::packed_cpu::diagram::sets::{ALL, EMPTY, Result, Set, Sets, Stop::Decline};
use crate::packed_cpu::validate::{Plan, target};

pub(super) struct Rule {
    pub(super) guard: Set,
    pub(super) cube: Set,
    pub(super) mask: u64,
    pub(super) value: u64,
}

pub(super) struct Program {
    pub(super) rules: Vec<Rule>,
    pub(super) enabled: Set,
    pub(super) valid: Set,
}

#[derive(Clone, Copy)]
struct Word([Set; 64]);

impl Word {
    fn constant(value: i64) -> Self {
        Self(std::array::from_fn(|i| if (value >> i) & 1 != 0 { ALL } else { EMPTY }))
    }

    fn boolean(bit: Set) -> Self {
        let mut word = Self([EMPTY; 64]);
        word.0[0] = bit;
        word
    }

    fn test(self) -> Result<Set> {
        if self.0[1..].iter().any(|&b| b != EMPTY) {
            return Err(Decline);
        }
        Ok(self.0[0])
    }

    fn select(s: &mut Sets, test: Set, yes: Self, no: Self) -> Result<Self> {
        let mut out = no;
        for (i, bit) in out.0.iter_mut().enumerate() {
            if *bit != yes.0[i] {
                let a = s.and(test, yes.0[i])?;
                let b = s.minus(*bit, test)?;
                *bit = s.or(a, b)?;
            }
        }
        Ok(out)
    }

    fn add(self, s: &mut Sets, rhs: Self) -> Result<Self> {
        let mut out = Self([EMPTY; 64]);
        let mut carry = EMPTY;
        for (i, (a, b)) in self.0.into_iter().zip(rhs.0).enumerate() {
            let both = s.and(a, b)?;
            let either = s.or(a, b)?;
            let one = s.minus(either, both)?;
            let two = s.and(one, carry)?;
            let any = s.or(one, carry)?;
            out.0[i] = s.minus(any, two)?;
            let next = s.or(both, two)?;
            // Signed overflow is carry in XOR carry out of the sign bit.
            // Admission proves totality even on unselected branches.
            if i == 63 && carry != next {
                return Err(Decline);
            }
            carry = next;
        }
        Ok(out)
    }

    fn binary(mut self, s: &mut Sets, op: PBinOp, rhs: Self) -> Result<Self> {
        use PBinOp::*;
        match op {
            Add => self.add(s, rhs),
            BitAnd | BitOr | BitDiff | And | Or => {
                if matches!(op, And | Or) {
                    self.test()?;
                    rhs.test()?;
                }
                for (a, b) in self.0.iter_mut().zip(rhs.0) {
                    *a = match op {
                        BitAnd | And => s.and(*a, b)?,
                        BitOr | Or => s.or(*a, b)?,
                        _ => s.minus(*a, b)?,
                    };
                }
                Ok(self)
            }
            Eq | Ne | Lt | Ge | Gt | Le => {
                let mut test = EMPTY;
                for (i, (a, b)) in self.0.into_iter().zip(rhs.0).enumerate() {
                    if a == b {
                        continue;
                    }
                    let ab = s.minus(a, b)?;
                    let ba = s.minus(b, a)?;
                    let differs = s.or(ab, ba)?;
                    if matches!(op, Eq | Ne) {
                        test = s.or(test, differs)?;
                    } else {
                        // The most significant differing bit decides, with
                        // the comparison reversed for the sign bit.
                        let take = if matches!(op, Gt | Le) ^ (i == 63) { ab } else { ba };
                        let low = s.minus(test, differs)?;
                        test = s.or(low, take)?;
                    }
                }
                if matches!(op, Eq | Ge | Le) {
                    test = s.minus(ALL, test)?;
                }
                Ok(Self::boolean(test))
            }
            _ => Err(Decline),
        }
    }
}

// Return the numeric bias and the greatest valid stored code. In particular
// a range can use fewer codes than a power of two, even when it fits in a slot.
fn limits(kind: ScalarKind) -> Result<(i64, u64)> {
    let bits = kind.bits();
    if !(1..=63).contains(&bits) {
        return Err(Decline);
    }
    let max = (1u64 << bits) - 1;
    let (lo, last) = match kind {
        ScalarKind::Bool | ScalarKind::BitSet64 { .. } | ScalarKind::RawBits { .. } => (0, max),
        ScalarKind::Enum { count, .. } if count != 0 => (0, u64::from(count - 1)),
        ScalarKind::SignedInt { .. } if bits <= 32 => (-(1i64 << (bits - 1)), max),
        ScalarKind::Range { lo, hi, .. } | ScalarKind::IntervalInt { lo, hi, .. }
            if i32::try_from(lo).is_ok() && i32::try_from(hi).is_ok() && lo <= hi =>
        {
            (lo, (hi - lo) as u64)
        }
        _ => return Err(Decline),
    };
    if last > max {
        return Err(Decline);
    }
    Ok((lo, last))
}

fn slot(layout: &StateLayout, offset: u32, kind: ScalarKind) -> Result<(i64, u64)> {
    let ty = target(layout, offset).ok_or(Decline)?;
    if ScalarKind::from_packed(ty).ok() != Some(kind)
        || offset.checked_add(kind.bits()).is_none_or(|end| end > layout.total_bits)
    {
        return Err(Decline);
    }
    limits(kind)
}

struct Compiler<'a, 'b> {
    sets: &'a mut Sets<'b>,
    layout: &'a StateLayout,
    fuel: usize,
}

impl Compiler<'_, '_> {
    fn expr(&mut self, e: &PExpr, depth: usize) -> Result<Word> {
        if depth > 128 {
            return Err(Decline);
        }
        self.fuel = self.fuel.checked_sub(1).ok_or(Decline)?;
        let d = depth + 1;
        match e {
            PExpr::Int(i) => Ok(Word::constant(*i)),
            PExpr::Bits(bits) if *bits <= i64::MAX as u64 => Ok(Word::constant(*bits as i64)),
            PExpr::Bool(b) => Ok(Word::constant(i64::from(*b))),
            PExpr::Read { which: StateRef::Cur, bit_offset, kind } => {
                // An equality against a constructor first reads only its tag.
                // A write still has to cover the complete variant.
                let bias = match (target(self.layout, *bit_offset), kind) {
                    (
                        Some(PackedTy::Variant { tag_bits, ctors, dense_spans: None, .. }),
                        ScalarKind::Enum { count, bits },
                    ) if tag_bits == bits && *bits > 0 && *count as usize == ctors.len() => 0,
                    _ => slot(self.layout, *bit_offset, *kind)?.0,
                };
                let mut word = Word([EMPTY; 64]);
                for i in 0..kind.bits() {
                    let bit = 1 << (bit_offset + i);
                    word.0[i as usize] = self.sets.cube(bit, bit)?;
                }
                if bias == 0 { Ok(word) } else { word.add(self.sets, Word::constant(bias)) }
            }
            PExpr::Not(arg) => {
                let bit = self.expr(arg, d)?.test()?;
                Ok(Word::boolean(self.sets.minus(ALL, bit)?))
            }
            PExpr::BitLen(arg) => {
                let mut count = Word::constant(0);
                for bit in self.expr(arg, d)?.0 {
                    if bit != EMPTY {
                        count = count.add(self.sets, Word::boolean(bit))?;
                    }
                }
                Ok(count)
            }
            PExpr::BitIn { idx, set, domain_len } => {
                let PExpr::Int(i) = **idx else { return Err(Decline) };
                if i < 0 || i >= i64::from(*domain_len) || i >= 64 {
                    return Err(Decline);
                }
                Ok(Word::boolean(self.expr(set, d)?.0[i as usize]))
            }
            PExpr::Bin { op, lhs, rhs } => {
                let a = self.expr(lhs, d)?;
                let b = self.expr(rhs, d)?;
                a.binary(self.sets, *op, b)
            }
            PExpr::If { cond, then, otherwise } => {
                let test = self.expr(cond, d)?.test()?;
                let a = self.expr(then, d)?;
                let b = self.expr(otherwise, d)?;
                Word::select(self.sets, test, a, b)
            }
            _ => Err(Decline),
        }
    }

    /// Partition enabled parents only when the current output bit is
    /// neither unchanged nor constant over the whole remaining domain.
    fn partition(
        &mut self,
        rules: &mut Vec<Rule>,
        guard: Set,
        writes: &[(u64, Set)],
        mask: u64,
        value: u64,
    ) -> Result<()> {
        if guard == EMPTY {
            return Ok(());
        }
        let Some((&(bit, out), rest)) = writes.split_first() else {
            if rules.len() >= 1024 {
                return Err(Decline);
            }
            rules.push(Rule { guard, mask, value, cube: self.sets.cube(mask, value)? });
            return Ok(());
        };
        let ones = self.sets.and(guard, out)?;
        let var = self.sets.cube(bit, bit)?;
        if ones == self.sets.and(guard, var)? {
            return self.partition(rules, guard, rest, mask, value);
        }
        let zeros = self.sets.minus(guard, ones)?;
        self.partition(rules, zeros, rest, mask | bit, value)?;
        self.partition(rules, ones, rest, mask | bit, value | bit)
    }

    fn compile(&mut self, p: &PackedProgram) -> Result<Program> {
        let mut rules = vec![];
        let mut enabled = EMPTY;
        let mut valid = ALL;
        for (_, e) in &p.invariants {
            let check = self.expr(e, 0)?.test()?;
            valid = self.sets.and(valid, check)?;
        }
        for action in &p.actions {
            let mut guard = ALL;
            for step in &action.pre {
                let PreStep::Guard(e) = step else { return Err(Decline) };
                let term = self.expr(e, 0)?.test()?;
                guard = self.sets.and(guard, term)?;
            }
            enabled = self.sets.or(enabled, guard)?;
            let mut written = 0;
            let mut writes = vec![];
            for write in &action.writes {
                let FieldWrite::Scalar { bit_offset, kind, value, .. } = write else {
                    return Err(Decline);
                };
                let (bias, max) = slot(self.layout, *bit_offset, *kind)?;
                let mut v = self.expr(value, 0)?;
                if bias != 0 {
                    v = v.add(self.sets, Word::constant(-bias))?;
                }
                let fits = v.binary(self.sets, PBinOp::Le, Word::constant(max as i64))?.test()?;
                let nonnegative = self.sets.minus(fits, v.0[63])?;
                if self.sets.minus(guard, nonnegative)? != EMPTY {
                    return Err(Decline);
                }
                for i in 0..kind.bits() {
                    let bit = 1 << (bit_offset + i);
                    if written & bit != 0 {
                        return Err(Decline);
                    }
                    written |= bit;
                    let out = v.0[i as usize];
                    if out != self.sets.cube(bit, bit)? {
                        writes.push((bit, out));
                    }
                }
            }
            self.partition(&mut rules, guard, &writes, 0, 0)?;
        }
        Ok(Program { rules, enabled, valid })
    }
}

pub(super) fn compile(p: &PackedProgram, sets: &mut Sets) -> Result<Program> {
    Compiler { sets, layout: &p.layout, fuel: 8192 }.compile(p)
}

/// Interleave sets and maps by element position, keeping each map
/// value contiguous. The rank only affects graph size, never the key.
pub(super) fn order(p: &PackedProgram) -> Result<Vec<u8>> {
    let layout = &p.layout;
    if !(1..=63).contains(&layout.total_bits)
        || !(1..=128).contains(&p.actions.len())
        || p.liveness.is_some()
        || p.terminal.is_some()
        || !p.constraints.is_empty()
        || !p.step_properties.is_empty()
        || !p.step_constraints.is_empty()
    {
        return Err(Decline);
    }
    // Only validated scalar variants have canonical tags and inactive bits.
    // The check also requires full, constant replacements on writes to them.
    if layout.fields.iter().any(|f| matches!(f.ty, PackedTy::Variant { .. }))
        && Plan::verify(p).is_none()
    {
        return Err(Decline);
    }
    let mut order = vec![];
    let mut columns = vec![];
    for f in &layout.fields {
        if f.bit_offset.checked_add(f.ty.bits()).is_none_or(|end| end > layout.total_bits) {
            return Err(Decline);
        }
        match &f.ty {
            PackedTy::BitSet { bits, domain, .. } if *bits as usize == domain.len() => {
                for i in 0..*bits {
                    columns.push((i, (f.bit_offset + i) as u8));
                }
            }
            PackedTy::TotalMap { val, stride_bits, keys, bits, .. }
                if *stride_bits > 0
                    && *stride_bits == val.bits()
                    && (*stride_bits as usize) * keys.len() == *bits as usize =>
            {
                if let PackedTy::BitSet { bits, domain, .. } = val.as_ref()
                    && *bits as usize != domain.len()
                {
                    return Err(Decline);
                }
                // Raw bits alone do not prove canonical padding, variant
                // tags or payloads. Only the top-level validated case above
                // can enter this tier as an opaque scalar.
                let kind = ScalarKind::from_packed(val).map_err(|_| Decline)?;
                if matches!(kind, ScalarKind::RawBits { .. }) {
                    return Err(Decline);
                }
                limits(kind)?;
                for i in 0..*bits {
                    columns.push((i / stride_bits, (f.bit_offset + i) as u8));
                }
            }
            PackedTy::Enum { .. } | PackedTy::Variant { .. } => {
                limits(ScalarKind::from_packed(&f.ty).map_err(|_| Decline)?)?;
                order.extend((f.bit_offset..f.bit_offset + f.ty.bits()).map(|n| n as u8));
            }
            _ => return Err(Decline),
        }
    }
    columns.sort_unstable();
    order.extend(columns.into_iter().map(|(_, bit)| bit));
    if order.len() != layout.total_bits as usize {
        return Err(Decline);
    }
    Ok(order)
}
