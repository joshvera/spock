//! Shared proof and triage evidence, independent of their execution and progress observers.

use serde::{Deserialize, Serialize};

use crate::decode::DecodedState;

/// Kind of proof obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObligationKind {
    Vacuity,
    InitType,
    InitInductive,
    InitProperty,
    StepType,
    StepInductive,
    SafetyInvariant,
    StepProperty,
    /// Evaluation well-definedness (division by zero, missing map key, out-of-bounds sequence,
    /// empty `min`/`max`/`head`/`tail`, or unsatisfiable `choose` witness).
    WellDefined,
}

/// Result of checking whether a CTI's `pre` state is reachable from `init` within a bounded
/// number of steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CtiReachability {
    /// The CTI pre-state is genuinely reachable from `init` in `witness.len() - 1` steps:
    /// this indicates a real protocol violation rather than a merely weak inductive invariant.
    Reachable { witness: Vec<DecodedState> },
    /// No valid behavior of length `<= depth` reaches the CTI pre-state: the pre-state may be
    /// unreachable, suggesting `inductive` needs strengthening.
    Unreachable { depth: usize },
}
