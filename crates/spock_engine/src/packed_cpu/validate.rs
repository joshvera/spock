//! Admission is deliberately narrower than the GPU evaluator. There are no dynamic
//! faults left after this pass. That lets the block evaluate boolean operands eagerly.
use crate::packed::layout::{PackedTy, StateLayout};
use crate::packed::lower::{
    FieldWrite, PBinOp, PExpr, PackedProgram, PreStep, ScalarKind, StateRef,
};

/// A guarded map update (e.g. a migrated EXCEPT) can retain a literal
/// bounds check after the key has been enumerated. Fold only pure, ground
/// comparisons. The resulting write still passes the full admission check.
pub(super) fn fold_ground_writes(p: &mut PackedProgram) {
    fn comparison(e: &PExpr) -> Option<bool> {
        let PExpr::Bin { op, lhs, rhs } = e else { return None };
        let (PExpr::Int(a), PExpr::Int(b)) = (&**lhs, &**rhs) else { return None };
        Some(match op {
            PBinOp::Ge => a >= b,
            PBinOp::Lt => a < b,
            PBinOp::Le => a <= b,
            PBinOp::Gt => a > b,
            PBinOp::Eq => a == b,
            PBinOp::Ne => a != b,
            _ => return None,
        })
    }
    for action in &mut p.actions {
        for write in &mut action.writes {
            let FieldWrite::Scalar { value, .. } = write else { continue };
            let PExpr::If { cond, then, otherwise } = value else { continue };
            let PExpr::Bin { op: PBinOp::And, lhs, rhs } = &**cond else { continue };
            if let (Some(a), Some(b)) = (comparison(lhs), comparison(rhs)) {
                let branch = if a && b { then } else { otherwise };
                *value = std::mem::replace(branch, PExpr::Bool(false));
            }
        }
    }
}

pub(super) struct Plan<'a>(&'a PackedProgram);

