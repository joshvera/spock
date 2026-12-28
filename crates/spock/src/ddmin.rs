//! Verified delta-debugging (`ddmin`) shrinker.
//!
//! Implements the exact state machine specified and proved in `specs/ddmin.spock`:
//! - Zeller's `ddmin` (subsets `Δ_i` first, then complements `∇_i`, skipping redundant
//!   complements at `n == 2` where `∇_0 == Δ_1` and `∇_1 == Δ_0`).
//! - Exact failing-prefix truncation: an oracle returning `Some((prefix_len, witness))`
//!   shrinks directly to `candidate[..prefix_len]` (`1 <= prefix_len <= candidate.len()`).
//! - Attempt budget (`max_attempts`): stops cleanly in `Phase::Budget` if exhausted while
//!   preserving soundness and monotonicity; reaching `Phase::Minimal` guarantees
//!   **1-minimality** (no single-element deletion reproduces the failure).

use serde_json::{Value, json};

/// Control phase of the `ddmin` state machine (matches `type Phase` in `specs/ddmin.spock`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Subset,
    Complement,
    Minimal,
    Budget,
}

impl Phase {
    pub fn as_spock_tag(self) -> &'static str {
        match self {
            Self::Subset => "Subset",
            Self::Complement => "Complement",
            Self::Minimal => "Minimal",
            Self::Budget => "Budget",
        }
    }
}

/// Observable state snapshot matching `struct State` in `specs/ddmin.spock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub best_len: usize,
    pub n: usize,
    pub phase: Phase,
    pub idx: usize,
    pub attempts: usize,
    pub verified_singles: usize,
}

impl Snapshot {
    /// Encode as an NDJSON trace event matching `specs/ddmin.spock`'s `State`.
    pub fn to_trace_json(self, action: Option<&str>, args: &[usize]) -> Value {
        let state = json!({
            "best_len": self.best_len,
            "n": self.n,
            "phase": self.phase.as_spock_tag(),
            "idx": self.idx,
            "attempts": self.attempts,
            "verified_singles": self.verified_singles,
        });
        match action {
            Some(act) => json!({ "action": act, "args": args, "state": state }),
            None => json!({ "state": state }),
        }
    }
}

/// Result of running `ddmin::shrink`.
#[derive(Debug, Clone)]
pub struct ShrinkOutcome<T, W> {
    /// Shortest failing sequence found (guaranteed `1 <= best.len() <= initial.len()`).
    pub best: Vec<T>,
    /// Witness returned by the oracle for `best`, or `None` if no shorter sequence failed.
    pub witness: Option<W>,
    /// Terminal phase (`Phase::Minimal` guarantees 1-minimality; `Phase::Budget` hit the cap).
    pub phase: Phase,
    /// Total number of oracle evaluations performed.
    pub attempts: usize,
}

/// Default shrink attempt cap for driver-backed counterexample minimization.
pub const DEFAULT_MAX_ATTEMPTS: usize = 96;

/// Shrink a failing sequence `initial` to a 1-minimal failing subsequence (or until
/// `max_attempts` oracle calls have been spent).
///
/// The oracle `test_candidate(candidate)` returns `Some((prefix_len, witness))` when
/// `candidate[..prefix_len]` (`1 <= prefix_len <= candidate.len()`) reproduces the same
/// failure class, or `None` otherwise.
pub fn shrink<T: Clone, W, F>(
    initial: &[T],
    max_attempts: usize,
    test_candidate: F,
) -> ShrinkOutcome<T, W>
where
    F: FnMut(&[T]) -> Option<(usize, W)>,
{
    shrink_observed(initial, max_attempts, test_candidate, |_, _, _| {})
}

