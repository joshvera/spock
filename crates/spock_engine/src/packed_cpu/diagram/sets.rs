//! Reduced ordered binary decision diagrams of *sets of complete keys*.
//! Every path that skips a bit represents both values. Hashes index exact
//! triples; dropping a computed result only costs another traversal.
use crate::memory::Budget;
use rustc_hash::FxHashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(super) struct Set(u32);

pub(super) const EMPTY: Set = Set(0);
pub(super) const ALL: Set = Set(1);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Stop {
    // No answer. Discard this attempt, including all provisional counts.
    Decline,
    // A real allocation or memory budget failure terminates the check.
    Memory,
}

pub(super) type Result<T> = std::result::Result<T, Stop>;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Branch {
    rank: u8,
    low: Set,
    high: Set,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    And,
    Or,
    Minus,
    // Image under assignment of a cube, and its inverse image.
    Assign,
    Restrict,
}

#[derive(Clone, Copy)]
struct Memo {
    op: Op,
    a: Set,
    b: Set,
    result: Set,
}

pub(super) struct Sets<'a> {
    order: Vec<u8>,
    nodes: Vec<(Branch, u64)>,
    unique: FxHashMap<Branch, Set>,
    cache: Vec<Memo>,
    budget: &'a Budget,
    work: u32,
}

const MAX_NODES: usize = 1 << 20;
const CACHE: usize = 1 << 18;

impl<'a> Sets<'a> {
    pub(super) fn new(order: Vec<u8>, budget: &'a Budget) -> Result<Self> {
        let width = order.len();
        let mut bits = order.clone();
        bits.sort_unstable();
        if !(1..=63).contains(&width) || !bits.iter().copied().eq(0..width as u8) {
            return Err(Stop::Decline);
        }
        // Do not start an optional optimization under memory pressure.
        budget.check(0).map_err(|_| Stop::Memory)?;
        budget.check((CACHE * size_of::<Memo>()) as u64).map_err(|_| Stop::Decline)?;
        let mut cache = Vec::new();
        cache.try_reserve_exact(CACHE).map_err(|_| Stop::Memory)?;
        cache.resize(CACHE, Memo { op: Op::And, a: EMPTY, b: EMPTY, result: EMPTY });
        let leaf = Branch { rank: width as u8, low: EMPTY, high: ALL };
        Ok(Self {
            order,
            nodes: vec![(leaf, 0), (leaf, 1)],
            unique: FxHashMap::default(),
            cache,
            budget,
            work: 0,
        })
    }

    pub(super) fn size(&self) -> usize {
        self.nodes.len()
    }

    pub(super) fn poll(&self) -> Result<()> {
        self.budget.check(0).map_err(|_| Stop::Memory)
    }

    fn branch(&self, a: Set) -> Branch {
        self.nodes[a.0 as usize].0
    }

    fn below(&self, a: Set, rank: u8) -> u64 {
        let (node, count) = self.nodes[a.0 as usize];
        count << (node.rank - rank)
    }

    pub(super) fn count(&self, a: Set) -> u64 {
        self.below(a, 0)
    }

    fn split(&mut self, rank: u8, low: Set, high: Set) -> Result<Set> {
        if low == high {
            return Ok(low);
        }
        let node = Branch { rank, low, high };
        if let Some(&id) = self.unique.get(&node) {
            return Ok(id);
        }
        let n = self.nodes.len();
        if n >= MAX_NODES {
            return Err(Stop::Decline);
        }
        // Allow for both old and new storage while either table grows.
        if n == self.nodes.capacity() || self.unique.len() == self.unique.capacity() {
            self.poll()?;
            self.budget.check(128 * n as u64).map_err(|_| Stop::Decline)?;
            self.nodes.try_reserve(1).map_err(|_| Stop::Memory)?;
            self.unique.try_reserve(1).map_err(|_| Stop::Memory)?;
        }
        let id = Set(n as u32);
        let count = self.below(low, rank + 1) + self.below(high, rank + 1);
        self.nodes.push((node, count));
        self.unique.insert(node, id);
        Ok(id)
    }

    pub(super) fn cube(&mut self, mask: u64, value: u64) -> Result<Set> {
        let mut id = ALL;
        for rank in (0..self.order.len()).rev() {
            let bit = 1u64 << self.order[rank];
            if mask & bit != 0 {
                id = if value & bit == 0 {
                    self.split(rank as u8, id, EMPTY)?
                } else {
                    self.split(rank as u8, EMPTY, id)?
                };
            }
        }
        Ok(id)
    }

    pub(super) fn contains(&self, mut a: Set, value: u64) -> bool {
        while a != EMPTY && a != ALL {
            let node = self.branch(a);
            a = if value & (1 << self.order[node.rank as usize]) == 0 {
                node.low
            } else {
                node.high
            };
        }
        a == ALL
    }

