//! Sleep sets for the breadth-first search (RFD0028): which action instances each frontier state
//! can skip, because their successors are found from states before it.
//!
//! A state's mask is worked out at the level's barrier, from its final mark: the least position
//! it was found at, whatever order the workers got there in. The mark names the parent and the
//! index among its successors, and so the instance that found the state there.

use std::sync::atomic::Ordering;

use crate::{
    code::SleepSets,
    search::{Level, SUCC_BITS, SUCC_MASK},
};

/// [`Sleeping::trial`], outside tests.
const TRIAL: u64 = 1 << 20;
/// Skipping pays if at least one successor in this many is skipped.
const WORTH: u64 = 16;

/// The masks of the next frontier to expand.
pub(super) struct Sleeping {
    /// The instances asleep in each state, by its place in the frontier.
    pub masks: Vec<u64>,
    /// The successors skipped in the levels done.
    pub skipped: u64,
    /// The successors generated before the search had sleep sets.
    pub from: u64,
    /// The successors to generate with them before deciding whether skipping pays.
    pub trial: u64,
}

impl Sleeping {
    /// For a frontier of `frontier` states where nothing sleeps yet, after `from` successors.
    pub fn new(frontier: usize, from: u64) -> Sleeping {
        Sleeping { masks: vec![0; frontier], skipped: 0, from, trial: TRIAL }
    }

    /// Whether to go on, after levels that generated `generated` successors. Any subset of a mask
    /// is sound, and so is none at all, so the search may stop at any barrier. It is decided by
    /// whole levels' counts, and not by time, so it is the same on every run.
    pub fn pays(&self, generated: u64) -> bool {
        let generated = generated - self.from;
        generated < self.trial || self.skipped >= generated / WORTH
    }
}

/// The instances asleep in the state that the `j`th successor of a parent is, by `sets`, where
/// `asleep` sleep in the parent and `enabled` are those with a successor, the sleepers included.
fn child(sets: &SleepSets, asleep: u64, enabled: u64, j: u64) -> u64 {
    let mut rest = enabled;
    for _ in 0..j {
        rest &= rest - 1;
    }
    let below = enabled & !rest;
    let c = rest.trailing_zeros() as usize;
    (asleep | below) & sets.can_sleep & !sets.dep[c]
}

/// The mask of the state first found at `mark` in `level`, whose workers are all done.
fn mask(sets: &SleepSets, level: &Level, masks: &[u64], mark: u64) -> u64 {
    let p = (mark >> SUCC_BITS) as usize;
    // Relaxed: the worker that stored it has since been through the level's barrier, or is this
    // thread.
    let enabled = level.counts[p].load(Ordering::Relaxed);
    child(sets, masks[p], enabled, mark & SUCC_MASK)
}

/// The masks of the states found in `level`, in the order of `marks`, their final marks.
pub(super) fn next_masks(
    sets: &SleepSets,
    level: &Level,
    marks: impl Iterator<Item = u64>,
) -> Vec<u64> {
    let Some(masks) = &level.asleep else { return Vec::new() };
    marks.map(|mark| mask(sets, level, masks, mark)).collect()
}

/// What a test sees of a search, and how it breaks one.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Probe {
    /// Changes the plan before the search.
    pub edit: Option<fn(&mut SleepSets)>,
    pub fault: Option<Fault>,
    /// [`Sleeping::trial`].
    pub trial: Option<u64>,
    /// The marks of the states found, level by level in frontier order.
    pub marks: std::sync::Mutex<Vec<Vec<u64>>>,
    /// The successors skipped, or none if the search had no sleep sets.
    pub skipped: std::sync::Mutex<Option<u64>>,
}

/// A mistake a search could make (RFD0028's negative controls).
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// A state takes the mask of whichever arrival came first. The one with the highest mark
    /// can, when another worker finds it.
    FirstArrival,
    /// `generated` leaves sleepers out.
    SleepersUncounted,
    /// An error's index counts the sleepers after the instance that failed.
    LaterSleepersCounted,
    /// An instance counts as enabled only once its successor passed the constraints.
    EnabledLate,
}

/// The highest position each state of a level was found at, by state.
#[cfg(test)]
pub(super) fn last_arrivals(
    arrivals: impl Iterator<Item = (crate::seen::StateId, u64)>,
) -> std::collections::HashMap<crate::seen::StateId, u64> {
    let mut last = std::collections::HashMap::new();
    for (id, pos) in arrivals {
        let at = last.entry(id).or_insert(pos);
        *at = pos.max(*at);
    }
    last
}
