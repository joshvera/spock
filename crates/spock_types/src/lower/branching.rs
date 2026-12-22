//! The boundary between LTL (truth on a path) and CTL (truth at a state).
use super::{R, err};
use spock_ir::{BranchFormula as B, BranchOp, Temporal};
use spock_syntax::Span;

pub(super) fn operator(name: &str, changes: Option<u32>, span: Span) -> R<Option<BranchOp>> {
    Ok(Some(match name {
        "possibly" => BranchOp::Possibly(changes),
        "possibly_fair" => BranchOp::PossiblyFair(changes),
        "always_branch" => BranchOp::Always(changes),
        "always" if changes.is_some() => BranchOp::Always(changes),
        "inevitably" => BranchOp::Inevitably(changes),
        "potentially_always" | "possibly_next" if changes.is_some() => {
            return err(span, format!("within(k) does not bound {name}"));
        }
        "potentially_always" => BranchOp::PotentiallyAlways,
        "possibly_next" => BranchOp::PossiblyNext,
        _ => return Ok(None),
    }))
}

/// A closed state predicate and its Boolean combinations can be read in either logic.
/// `always` in CTL is `always_branch`; never silently read LTL `eventually` as AF.
pub(super) fn state_formula(t: Temporal, span: Span) -> R<Box<B>> {
    use Temporal as T;
    let branch = |t| state_formula(t, span);
    crate::grow_stack(|| {
        Ok(Box::new(match t {
            T::Branch(p) => return Ok(p),
            T::State(f, args) if args.is_empty() => B::State(f),
            T::Not(p) => B::Not(branch(*p)?),
            T::Implies(p, q) => B::Implies(branch(*p)?, branch(*q)?),
            T::Always(p) => B::Paths(BranchOp::Always(None), branch(*p)?),
            T::And(ps) => return fold(ps, B::And, span),
            T::Or(ps) => return fold(ps, B::Or, span),
            T::Step(..) => {
                return err(
                    span,
                    "a branching-time formula takes a predicate of one state, not a step",
                );
            }
            _ => {
                return err(
                    span,
                    "a branching-time operator needs a state predicate or a branching-time formula",
                );
            }
        }))
    })
}

fn fold(ps: Vec<Temporal>, combine: fn(Box<B>, Box<B>) -> B, span: Span) -> R<Box<B>> {
    let mut ps = ps.into_iter();
    let Some(first) = ps.next() else {
        return err(span, "expected a nonempty branching-time formula");
    };
    ps.try_fold(state_formula(first, span)?, |left, right| {
        Ok(Box::new(combine(left, state_formula(right, span)?)))
    })
}
