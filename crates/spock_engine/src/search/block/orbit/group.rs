//! A bit represents an entire permutation, including every tie for
//! the same concrete state. Composition applies the right operand first.
use crate::{
    layout::Layout,
    memory::Budget,
    rt::Heap,
    search::block::{MAX_WIDTH, Result, Stop, checked, orbit::proof::Carrier},
    word::{Tag, Word},
};
use rustc_hash::FxHashMap;
use std::cmp::Ordering;

const MAX: usize = 24;
type Perm = [u8; 4];

// Keep at most 2^16 sequence hints, and at most that many cached
// renamings in total. Check headroom before growing either table while
// the old allocation is still live. No allocation is needed on a hit.
const ENTRIES: usize = 1 << 16;

struct Cache<'a, T> {
    budget: &'a Budget,
    limit: usize,
    entries: FxHashMap<Word, T>,
}

impl<'a, T: Copy> Cache<'a, T> {
    fn new(budget: &'a Budget, limit: usize) -> Self {
        Self { budget, limit, entries: FxHashMap::default() }
    }
    fn get(&self, k: Word) -> Option<T> {
        self.entries.get(&k).copied()
    }
    fn put(&mut self, k: Word, v: T) -> Result<T> {
        let n = self.entries.len();
        if n >= self.limit {
            return Err(Stop::Resume);
        }
        if n == self.entries.capacity() {
            let bytes = 4 * n.max(16) * (size_of::<(Word, T)>() + 1);
            checked(self.budget, bytes)?;
            self.entries.try_reserve(1).map_err(|_| Stop::Memory)?;
        }
        self.entries.insert(k, v);
        Ok(v)
    }
}

struct Rename<'a> {
    p: Perm,
    slots: Vec<(usize, usize)>,
    cache: Cache<'a, Word>,
}

pub(super) struct Group<'a> {
    ty: u32,
    anchor: usize,
    count: usize,
    moves: Vec<Rename<'a>>,
    nested: Vec<usize>,
    anchors: Cache<'a, u32>,
    compose: [[u8; MAX]; MAX],
    inv: [u8; MAX],
}

fn list(p: Perm, i: usize, n: usize, perms: &mut Vec<Perm>) {
    if i == n {
        perms.push(p);
        return;
    }
    for j in i..n {
        let mut q = p;
        q.swap(i, j);
        list(q, i + 1, n, perms);
    }
}

impl<'a> Group<'a> {
    pub(super) fn new(c: Carrier, layout: &Layout, budget: &'a Budget) -> Result<Self> {
        let mut perms = vec![];
        list([0, 1, 2, 3], 0, c.count, &mut perms);
        // The compiler and the proof consume the same post-SROA program.
        // Layout::new retains one entry per field, even for slotted maps.
        let field = layout.fields.get(c.sequence).ok_or(Stop::Resume)?;
        let anchor = field.slot as usize;
        if field.keys.is_some() || anchor >= layout.slots {
            return Err(Stop::Resume);
        }
        // Bounded scratch for permutations and recursive value renaming.
        checked(budget, 1 << 19)?;
        let mut moves = vec![];
        let mut compose = [[0u8; MAX]; MAX];
        let mut inv = [0; MAX];
        let mut nested = vec![];
        for (i, &p) in perms.iter().enumerate() {
            for (j, &q) in perms.iter().enumerate() {
                let r = q.map(|k| p[k as usize]);
                let k = perms.iter().position(|e| *e == r).ok_or(Stop::Resume)?;
                compose[i][j] = k as u8;
                if k == 0 {
                    inv[i] = j as u8;
                }
            }
            let mut slots = vec![];
            for field in &layout.fields {
                let start = field.slot as usize;
                if let Some(domain) = field.keys {
                    let keys = &layout.domains[domain as usize].keys;
                    for (j, &key) in keys.iter().enumerate() {
                        match key.tag() {
                            Tag::Ctor
                                if key.type_id() == c.id.0
                                    && keys.len() == c.count
                                    && key.index() as usize == j =>
                            {
                                let dest = p[j] as usize;
                                if dest != j {
                                    slots.push((start + j, start + dest));
                                }
                            }
                            Tag::Int | Tag::Bool | Tag::Big => {}
                            _ => return Err(Stop::Resume),
                        }
                        if i == 0 {
                            nested.push(start + j);
                        }
                    }
                } else if i == 0 {
                    nested.push(start);
                }
            }
            moves.push(Rename { p, slots, cache: Cache::new(budget, ENTRIES / perms.len()) });
        }
        if nested.len() != layout.slots {
            return Err(Stop::Resume);
        }
        Ok(Self {
            ty: c.id.0,
            anchor,
            count: c.count,
            moves,
            nested,
            anchors: Cache::new(budget, ENTRIES),
            compose,
            inv,
        })
    }

    pub(super) fn order(&self) -> u32 {
        self.moves.len() as u32
    }
    pub(super) fn weight(&self, m: u32) -> u32 {
        self.order() / m.count_ones()
    }
    pub(super) fn product(&self, mut left: u32, right: u32) -> u32 {
        let mut out = 0;
        while left != 0 {
            let row = &self.compose[left.trailing_zeros() as usize];
            left &= left - 1;
            let mut r = right;
            while r != 0 {
                out |= 1 << row[r.trailing_zeros() as usize];
                r &= r - 1;
            }
        }
        out
    }
    // If all u with u(rep)=key form R, and v(x)=key, all elements
    // mapping rep to x are v^-1 R. This includes the whole stabilizer.
    pub(super) fn transport(&self, rep: u32, x: u32) -> u32 {
        self.product(1 << self.inv[x.trailing_zeros() as usize], rep)
    }

