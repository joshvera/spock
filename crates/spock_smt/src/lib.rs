//! SMT-backed bounded symbolic checking and automatic inductive proofs for spock (RFD0009).
//!
//! Translates [`spock_ir::Program`] into typed SMT-LIB2 and checks it with an external solver
//! (`z3` by default, or `cvc5`):
//!
//! - [`check_symbolic`]: bounded symbolic model checking up to `depth` steps (Apalache's niche).
//! - [`prove`]: automatic inductive-invariant proofs split per `(action, conjunct)` in parallel,
//!   with decoded two-state counterexamples to induction (TLAPS's common case).

mod cache;
mod cdcl;
mod decode;
mod encode;
mod epr;
mod prove;
mod sexp;
mod solver;
mod stack;
mod symbolic;

pub use decode::DecodedState;
pub use encode::EncodeError;
pub use prove::{
    Cti, Failure, ObligationKind, ProveOptions, ProveOutcome, ProveReport, UnknownObligation, prove,
};
pub use solver::{Solver, z3_gives_up_on_arrays, z3_version};
pub use symbolic::{
    CtiReachability, SymbolicOptions, SymbolicOutcome, SymbolicReport, TriageOptions,
    check_symbolic, triage_cti_reachability, triage_failure_ctis,
};
