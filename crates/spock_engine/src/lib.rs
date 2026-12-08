//! Spock's engine (RFD0004): it compiles a checked model, a [`spock_ir::Program`], to
//! register bytecode over machine words, and checks it breadth first on every core, with one
//! lock-free set of the states seen so far.

pub mod conditions;
pub mod cover;
pub mod hash;
pub mod probability;
pub mod report;
pub mod requires;
pub mod seen;
pub(crate) mod store;
pub mod word;
pub mod writes;

mod bitvec;
pub(crate) mod branch;
pub(crate) mod clock;
pub(crate) mod code;
pub(crate) mod compile;
pub(crate) mod hoist;
pub(crate) mod layout;
pub(crate) mod live;
pub(crate) mod order;
pub(crate) mod pack;
pub(crate) mod past;
pub(crate) mod properties;
pub(crate) mod rt;
pub(crate) mod search;
pub(crate) mod split;
pub(crate) mod symmetry;
pub(crate) mod threads;
pub mod trace;
pub(crate) mod types;
pub(crate) mod vm;
pub mod walk;

pub use report::{
    Arm, ArmKind, Coverage, Ending, Options, Outcome, Report, SearchStats, State, Status, Value,
};
pub use rt::{ErrorKind, MAX_ELEMENTS};
pub use search::Seed;

/// What runs a model's compiled code (RFD0004, RFD0011). Both give the same answers; the
/// machine code is faster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Machine code, which Cranelift makes at run time. There is none in wasm, where no code
    /// may be made at run time.
    MachineCode,
    /// The VM's loop, which runs the bytecode an instruction at a time.
    Vm,
}

impl Default for Backend {
    /// In wasm, always the VM. Natively, `SPOCK_VM=1` selects the VM; unset, empty,
    /// or exactly `0` selects machine code. Other nonempty values also select the VM.
    fn default() -> Backend {
        let wasm = cfg!(target_family = "wasm");
        let flag = if wasm { None } else { std::env::var_os("SPOCK_VM") };
        Self::automatic(wasm, flag.as_deref())
    }
}

impl Backend {
    fn automatic(wasm: bool, flag: Option<&std::ffi::OsStr>) -> Self {
        if wasm || flag.is_some_and(|value| !value.is_empty() && value != "0") {
            Self::Vm
        } else {
            Self::MachineCode
        }
    }
}

/// Checks `program` on `options.workers` cores. Everything the engine can't do, from a
/// construct it doesn't compile yet to an error while checking, is an [`Outcome::Error`].
pub fn check(program: &spock_ir::Program, options: &Options) -> Report {
    check_on(program, options, Backend::default())
}

/// [`check`], with the code run by `backend`.
pub fn check_on(program: &spock_ir::Program, options: &Options, backend: Backend) -> Report {
    search::check(program, options, backend)
}

/// [`check`], and then, if nothing was violated, the actions of `next` with a shortest
/// behavior ending in a step of each, and those no reachable state takes (RFD0008, slice 4).
/// The coverage is `None` when the check found a problem; a model it can't cover yet (one with
/// constraints) is an [`Outcome::Error`]. Under a symmetry each witness is a real behavior,
/// with the atoms the search found it with, and an action is reached up to a renaming.
pub fn cover_actions(program: &spock_ir::Program, options: &Options) -> (Report, Option<Coverage>) {
    search::cover_actions(program, options, Backend::default())
}

/// A random walk through `program`'s model ([`walk`]): the initial states are checked as
/// `check` checks them, then no state is explored but the walk's. The walk, or why there is
/// none, is left in `walk.found`.
pub fn walk(program: &spock_ir::Program, options: &Options, walk: &walk::Walk) -> Report {
    search::walk(program, options, Backend::default(), walk)
}

/// Many walks of `program`'s model ([`walk::Walks`]), with one compilation and one check of
/// the initial states: each walk, and the report a [`walk`] of it alone would give, goes to
/// `walks.each` as it ends. The report returned is the run's: the initial states' answer, or
/// what stopped the run.
pub fn walks(program: &spock_ir::Program, options: &Options, walks: &walk::Walks<'_>) -> Report {
    search::walks(program, options, Backend::default(), walks)
}

/// [`check`], and each arm of the model's decisions (an `if` that isn't a `require`, a
/// `match`) with whether some reachable state's step took it. An arm in a function inlined
/// in several places is one arm, at its place in the source. An arm the compiler decided
/// (a closed expression worked out before the search) is never taken.
pub fn check_arms(program: &spock_ir::Program, options: &Options) -> (Report, Vec<(Arm, bool)>) {
    search::check_arms(program, options, Backend::default())
}