    // First minimize a sequence by naming constructors in order of
    // occurrence. Only unused constructors can tie after this step.
    fn candidates(&mut self, heap: &Heap, w: Word) -> Result<u32> {
        if let Some(m) = self.anchors.get(w) {
            return Ok(m);
        }
        if w.tag() != Tag::Seq {
            return Err(Stop::Resume);
        }
        let mut mask = (1u32 << self.order()) - 1;
        let mut used = 0u32;
        let words = heap.store.words(w);
        if words.len() > 1024 {
            return Err(Stop::Resume);
        }
        for &x in words {
            let k = x.index() as usize;
            if x.tag() != Tag::Ctor || x.type_id() != self.ty || k >= self.count {
                return Err(Stop::Resume);
            }
            if used & (1 << k) != 0 {
                continue;
            }
            let index = used.count_ones();
            for (j, m) in self.moves.iter().enumerate() {
                if m.p[k] != index as u8 {
                    mask &= !(1 << j);
                }
            }
            used |= 1 << k;
            if mask.is_power_of_two() {
                break;
            }
        }
        if mask == 0 {
            return Err(Stop::Resume);
        }
        self.anchors.put(w, mask)
    }

    // Interned words give a total order within this one search. Tie
    // masks, rather than a single minimizing permutation, give the
    // size of each orbit even when some names are interchangeable.
    pub(super) fn key(
        &mut self,
        heap: &mut Heap,
        state: &[Word],
        best: &mut [Word],
    ) -> Result<u32> {
        let mut choices = self.candidates(heap, state[self.anchor])?;
        let mut candidate = [Word::FALSE; MAX_WIDTH];
        let trial = &mut candidate[..state.len()];
        let mut mask = 0u32;
        while choices != 0 {
            let i = choices.trailing_zeros() as usize;
            choices &= choices - 1;
            let m = &mut self.moves[i];
            let out = if mask == 0 { &mut *best } else { &mut *trial };
            out.copy_from_slice(state);
            if i != 0 {
                for &(src, dest) in &m.slots {
                    out[dest] = state[src];
                }
                for &j in &self.nested {
                    let x = out[j];
                    if !matches!(
                        x.tag(),
                        Tag::Int | Tag::Bool | Tag::String | Tag::Big | Tag::SmallIntSet
                    ) {
                        out[j] = m.rename(heap, self.ty, x, 0)?;
                    }
                }
            }
            if mask == 0 {
                mask = 1 << i;
                continue;
            }
            match trial.iter().map(|w| w.raw()).cmp(best.iter().map(|w| w.raw())) {
                Ordering::Equal => mask |= 1 << i,
                Ordering::Less => {
                    best.copy_from_slice(trial);
                    mask = 1 << i;
                }
                Ordering::Greater => {}
            }
        }
        Ok(mask)
    }
}

impl Rename<'_> {
    fn rename(&mut self, heap: &mut Heap, ty: u32, w: Word, depth: usize) -> Result<Word> {
        if depth > 32 {
            return Err(Stop::Resume);
        }
        let tag = w.tag();
        match tag {
            Tag::Int | Tag::Bool | Tag::String | Tag::Big | Tag::SmallIntSet => return Ok(w),
            Tag::Ctor if w.type_id() == ty => {
                let k = *self.p.get(w.index() as usize).ok_or(Stop::Resume)?;
                return Ok(Word::ctor(ty, u32::from(k)));
            }
            Tag::SmallCtorSet if w.type_id() == ty => {
                let mut x = w.index();
                let mut mask = 0;
                while x != 0 {
                    let k = x.trailing_zeros() as usize;
                    mask |= 1 << *self.p.get(k).ok_or(Stop::Resume)?;
                    x &= x - 1;
                }
                return Ok(Word::small_ctor_set(ty, mask));
            }
            Tag::Map | Tag::Set | Tag::Tuple | Tag::Seq => {}
            _ => return Err(Stop::Resume),
        }
        if let Some(y) = self.cache.get(w) {
            return Ok(y);
        }
        let store = heap.store;
        let src = store.words(w);
        if src.len() > 1024 {
            return Err(Stop::Resume);
        }
        let mut values = Vec::new();
        values.try_reserve_exact(src.len()).map_err(|_| Stop::Memory)?;
        for &x in src {
            values.push(self.rename(heap, ty, x, depth + 1)?);
        }
        let out = if values == src {
            w
        } else {
            match tag {
                Tag::Map => {
                    let (entries, tail) = values.as_chunks::<2>();
                    if !tail.is_empty() {
                        return Err(Stop::Resume);
                    }
                    let mut pairs = Vec::new();
                    pairs.try_reserve_exact(entries.len()).map_err(|_| Stop::Memory)?;
                    pairs.extend(entries.iter().map(|p| (p[0], p[1])));
                    heap.map(&mut pairs).map_err(crate::search::block::fault)?
                }
                Tag::Set => heap.set(&mut values),
                Tag::Tuple => heap.tuple(&values),
                Tag::Seq => heap.seq(&values),
                _ => return Err(Stop::Resume),
            }
        };
        self.cache.put(w, out)
    }
}
