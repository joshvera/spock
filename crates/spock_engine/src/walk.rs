//! Random walks through a model (`spock walk`): from an initial state, take `steps` steps,
//! each chosen at random among the state's successors that change it, and stop sooner at a
//! state whose only successors are stutters. The walk is the input of a test whose length a
//! shortest witness can't give: a long random prefix that a shrinker later cuts down.
//!
//! Each step picks an action first, uniformly among the actions with a move, then one of that
//! action's moves, so an action with many arguments isn't picked more often for it.
//!
//! The seed contract: the same binary, spec, model, seed and step count give the same walk,
//! whatever the number of workers. The initial state is the seed's pick among the initial
//! states in TLC's order, and each step the seed's pick among the actions in the order `next`
//! first emits them, then among that action's moves in the order `next` emits them. Editing
//! the spec or the model may change every walk, so a test should keep the walk's inputs (a
//! pinned case), never its seed.
//!
//! Walks and reaches both refuse a model with a symmetry or with state or step constraints:
//! a replay of the inputs outside the search can't tell which steps the constraints allow.

use std::sync::Mutex;

use crate::report::{Report, State};

/// A walk to take: its seed, and the most steps it takes.
#[derive(Debug, Default)]
pub struct Walk {
    pub seed: u64,
    pub steps: u32,
    /// Weights of actions in the action pick (`--weight ACTION=N`); an action not listed
    /// weighs 1. A weight of 0 never picks the action while another has a move.
    pub weights: Vec<(spock_ir::ActionId, u32)>,
    /// Only actions with an id below this are picked; the others (goal actions a cover adds,
    /// [`crate::cover::cover_by_walks`]) are only noted where they have a successor, in
    /// [`Walked::goals`]. `None`: every action is picked.
    pub pick_below: Option<usize>,
    /// The walk, once it has run.
    pub found: Mutex<Walked>,
}

/// A walk taken.
#[derive(Debug, Default, Clone)]
pub struct Walked {
    /// The behavior: the initial state, then each step, under its action and arguments.
    pub trace: Vec<State>,
    /// Why the walk ended.
    pub stopped: Stopped,
    /// The steps (1-based, as in the trace) whose input, the action and its arguments, the
    /// model also takes to another state: a replay of the walk's inputs can't pin one state
    /// there.
    pub ambiguous: Vec<usize>,
    /// Why there is no walk, if there isn't one.
    pub refused: Option<Refused>,
    /// With [`Walk::pick_below`]: each unpicked action with a successor at some state of the
    /// walk, at the first such state: the trace index, and that successor's arguments and
    /// state.
    pub goals: Vec<(spock_ir::ActionId, usize, State)>,
    /// What each step was offered, one entry per step taken: the actions the pick chose among,
    /// in the order `next` first emits them, each with its number of moves there (its
    /// successors that change the state). The pick weighs actions, not moves, so a move
    /// count is what the action's pick then chooses among.
    pub offered: Vec<Vec<(spock_ir::ActionId, u32)>>,
}

/// Many walks of one model in one run ([`crate::walks`]): the model is compiled and its
/// initial states checked once, then each walk is taken in turn, from the same initial
/// states, as [`crate::walk`] would take it alone. `each` gets every walk as it ends, in
/// order: its index in `walks`, the report a [`crate::walk`] of it alone would give, and
/// the walk (taken out of its `found`).
pub struct Walks<'a> {
    pub walks: &'a [Walk],
    pub each: &'a (dyn Fn(usize, Report, Walked) + Sync),
}

/// Why a walk ended.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// It took the most steps it may.
    #[default]
    Limit,
    /// It reached a state with no step but stutters.
    NoMoves,
    /// The last state it took breaks an invariant or its types, or the step to it breaks a
    /// step property: the walk's outcome says which.
    Violated,
}

impl Stopped {
    /// The name the JSON output uses.
    pub fn name(self) -> &'static str {
        match self {
            Stopped::Limit => "limit",
            Stopped::NoMoves => "no_moves",
            Stopped::Violated => "violated",
        }
    }
}

/// Why a walk or a reach didn't run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The model has a symmetry.
    Symmetry,
    /// The model has state or step constraints.
    Constraints,
    /// The model has no initial state.
    NoInitialState,
    /// The model takes no step for input `at` (0-based) after the ones before it.
    NotTaken { at: usize },
    /// The model takes input `at` (0-based) to more than one state.
    Ambiguous { at: usize },
}