/// [`walk`], and each arm with whether a successor of a state the walk visited took it:
/// every successor of each visited state counts, not only the one the walk chose.
pub fn walk_arms(
    program: &spock_ir::Program,
    options: &Options,
    walk: &walk::Walk,
) -> (Report, Vec<(Arm, bool)>) {
    search::walk_arms(program, options, Backend::default(), walk)
}

/// The shortest behaviors to the states a replay of `reach`'s inputs goes through
/// ([`walk::Reach`]): the initial states are checked as `check` checks them, the inputs
/// replayed, then the levels searched until each of those states is found. What it found is
/// left in `reach.found`; the report says why the search stopped short, if it did.
pub fn reach(program: &spock_ir::Program, options: &Options, reach: &walk::Reach<'_>) -> Report {
    search::reach(program, options, Backend::default(), reach)
}

/// Replays a case ([`walk::Replay`]): the initial states are checked as `check` checks them,
/// then the case's inputs are replayed from each until one agrees with what the case expects of
/// every input. Where the model disagrees is left in `replay.found`.
pub fn replay(program: &spock_ir::Program, options: &Options, replay: &walk::Replay<'_>) -> Report {
    search::replay(program, options, Backend::default(), replay)
}

/// Evaluates `program`'s constants, assumptions, and initial states (checking `TypeOK`,
/// invariants, and state constraints on every initial state with full TLC parity), returning
/// either a finished [`Report`] or the decoded constants and initial frontier states for an
/// alternate backend (such as `spock_gpu`).
pub fn seed(program: &spock_ir::Program, options: &Options) -> Seed {
    search::seed(program, options, Backend::default())
}

/// Checks a trace of a system's run against `program`'s model (RFD0008): whether some
/// behavior of the model matches every event of `trace`, and if none does, the first event no
/// behavior explains and why. Everything that stops the check before it has an answer is a
/// [`trace::Outcome::Error`].
pub fn validate(
    program: &spock_ir::Program,
    trace: &spock_ir::Trace,
    options: &trace::Options,
) -> trace::Report {
    validate_on(program, trace, options, Backend::default())
}

/// [`validate`], with the code run by `backend`.
pub fn validate_on(
    program: &spock_ir::Program,
    trace: &spock_ir::Trace,
    options: &trace::Options,
    backend: Backend,
) -> trace::Report {
    crate::trace::validate(program, trace, options, backend).0
}

/// [`validate`], and each arm of the model's decisions with whether a step the check computed
/// took it ([`trace::Arms`]).
pub fn validate_arms(
    program: &spock_ir::Program,
    trace: &spock_ir::Trace,
    options: &trace::Options,
) -> (trace::Report, trace::Arms) {
    let options = trace::Options { arms: true, ..options.clone() };
    crate::trace::validate(program, trace, &options, Backend::default())
}

/// Checks several logs of one run against `program`'s model (RFD0008, slice 3): whether some
/// behavior of the model matches some interleaving of their events that keeps each log's order
/// and every edge between them. Every such interleaving is searched, so a rejection is as exact
/// as [`validate`]'s.
pub fn validate_logs(
    program: &spock_ir::Program,
    logs: &spock_ir::Logs,
    options: &trace::Options,
    search: trace::Search,
) -> trace::LogsReport {
    crate::trace::validate_logs(program, logs, options, search, Backend::default(), false)
}

/// [`validate_logs`], measuring the search too: its [`trace::Stats`], with a second, reduced
/// breadth first search to bound what a partial-order reduction could save (F0002). The
/// answer is the unmeasured search's; its time and `generated` include the measuring.
pub fn validate_logs_stats(
    program: &spock_ir::Program,
    logs: &spock_ir::Logs,
    options: &trace::Options,
    search: trace::Search,
) -> trace::LogsReport {
    crate::trace::validate_logs(program, logs, options, search, Backend::default(), true)
}

#[cfg(test)]
mod backend_tests {
    use std::ffi::OsStr;

    use super::Backend;

    #[test]
    fn native_vm_flag_is_off_when_unset_empty_or_zero() {
        for flag in [None, Some(""), Some("0")] {
            assert_eq!(Backend::automatic(false, flag.map(OsStr::new)), Backend::MachineCode);
        }
    }

    #[test]
    fn native_vm_flag_accepts_nonempty_values_other_than_zero() {
        for flag in ["1", "true", "legacy", "00"] {
            assert_eq!(Backend::automatic(false, Some(OsStr::new(flag))), Backend::Vm);
        }
    }

    #[test]
    fn wasm_always_selects_vm() {
        for flag in [None, Some(""), Some("0"), Some("1")] {
            assert_eq!(Backend::automatic(true, flag.map(OsStr::new)), Backend::Vm);
        }
    }
}