impl<'a> Plan<'a> {
    pub(super) fn program(&self) -> &'a PackedProgram {
        self.0
    }

    pub(super) fn verify(p: &'a PackedProgram) -> Option<Self> {
        let layout = &p.layout;
        if !(1..=63).contains(&layout.total_bits)
            || !(1..=128).contains(&p.actions.len())
            || p.liveness.is_some()
            || p.terminal.is_some()
            || !p.constraints.is_empty()
            || !p.step_constraints.is_empty()
            || !p.step_properties.is_empty()
            || !layout.fields.iter().all(|f| supported(&f.ty))
        {
            return None;
        }
        // Bound both compilation and the amount of work between budget checks.
        let mut nodes = 8192usize;
        for (_, inv) in &p.invariants {
            if mask(inv, layout.total_bits, &mut nodes, 0)? > 1 {
                return None;
            }
        }
        for a in &p.actions {
            for step in &a.pre {
                let PreStep::Guard(g) = step else { return None };
                if mask(g, layout.total_bits, &mut nodes, 0)? > 1 {
                    return None;
                }
            }
            let mut written = 0;
            for write in &a.writes {
                let FieldWrite::Scalar { bit_offset, kind, value, .. } = write else { return None };
                let offset = *bit_offset;
                let ty = target(layout, offset)?;
                let width = ty.bits();
                if width != kind.bits() || offset + width > layout.total_bits {
                    return None;
                }
                let limit = (1u64 << width) - 1;
                if written & (limit << offset) != 0
                    || mask(value, layout.total_bits, &mut nodes, 0)? > limit
                {
                    return None;
                }
                written |= limit << offset;
                match (ty, kind, value) {
                    (PackedTy::Bool, ScalarKind::Bool, _) => {}
                    (PackedTy::BitSet { domain, .. }, ScalarKind::BitSet64 { .. }, _)
                        if domain.len() == width as usize => {}
                    (PackedTy::Enum { count, .. }, ScalarKind::Enum { .. }, PExpr::Int(i))
                        if *i >= 0 && *i < i64::from(*count) => {}
                    (
                        PackedTy::Variant { tag_bits, ctors, .. },
                        ScalarKind::RawBits { .. },
                        PExpr::Int(i),
                    ) => {
                        let raw = u64::try_from(*i).ok()?;
                        let tag = raw & ((1u64 << tag_bits) - 1);
                        let fields = ctors.get(tag as usize)?;
                        // A nullary constructor must not retain inactive payload bits.
                        if fields.is_empty() && raw != tag {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
        }
        Some(Self(p))
    }
}

fn supported(ty: &PackedTy) -> bool {
    match ty {
        PackedTy::Bool | PackedTy::Enum { .. } | PackedTy::BitSet { .. } => true,
        PackedTy::TotalMap { val, stride_bits, .. } => {
            *stride_bits == val.bits()
                && *stride_bits > 0
                && matches!(**val, PackedTy::Enum { .. } | PackedTy::Bool)
        }
        PackedTy::Variant { tag_bits, ctors, dense_spans: None, bits, .. } => {
            *bits == *tag_bits + 1
                && ctors.iter().all(|fields| match fields.as_slice() {
                    [] => true,
                    [f] => f.bit_offset == *tag_bits && matches!(f.ty, PackedTy::Bool),
                    _ => false,
                })
        }
        _ => false,
    }
}

// Only complete scalar replacements or a fixed, in-domain total map slot.
pub(super) fn target(layout: &StateLayout, offset: u32) -> Option<&PackedTy> {
    for f in &layout.fields {
        let Some(delta) = offset.checked_sub(f.bit_offset) else { continue };
        if delta >= f.ty.bits() {
            continue;
        }
        return match &f.ty {
            PackedTy::TotalMap { keys, val, stride_bits, .. }
                if delta.is_multiple_of(*stride_bits)
                    && (delta / stride_bits) < keys.len() as u32 =>
            {
                Some(val)
            }
            PackedTy::TotalMap { .. } => None,
            ty if delta == 0 => Some(ty),
            _ => None,
        };
    }
    None
}

/// Over-approximate the set of bits a pure expression can set. Reject any write
/// that could spill into its neighbour, even if the guard seems to exclude it.
fn mask(e: &PExpr, width: u32, nodes: &mut usize, depth: usize) -> Option<u64> {
    if depth > 128 {
        return None;
    }
    *nodes = nodes.checked_sub(1)?;
    let mut child = |v| mask(v, width, nodes, depth + 1);
    Some(match e {
        PExpr::Int(i) => u64::try_from(*i).ok()?,
        PExpr::Bits(x) => *x,
        PExpr::Bool(x) => u64::from(*x),
        PExpr::Read { which: StateRef::Cur, bit_offset, kind }
            if matches!(
                kind,
                ScalarKind::Enum { .. }
                    | ScalarKind::Bool
                    | ScalarKind::BitSet64 { .. }
                    | ScalarKind::RawBits { .. }
            ) && kind.bits() > 0
                && bit_offset.checked_add(kind.bits())? <= width =>
        {
            (1u64 << kind.bits()) - 1
        }
        PExpr::Bin { op, lhs, rhs } => {
            let a = child(lhs)?;
            let b = child(rhs)?;
            match op {
                PBinOp::And | PBinOp::Or if a <= 1 && b <= 1 => 1,
                PBinOp::Eq | PBinOp::Ne | PBinOp::Gt | PBinOp::Ge | PBinOp::Le | PBinOp::Lt => 1,
                PBinOp::BitOr => a | b,
                PBinOp::BitAnd => a & b,
                PBinOp::BitDiff => a,
                _ => return None,
            }
        }
        PExpr::BitLen(v) => {
            child(v)?;
            // A population count is in 0..=64. Any of the low seven bits can be set.
            0x7f
        }
        PExpr::Not(v) if child(v)? <= 1 => 1,
        PExpr::BitIn { idx, set, domain_len } => {
            let PExpr::Int(i) = **idx else { return None };
            if i < 0 || i >= i64::from(*domain_len) || i >= 64 {
                return None;
            }
            child(set)?;
            1
        }
        _ => return None,
    })
}

/// An invariant failure needs the exact first arrival, not just an equal edge set.
/// Both engines visit Any arms in source order and dynamic enum sets in
/// constructor order. Literal choices can be unrolled in source order by
/// packed lowering even when the VM sorts them, so exclude those and all
/// other choice domains. Inspect callees too, including non-tail binds.
pub(super) fn ordered_sets(program: &spock_ir::Program, layout: &StateLayout) -> bool {
    layout.fields.iter().all(|f| matches!(f.ty, PackedTy::BitSet { .. }))
        && ordered_choices(program)
}

pub(super) fn ordered_choices(program: &spock_ir::Program) -> bool {
    use spock_ir::{BinOp, Domain, ExprKind, Step, Type, TypeDefKind};
    let mut todo: Vec<_> = program.actions.iter().map(|a| &a.body).collect();
    while let Some(step) = todo.pop() {
        match step {
            Step::Yield(_) | Step::Stop => {}
            Step::Any(arms) => todo.extend(arms),
            Step::Let { then, .. } | Step::Bind { then, .. } => todo.push(then),
            Step::If { then, otherwise, .. } => {
                todo.push(then);
                todo.push(otherwise);
            }
            Step::OneOf { domain: Domain::Type(ty), then, .. } => {
                // Both values_of and finite_domain enumerate nullary
                // constructors and atoms by declaration index.
                let Type::Def(id) = program.ty(*ty) else { return false };
                match &program.def(*id).kind {
                    TypeDefKind::Variant(cs) if cs.iter().all(|c| c.fields.is_empty()) => {}
                    TypeDefKind::Atoms(_) => {}
                    _ => return false,
                }
                todo.push(then);
            }
            Step::OneOf { domain: Domain::Set(e), then, .. } => {
                if !matches!(e.kind, ExprKind::Field(..) | ExprKind::Binary(BinOp::Diff, ..)) {
                    return false;
                }
                let Type::Set(elem) = program.ty(e.ty) else { return false };
                let Type::Def(id) = program.ty(*elem) else { return false };
                let TypeDefKind::Variant(ctors) = &program.def(*id).kind else { return false };
                if !ctors.iter().all(|c| c.fields.is_empty()) {
                    return false;
                }
                todo.push(then);
            }
            _ => return false,
        }
    }
    true
}