    pub(super) fn and(&mut self, a: Set, b: Set) -> Result<Set> {
        self.apply(Op::And, a, b)
    }
    pub(super) fn or(&mut self, a: Set, b: Set) -> Result<Set> {
        self.apply(Op::Or, a, b)
    }
    pub(super) fn minus(&mut self, a: Set, b: Set) -> Result<Set> {
        self.apply(Op::Minus, a, b)
    }
    pub(super) fn image(&mut self, source: Set, cube: Set) -> Result<Set> {
        self.apply(Op::Assign, source, cube)
    }
    pub(super) fn preimage(&mut self, target: Set, cube: Set) -> Result<Set> {
        self.apply(Op::Restrict, target, cube)
    }

    fn apply(&mut self, op: Op, a: Set, b: Set) -> Result<Set> {
        match op {
            Op::And if a == EMPTY || b == ALL || a == b => return Ok(a),
            Op::And if a == ALL || b == EMPTY => return Ok(b),
            Op::Or if a == ALL || b == EMPTY || a == b => return Ok(a),
            Op::Or if a == EMPTY || b == ALL => return Ok(b),
            Op::Minus if a == EMPTY || b == ALL || a == b => return Ok(EMPTY),
            Op::Minus if b == EMPTY => return Ok(a),
            Op::Assign | Op::Restrict if a == EMPTY || b == ALL => return Ok(a),
            _ => {}
        }
        let slot = (a.0.wrapping_mul(0x9e37_79b9)
            ^ b.0.wrapping_mul(0x85eb_ca6b)
            ^ (op as u32).wrapping_mul(0x27d4_eb2d)) as usize
            & (CACHE - 1);
        let hit = self.cache[slot];
        if (hit.op, hit.a, hit.b) == (op, a, b) {
            return Ok(hit.result);
        }
        self.work += 1;
        if self.work.is_multiple_of(65536) {
            self.poll()?;
            if self.work >= 1 << 24 {
                return Err(Stop::Decline);
            }
        }
        let x = self.branch(a);
        let y = self.branch(b);
        let rank = x.rank.min(y.rank);
        let (l, h) = if x.rank == rank { (x.low, x.high) } else { (a, a) };
        let result = if matches!(op, Op::Assign | Op::Restrict) && y.rank == rank {
            // Exactly one side of an assignment cube is empty. In the
            // image, merge parents that differed only at the old bit.
            // In the inverse image, test the new bit and free the old bit.
            let one = y.low == EMPTY;
            let rest = if one { y.high } else { y.low };
            if op == Op::Restrict {
                self.apply(op, if one { h } else { l }, rest)?
            } else {
                let union = self.or(l, h)?;
                let child = self.apply(op, union, rest)?;
                if one { self.split(rank, EMPTY, child)? } else { self.split(rank, child, EMPTY)? }
            }
        } else {
            let (u, v) = if y.rank == rank { (y.low, y.high) } else { (b, b) };
            let low = self.apply(op, l, u)?;
            let high = self.apply(op, h, v)?;
            self.split(rank, low, high)?
        };
        self.cache[slot] = Memo { op, a, b, result };
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_inverse_images_and_counts_match_all_three_bit_state_sets() {
        let budget = Budget::from_max(None);
        let mut sets = Sets::new(vec![2, 0, 1], &budget).unwrap();
        for bitmap in 0u16..256 {
            let keys: Vec<_> = (0u64..8).filter(|x| bitmap & (1 << x) != 0).collect();
            let set = sets.keys(&keys).unwrap();
            assert_eq!(sets.count(set), u64::from(bitmap.count_ones()));
            for mask in 0..8 {
                for value in (0..8).filter(|v| v & !mask == 0) {
                    let cube = sets.cube(mask, value).unwrap();
                    let img = sets.image(set, cube).unwrap();
                    let pre = sets.preimage(set, cube).unwrap();
                    let assign = |x| (x & !mask) | value;
                    let mut count = 0;
                    for key in 0..8 {
                        let in_image = keys.iter().any(|&x| assign(x) == key);
                        count += u64::from(in_image);
                        assert_eq!(sets.contains(img, key), in_image);
                        assert_eq!(sets.contains(pre, key), keys.contains(&assign(key)));
                    }
                    assert_eq!(sets.count(img), count);
                }
            }
        }
    }

    #[test]
    fn a_complexity_limit_never_turns_into_an_empty_image_or_an_oom() {
        let budget = Budget::from_max(None);
        let mut sets = Sets::new(vec![0, 1, 2], &budget).unwrap();
        let a = sets.cube(1, 1).unwrap();
        let b = sets.cube(2, 2).unwrap();
        sets.work = (1 << 24) - 1;
        assert_eq!(sets.image(a, b), Err(Stop::Decline));
        assert_eq!(sets.count(a), 4);
        let empty = Budget::from_max(Some(1));
        assert!(matches!(Sets::new(vec![0], &empty), Err(Stop::Memory)));
    }
}
