//! Random walks through a model (`spock walk`): from an initial state, take `steps` steps,
//! each chosen at random among the state's successors that change it, and stop sooner at a
//! state whose only successors are stutters. The walk is the input of a test whose length a
//! shortest witness can't give: a long random prefix that a shrinker later cuts down.
//!
//! The seed contract: the same binary, spec, model, seed and step count give the same walk,
//! whatever the number of workers. The initial state is the seed's pick among the initial
//! states in TLC's order, and each step the seed's pick among the successors in the order
//! `next` emits them. Editing the spec or the model may change every walk, so a test should
//! keep the walk's inputs (a pinned case), never its seed.

/// A walk to take: its seed, and the most steps it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Walk {
    pub seed: u64,
    pub steps: u32,
}

/// A reach to search for (`spock reach`): the inputs of a behavior, each an action and its
/// arguments, which the model replays from an initial state; then a breadth-first search for
/// a shortest behavior to each state the replay went through. A shrinker swaps a long prefix of
/// a failing input for the shortest one to the same state (the model jump).
pub struct Reach<'a> {
    /// How many inputs there are.
    pub inputs: usize,
    /// Whether the `i`th input is a step of `action` with `args`.
    pub matches: &'a (dyn Fn(usize, spock_ir::ActionId, &[crate::Value]) -> bool + Sync),
    /// What each place's target is.
    pub goal: Goal,
    /// What the search found, once it has run.
    pub found: std::sync::Mutex<Reached>,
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
    /// Where the model first disagrees with the case, from the initial state that agrees
    /// longest, once it has run; `None` when some initial state agrees with every input.
    pub found: std::sync::Mutex<Option<Disagreement>>,
}

/// The first input of a [`Replay`] the model doesn't take as the case expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disagreement {
    /// Its place in the case.
    pub input: usize,
    /// Whether the model took it (the case expected a refusal) or refused it.
    pub taken: bool,
}

/// What a [`Reach`] searches for at each place `i` of the replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    /// The state the replay is in after `i` inputs.
    State,
    /// A state the inputs from `i` on replay from, the last one included: the rest of the
    /// input needs no more of the state than that.
    Rest,
}

/// What a [`Reach`] found.
#[derive(Debug, Default, Clone)]
pub struct Reached {
    /// How many of the inputs the model took, from the initial state that took the most.
    pub replayed: usize,
    /// For each state of the replay, the initial one first: a shortest behavior to it, or
    /// `None` if the search stopped (at `--max-distinct`) before reaching it.
    pub paths: Vec<Option<Vec<crate::State>>>,
    /// Whether every state of the replay was reached.
    pub complete: bool,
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