impl Refused {
    /// The name the JSON output uses.
    pub fn kind(self) -> &'static str {
        match self {
            Refused::Symmetry => "symmetry",
            Refused::Constraints => "constraints",
            Refused::NoInitialState => "no_initial_state",
            Refused::NotTaken { .. } => "not_taken",
            Refused::Ambiguous { .. } => "ambiguous",
        }
    }

    /// The input it is about, if any (0-based).
    pub fn at(self) -> Option<usize> {
        match self {
            Refused::NotTaken { at } | Refused::Ambiguous { at } => Some(at),
            _ => None,
        }
    }

    /// For people.
    pub fn message(self, command: &str) -> String {
        match self {
            Refused::Symmetry => format!("spock {command} doesn't support a model with a symmetry"),
            Refused::Constraints => {
                format!("spock {command} doesn't support state or step constraints")
            }
            Refused::NoInitialState => "the model has no initial state".into(),
            Refused::NotTaken { at } => format!("the model takes no step for input {}", at + 1),
            Refused::Ambiguous { at } => {
                format!("the model takes input {} to more than one state", at + 1)
            }
        }
    }
}

/// A reach to search for (`spock reach`): the inputs of a behavior, each an action and its
/// arguments, which the model replays from an initial state; then a breadth-first search, for
/// each place `i` of the replay, for a shortest behavior to a state the inputs from `i` on
/// replay from (the last place's: any state). A shrinker swaps a long prefix of a failing input
/// for that shorter one (the model jump).
pub struct Reach<'a> {
    /// How many inputs there are.
    pub inputs: usize,
    /// Whether the `i`th input is a step of `action` with `args`.
    pub matches: &'a (dyn Fn(usize, spock_ir::ActionId, &[crate::Value]) -> bool + Sync),
    /// What the search found, once it has run.
    pub found: Mutex<Reached>,
}

/// What a case says the model does with one of its inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// The model takes it.
    Taken,
    /// The model refuses it: no step of its action with its arguments is enabled.
    Refused,
    /// Either: a step the implementation can't be told to take or refuse.
    Either,
}

/// A case to replay (`spock cases check`): its inputs, each an action and its arguments, and
/// what the model must do with each, from some initial state.
pub struct Replay<'a> {
    /// What the model must do with each input, in order.
    pub expect: &'a [Expect],
    /// Whether the `i`th input is a step of `action` with `args`.
    pub matches: &'a (dyn Fn(usize, spock_ir::ActionId, &[crate::Value]) -> bool + Sync),
    /// Where the model first disagrees with the case, once it has run: the first input no
    /// behavior of the model so far does as the case expects. `None` when one agrees with every
    /// input.
    pub found: Mutex<Option<Disagreement>>,
}

/// The first input of a [`Replay`] the model doesn't take as the case expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disagreement {
    /// Its place in the case.
    pub input: usize,
    /// Whether the model took it (the case expected a refusal) or refused it.
    pub taken: bool,
}

/// What a [`Reach`] found.
#[derive(Debug, Default, Clone)]
pub struct Reached {
    /// How many of the inputs the model took, from the initial state that took the most.
    pub replayed: usize,
    /// For each place of the replay, the initial one first: a shortest behavior to a state
    /// the rest of the inputs replay from, or `None` if the search stopped (at
    /// `--max-distinct`) before reaching one.
    pub paths: Vec<Option<Vec<State>>>,
    /// Whether every place was reached.
    pub complete: bool,
    /// Whether the search stopped at `--max-distinct`.
    pub budget_spent: bool,
    /// Why the reach didn't run, if it didn't.
    pub refused: Option<Refused>,
}

/// SplitMix64: small, seeded and the same on every platform.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Rng(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in `0..n`, `n > 0`, by rejection, so every number is equally likely.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        let n = n as u64;
        let zone = u64::MAX - u64::MAX % n;
        loop {
            let x = self.next();
            if x < zone {
                return (x % n) as usize;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Rng;

    #[test]
    fn the_same_seed_gives_the_same_picks() {
        let picks = |seed| {
            let mut rng = Rng::new(seed);
            (0..32).map(|_| rng.below(7)).collect::<Vec<_>>()
        };
        assert_eq!(picks(42), picks(42));
        assert_ne!(picks(42), picks(43));
        assert!(picks(1).iter().all(|&p| p < 7));
    }
}