/// Same as [`shrink`], invoking `observe(action, args, snapshot)` on the initial state and
/// after every state-machine transition (for trace-conformance verification against
/// `specs/ddmin.spock`).
pub fn shrink_observed<T: Clone, W, F, O>(
    initial: &[T],
    max_attempts: usize,
    mut test_candidate: F,
    mut observe: O,
) -> ShrinkOutcome<T, W>
where
    F: FnMut(&[T]) -> Option<(usize, W)>,
    O: FnMut(Option<&str>, &[usize], Snapshot),
{
    let mut best = initial.to_vec();
    let mut witness: Option<W> = None;

    let mut state = Snapshot {
        best_len: best.len(),
        n: 2,
        phase: if best.len() <= 1 { Phase::Minimal } else { Phase::Subset },
        idx: 0,
        attempts: 0,
        verified_singles: if best.len() <= 1 { best.len() } else { 0 },
    };
    observe(None, &[], state);

    while matches!(state.phase, Phase::Subset | Phase::Complement) {
        if state.attempts == max_attempts {
            state.phase = Phase::Budget;
            observe(Some("State::budget_exhausted"), &[], state);
            break;
        }

        let l = best.len();
        let start = (state.idx * l) / state.n;
        let end = ((state.idx + 1) * l) / state.n;

        match state.phase {
            Phase::Subset => {
                let cand = &best[start..end];
                state.attempts += 1;
                if let Some((raw_prefix_len, w)) = test_candidate(cand)
                    && raw_prefix_len >= 1
                    && raw_prefix_len <= cand.len()
                    && raw_prefix_len < l
                {
                    best = cand[..raw_prefix_len].to_vec();
                    witness = Some(w);
                    state.best_len = raw_prefix_len;
                    state.n = 2;
                    state.idx = 0;
                    state.phase = if raw_prefix_len <= 1 { Phase::Minimal } else { Phase::Subset };
                    state.verified_singles = if raw_prefix_len <= 1 { raw_prefix_len } else { 0 };
                    observe(Some("State::subset_hit"), &[raw_prefix_len], state);
                } else {
                    let next_verified = if state.n == 2 && l == 2 { state.idx + 1 } else { 0 };
                    if state.idx + 1 < state.n {
                        state.idx += 1;
                        state.verified_singles = next_verified;
                    } else if state.n == 2 {
                        if l == 2 {
                            state.phase = Phase::Minimal;
                            state.idx = 0;
                            state.verified_singles = 2;
                        } else {
                            state.n = l.min(4);
                            state.phase = Phase::Subset;
                            state.idx = 0;
                            state.verified_singles = 0;
                        }
                    } else {
                        state.phase = Phase::Complement;
                        state.idx = 0;
                        state.verified_singles = 0;
                    }
                    observe(Some("State::subset_miss"), &[], state);
                }
            }
            Phase::Complement => {
                let mut cand = Vec::with_capacity(l - (end - start));
                cand.extend_from_slice(&best[..start]);
                cand.extend_from_slice(&best[end..]);
                state.attempts += 1;
                if let Some((raw_prefix_len, w)) = test_candidate(&cand)
                    && raw_prefix_len >= 1
                    && raw_prefix_len <= cand.len()
                    && raw_prefix_len < l
                {
                    best = cand[..raw_prefix_len].to_vec();
                    witness = Some(w);
                    state.best_len = raw_prefix_len;
                    state.idx = 0;
                    if raw_prefix_len <= 1 {
                        state.n = 2;
                        state.phase = Phase::Minimal;
                        state.verified_singles = raw_prefix_len;
                    } else {
                        state.n = raw_prefix_len.min((state.n - 1).max(2));
                        state.phase = Phase::Subset;
                        state.verified_singles = 0;
                    }
                    observe(Some("State::complement_hit"), &[raw_prefix_len], state);
                } else {
                    let next_verified = if state.n == l { state.idx + 1 } else { 0 };
                    if state.idx + 1 < state.n {
                        state.idx += 1;
                        state.verified_singles = next_verified;
                    } else if state.n == l {
                        state.phase = Phase::Minimal;
                        state.idx = 0;
                        state.verified_singles = l;
                    } else {
                        state.n = l.min(state.n * 2);
                        state.phase = Phase::Subset;
                        state.idx = 0;
                        state.verified_singles = 0;
                    }
                    observe(Some("State::complement_miss"), &[], state);
                }
            }
            Phase::Minimal | Phase::Budget => break,
        }
    }

    ShrinkOutcome { best, witness, phase: state.phase, attempts: state.attempts }
}
