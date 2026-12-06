//! Random-prefix test generation (prototype): a seeded random walk through the model, then a
//! shortest suffix to each coverage goal, as Spec Explorer's and SandTable's random traces.
//! Set once per process, before a `--cover` search.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy)]
pub struct Walk {
    pub seed: u64,
    /// The walk's length; it stops sooner at a state with no step but stutters.
    pub steps: u32,
}

static WALK: OnceLock<Walk> = OnceLock::new();

/// Makes every later `--cover` search in this process take its witnesses after a walk.
pub fn set(walk: Walk) {
    let _ = WALK.set(walk);
}

pub(crate) fn get() -> Option<Walk> {
    WALK.get().copied()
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

    /// A number in `0..n`, `n > 0`.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}
