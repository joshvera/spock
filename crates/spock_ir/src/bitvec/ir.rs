//! The typed operations emitted for fixed-width expressions. A backend must not
//! route these through its checked-i64 or floating-point arithmetic.
use serde::{Deserialize, Serialize};

use super::{ArithMode, ArithOp, BitOp, BitVecType, DivRemOp};
use crate::{Builtin, Domain, Expr, ExprKind, Pattern, Program, Step, Temporal, Ty, Type};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BvOp {
    Arith(ArithOp, ArithMode),
    DivRem(DivRemOp),
    Bits(BitOp),
    Not,
    /// Checked arithmetic negation.
    Neg,
    Lt,
    Le,
    Gt,
    Ge,
    /// Checked from Int, a range, or another fixed-width type.
    Cast(BitVecType),
    /// Checked conversion to Spock's signed 64-bit Int.
    ToInt,
}

impl BvOp {
    pub const fn arity(self) -> usize {
        match self {
            Self::Not | Self::Neg | Self::Cast(_) | Self::ToInt => 1,
            Self::Arith(..)
            | Self::DivRem(_)
            | Self::Bits(_)
            | Self::Lt
            | Self::Le
            | Self::Gt
            | Self::Ge => 2,
        }
    }

    /// Check the resolved operand and result types, including the arity, before lowering.
    pub fn check_types(
        self,
        program: &Program,
        args: &[Expr],
        result: Ty,
    ) -> Result<(), &'static str> {
        if args.len() != self.arity() {
            return Err("wrong number of arguments for a fixed-width operation");
        }
        let ty = |id: Ty| program.tys.get(id.index()).ok_or("unknown fixed-width operand type");
        let left = ty(args[0].ty)?;
        let out = ty(result)?;
        if let Self::Cast(to) = self {
            return if matches!(left, Type::Int | Type::Nat | Type::Range { .. } | Type::BitVec(_))
                && out == &Type::BitVec(to)
            {
                Ok(())
            } else {
                Err("a fixed-width cast needs an integer operand and the declared result width")
            };
        }
        if !matches!(left, Type::BitVec(_)) {
            return Err("a fixed-width operation needs a fixed-width operand");
        }
        if let [_, rhs] = args
            && ty(rhs.ty)? != left
        {
            return Err("both fixed-width operands must have the same width and signedness");
        }
        let expected = match self {
            Self::ToInt => &Type::Int,
            Self::Lt | Self::Le | Self::Gt | Self::Ge => &Type::Bool,
            _ => left,
        };
        if expected != out {
            return Err("wrong result type for fixed-width operation");
        }
        Ok(())
    }
}

impl Program {
    /// Whether a backend must support fixed-width scalars. In a well-typed program
    /// the type table suffices. Also recognize standalone literal, pattern and
    /// operation nodes in directly constructed IR so an unsupported backend cannot
    /// discard them while simplifying, even before type validation.
    pub fn uses_bitvec(&self) -> bool {
        if self.tys.iter().any(|t| matches!(t, Type::BitVec(_)))
            || self.consts.iter().filter_map(|c| c.value.as_ref()).any(expr_uses_bv)
            || self.fns.iter().any(|f| expr_uses_bv(&f.body))
        {
            return true;
        }
        for a in &self.actions {
            let mut found = false;
            a.body.visit(&mut |e| found |= node_uses_bv(e), &mut |_| {});
            if found
                || a.body.nodes().any(|s| {
                    matches!(s, Step::Match { arms, .. }
                if arms.iter().any(|(p, _)| pattern_uses_bv(p)))
                })
            {
                return true;
            }
        }
        let domain = |d: &Domain| matches!(d, Domain::Set(e) | Domain::Seq(e) if expr_uses_bv(e));
        self.model.properties.iter().any(|p| {
            p.formula.subformulas().any(|t| match t {
                Temporal::State(_, a) | Temporal::Step(_, a) => a.iter().any(expr_uses_bv),
                Temporal::Any(_, d, _)
                | Temporal::All(_, d, _)
                | Temporal::ExistsVar { domain: d, .. }
                | Temporal::ForallVar { domain: d, .. } => domain(d),
                _ => false,
            })
        }) || self
            .model
            .fairness
            .iter()
            .any(|f| f.args.iter().any(expr_uses_bv) || f.binders.iter().any(|(_, d)| domain(d)))
    }
}

fn expr_uses_bv(expr: &Expr) -> bool {
    let mut found = false;
    expr.visit(&mut |e| found |= node_uses_bv(e));
    found
}

fn node_uses_bv(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::BitVec(_) | ExprKind::Builtin(Builtin::BitVec(_), _) => true,
        ExprKind::Match { arms, .. } => arms.iter().any(|(p, _)| pattern_uses_bv(p)),
        _ => false,
    }
}

fn pattern_uses_bv(root: &Pattern) -> bool {
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        match node {
            Pattern::BitVec(_) => return true,
            Pattern::Ctor(_, _, ps)
            | Pattern::Struct(_, ps)
            | Pattern::Tuple(ps)
            | Pattern::Or(ps) => todo.extend(ps),
            _ => {}
        }
    }
    false
}
