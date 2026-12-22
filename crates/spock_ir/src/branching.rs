//! Branching-time state formulas (`Branching.lean`, `Bounded.lean`).
use serde::{Deserialize, Serialize};

use super::FnId;

/// Path quantifiers on progressing behaviors. Bounds count changes of the user state, not
/// visits or wall time. A deadlock still has its infinite stuttering behavior.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchOp {
    Possibly(Option<u32>),
    Always(Option<u32>),
    Inevitably(Option<u32>),
    PotentiallyAlways,
    /// One *non-stuttering* successor.
    PossiblyNext,
    /// Reach a target that has an infinite continuation satisfying the declared fairness.
    /// A bound applies only to changes before reaching that target.
    PossiblyFair(Option<u32>),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum BranchFormula {
    /// A closed predicate `fn(self: State) -> Bool`.
    State(FnId),
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Implies(Box<Self>, Box<Self>),
    Paths(BranchOp, Box<Self>),
}

impl BranchFormula {
    pub(crate) fn nodes(&self) -> impl Iterator<Item = (&Self, usize)> {
        let mut todo = vec![(self, 1)];
        std::iter::from_fn(move || {
            let (node, depth) = todo.pop()?;
            match node {
                Self::State(_) => {}
                Self::Not(p) | Self::Paths(_, p) => todo.push((p, depth + 1)),
                Self::And(p, q) | Self::Or(p, q) | Self::Implies(p, q) => {
                    todo.push((q, depth + 1));
                    todo.push((p, depth + 1));
                }
            }
            Some((node, depth))
        })
    }

    /// The path quantifiers used anywhere in this state formula.
    pub fn path_ops(&self) -> impl Iterator<Item = BranchOp> + '_ {
        self.nodes().filter_map(|(node, _)| match node {
            Self::Paths(op, _) => Some(*op),
            _ => None,
        })
    }

    /// The checker evaluates nested path operators bottom up. Bound their nesting before
    /// passing a source or a deserialized tree to code that clones and evaluates it.
    pub fn check_depth(&self) -> Result<(), &'static str> {
        let limit = if cfg!(target_arch = "wasm32") { 32 } else { 128 };
        if self.nodes().any(|(_, depth)| depth > limit) {
            Err("branching-time formula is nested too deeply")
        } else {
            Ok(())
        }
    }
}
