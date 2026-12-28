//! Reuse a successful invariant only on identical inputs. The queue's
//! dictionary never reassigns a code. A collision merely evicts a result.
use crate::{
    code::{Compiled, Fields},
    memory::Budget,
    rt::{Error, Heap},
    search::{
        block::{Result, Stop, key_hash, space},
        changes, violated,
    },
    vm::Vm,
    word::Word,
};

const SLOTS: usize = 16;
const ENTRIES: usize = 2048;
const MAX_PREDICATES: usize = 16;
type Inputs = [u16; SLOTS];

#[derive(Default)]
struct Projection {
    positions: [usize; SLOTS],
    len: usize,
    successes: Vec<Option<Inputs>>,
}

impl Projection {
    fn new(c: &Compiled, reads: Fields, budget: &Budget) -> Result<Self> {
        let mut p = Self::default();
        let layout = &c.code.layout;
        // Test fields, not mask bits. Bit 63 can stand for many fields.
        // Include every slot of a map even for a constant subscript.
        for (i, field) in layout.fields.iter().enumerate() {
            if reads.meets(Fields::of(i)) {
                let start = field.slot as usize;
                for pos in start..start + layout.width(i) {
                    if p.len == SLOTS {
                        return Ok(Self::default());
                    }
                    p.positions[p.len] = pos;
                    p.len += 1;
                }
            }
        }
        if p.len != 0 && p.len < c.vars {
            p.successes = match space(budget, ENTRIES) {
                Ok(v) => v,
                Err(Stop::Resume) => return Ok(Self::default()),
                Err(other) => return Err(other),
            };
            p.successes.resize(ENTRIES, None);
        }
        Ok(p)
    }

    #[inline]
    fn holds(
        &mut self,
        actual: &[u16],
        check: impl FnOnce() -> std::result::Result<bool, Error>,
    ) -> std::result::Result<bool, Error> {
        if self.successes.is_empty() {
            return check();
        }
        let mut key = [0; SLOTS];
        for (out, &pos) in key.iter_mut().zip(&self.positions[..self.len]) {
            *out = actual[pos];
        }
        let index = key_hash(&key[..self.len]) as usize & (ENTRIES - 1);
        let slot = &mut self.successes[index];
        if *slot == Some(key) {
            return Ok(true);
        }
        let pass = check()?;
        if pass {
            *slot = Some(key);
        }
        Ok(pass)
    }
}

pub(in crate::search::block) struct Checks<'c, 's> {
    c: &'c Compiled,
    pub(in crate::search::block) vm: Vm<'c, 's>,
    memo: Vec<Projection>,
}

impl<'c, 's> Checks<'c, 's> {
    pub(in crate::search::block) fn new(c: &'c Compiled, budget: &Budget) -> Result<Self> {
        let mut memo = Vec::new();
        if c.invariants.len() <= MAX_PREDICATES {
            memo = space(budget, c.invariants.len())?;
            for invariant in &c.invariants {
                memo.push(Projection::new(c, invariant.reads, budget)?);
            }
        }
        Ok(Self { c, vm: Vm::new(&c.code, c.vars), memo })
    }

    /// Only called for discovered children. Check types first, then
    /// invariants in source order using the concrete state, never its key.
    pub(in crate::search::block) fn fails(
        &mut self,
        heap: &mut Heap<'s>,
        state: &[Word],
        parent: &[Word],
        actual: &[u16],
    ) -> std::result::Result<bool, Error> {
        let c = self.c;
        let changed = changes(c, state, Some(parent));
        if self.memo.is_empty() {
            return Ok(violated(&mut self.vm, heap, c, state, Some(parent), changed)?.is_some());
        }
        if c.types.failing(heap.store, state, Some(parent)).is_some() {
            return Ok(true);
        }
        for (pred, cache) in c.invariants.iter().zip(&mut self.memo) {
            if (changed == Fields::ALL || pred.reads.meets(changed))
                && !cache.holds(actual, || self.vm.holds(heap, &pred.entry, state, None))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
