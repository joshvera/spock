//! A worker-local, lossless shortcut for repeated successor states.
//!
//! Learn a rectangle from a frontier sample. This is only a cache: every word of
//! every successor must fit the rectangle, or the ordinary lookup handles it.
//! Even heap-backed words have stable identities for the lifetime of a search.

use super::{Level, Shared, Word};

const MAX_BYTES: usize = 8 << 20;
const MIN_FRONTIER: usize = 4096;
const MAX_SLOTS: usize = 16;

#[derive(Clone, Copy)]
struct Digit {
    base: u64,
    radix: u64,
}

#[derive(Default)]
pub(super) struct Repeats {
    attempted: bool,
    pub(super) adjacent: bool,
    digits: Vec<Digit>,
    bits: Vec<u64>,
}

impl Repeats {
    pub(super) fn prepare(&mut self, shared: &Shared, level: &Level) {
        if self.attempted || level.frontier.len() < MIN_FRONTIER {
            return;
        }
        self.attempted = true;
        let c = shared.compiled;
        // Only the full state is a key. No per-edge work, graph recording or
        // resource accounting may be skipped, even for a known successor.
        if c.keyed()
            || shared.record
            || !c.constraints.is_empty()
            || !c.step_constraints.is_empty()
            || c.step_properties.is_some()
            || !c.por_candidates.is_empty()
            || shared.max_distinct.is_some()
            || shared.max_generated.is_some()
            || shared.clock.is_some()
            || shared.budget.max_bytes.is_some()
            || !(2..=MAX_SLOTS).contains(&c.vars)
            || cfg!(target_family = "wasm")
        {
            return;
        }
        let mut bounds = vec![(u64::MAX, 0); c.vars];
        let mut buf = Vec::new();
        let step = (level.frontier.len() / 8192).max(1);
        for &id in level.frontier.iter().step_by(step) {
            // SAFETY: all frontier IDs were published by this seen set.
            let state = unsafe { shared.read_state(id, &mut buf) };
            for ((lo, hi), value) in bounds.iter_mut().zip(state) {
                *lo = (*lo).min(value.raw());
                *hi = (*hi).max(value.raw());
            }
        }
        if let Some((digits, words)) = plan(&bounds) {
            let total = (words * size_of::<u64>() * shared.workers) as u64;
            if total <= (MAX_BYTES as u64) * 4
                && shared.budget.check(total).is_ok()
                && self.bits.try_reserve_exact(words).is_ok()
            {
                self.bits.resize(words, 0);
                self.digits = digits;
            }
        }
        // A packed state can fit a single word even when its rectangle
        // would require an impractically large bitmap.
        self.adjacent =
            self.bits.is_empty() && shared.packer.as_ref().is_some_and(|p| p.packed_words == 1);
    }

    /// Each worker claims parents in increasing BFS order and visits each
    /// parent's successors in order. On a hit this worker already queued the
    /// very same state at a smaller position. The earlier lookup wins even
    /// when another worker first published it at a higher position. If the
    /// earlier lookup fails the batch stops there and this hit cannot matter.
    #[inline]
    pub(super) fn repeated(&mut self, state: &[Word]) -> bool {
        if self.bits.is_empty() {
            return false;
        }
        let Some(index) = rank(&self.digits, state) else {
            return false;
        };
        let slot = &mut self.bits[index / 64];
        let flag = 1u64 << (index % 64);
        let hit = *slot & flag != 0;
        *slot |= flag;
        hit
    }
}

fn plan(bounds: &[(u64, u64)]) -> Option<(Vec<Digit>, usize)> {
    let mut count = 1u64;
    let mut digits = Vec::with_capacity(bounds.len());
    for &(base, hi) in bounds {
        let radix = hi.checked_sub(base)?.checked_add(1)?;
        count = count.checked_mul(radix)?;
        if count > (MAX_BYTES as u64) * 8 {
            return None;
        }
        digits.push(Digit { base, radix });
    }
    Some((digits, count.div_ceil(64) as usize))
}

/// The last digit is least significant. Applying `mixedRadix_encode_inj`
/// and `mixedRadix_encode_lt_prod` (TypeDirectedOpts.lean) to the reversed
/// lists gives injectivity and the bound on each prefix. The Rust side checks
/// every radix product. Since base + radix - 1 fits u64, a subtraction that
/// wraps below the lower bound always gives a digit outside the radix.
#[inline]
fn rank(digits: &[Digit], state: &[Word]) -> Option<usize> {
    if digits.len() != state.len() {
        return None;
    }
    let mut index = 0u64;
    for (d, x) in digits.iter().zip(state) {
        let value = x.raw().wrapping_sub(d.base);
        if value >= d.radix {
            return None;
        }
        index = index * d.radix + value;
    }
    Some(index as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_is_injective_and_extreme_outliers_are_misses() {
        let (digits, words) = plan(&[(0, 2), (7, 7), (u64::MAX - 23, u64::MAX)]).unwrap();
        assert_eq!(words, 2);
        let mut seen = Repeats { bits: vec![0; words], digits, ..Repeats::default() };
        for pass in [false, true] {
            for i in 0..3 {
                for j in 0..24 {
                    let state =
                        [Word::from_bits(i), Word::from_bits(7), Word::from_bits(u64::MAX - j)];
                    assert_eq!(seen.repeated(&state), pass);
                }
            }
            for (x, y, z) in
                [(3, 7, u64::MAX), (1, 6, u64::MAX), (1, 8, 0), (0, 7, 0), (1, 7, u64::MAX - 24)]
            {
                assert!(!seen.repeated(&[
                    Word::from_bits(x),
                    Word::from_bits(y),
                    Word::from_bits(z)
                ]));
            }
            assert!(!seen.repeated(&[Word::FALSE]));
        }
    }

    #[test]
    fn large_or_overflowing_rectangles_are_declined() {
        assert!(plan(&[(0, u64::MAX)]).is_none());
        assert!(plan(&[(0, 3), (0, u64::MAX - 1)]).is_none());
        assert!(plan(&[(0, MAX_BYTES as u64 * 8)]).is_none());
    }
}
