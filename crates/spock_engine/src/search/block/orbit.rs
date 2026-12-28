//! Exact multiplicities over anonymous constructors. The first concrete
//! parent of an orbit reaches every child orbit, regardless of their order
//! under later renamings. Visit those first representatives in BFS order,
//! retaining the ordinary parent, transition ordinal and all stabilizers.
mod group;
mod proof;

use crate::{
    hash,
    memory::Budget,
    packed_cpu::Request,
    report::{Outcome, Report},
    rt::Heap,
    search::{
        Search,
        block::{MAX_WIDTH, Queue, Result, Stop, checked, fault, orbit::group::Group, space},
        changes, violated,
    },
    vm::Vm,
    word::Word,
};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

const FANOUT: usize = 128;
const LAYERS: usize = 256;

struct Meta {
    mask: u32,
    edge: u16,
    fanout: u16,
}

struct Orbits<'a> {
    group: Group<'a>,
    q: Queue<'a>,
    nodes: Vec<Meta>,
    spans: Vec<Range<usize>>,
    seeds: Vec<(usize, u32)>,
    compile_time: Duration,
}

struct Problem {
    parent: usize,
    bad: Option<usize>,
}

impl Orbits<'_> {
    fn intern(
        &mut self,
        heap: &mut Heap,
        state: &[Word],
        parent: usize,
        edge: usize,
    ) -> Result<(usize, bool, u32)> {
        let mut canonical = [Word::FALSE; MAX_WIDTH];
        let key = &mut canonical[..state.len()];
        let mask = self.group.key(heap, state, key)?;
        let mut row = [0u16; MAX_WIDTH];
        for (slot, &x) in row.iter_mut().zip(state) {
            *slot = self.q.alphabet.add(x)?;
        }
        for (slot, &x) in row[state.len()..].iter_mut().zip(key.iter()) {
            *slot = self.q.alphabet.add(x)?;
        }
        let (id, new) =
            self.q.find(&row[..self.q.width], hash::state_words(key) as u32, parent as u32)?;
        if new {
            if self.nodes.len() == self.nodes.capacity() {
                let add = self.nodes.len().max(1024);
                checked(self.q.budget, 2 * add * size_of::<Meta>())?;
                self.nodes.try_reserve_exact(add).map_err(|_| Stop::Memory)?;
            }
            self.nodes.push(Meta { mask, edge: edge as u16, fanout: 0 });
        }
        if self.nodes[id].mask.count_ones() != mask.count_ones()
            || !self.group.order().is_multiple_of(mask.count_ones())
        {
            return Err(Stop::Resume);
        }
        Ok((id, new, mask))
    }

    fn seed(&mut self, s: &mut Search) -> Result<()> {
        let mut buf = vec![];
        let shared = s.shared;
        for (level, frontier) in s.frontiers.iter().enumerate() {
            let start = self.nodes.len();
            let mut count = 0;
            for (pos, &id) in frontier.iter().enumerate() {
                if pos.is_multiple_of(128) {
                    self.q.budget.check(0).map_err(|_| Stop::Memory)?;
                }
                // SAFETY: the worker is at the boundary of two complete levels.
                let state = unsafe { shared.read_state(id, &mut buf) };
                let (node, new, mask) = self.intern(&mut s.heap, state, pos, 0)?;
                if node < start {
                    return Err(Stop::Resume);
                }
                if new {
                    count += self.group.weight(mask) as usize;
                }
                if level + 1 == s.frontiers.len() {
                    self.seeds.push((node, self.group.transport(self.nodes[node].mask, mask)));
                }
            }
            // Prefix levels are complete unions of group orbits. In
            // particular, the one initial state must be fixed by all.
            if count != frontier.len() {
                return Err(Stop::Resume);
            }
            if level + 1 == s.frontiers.len() {
                self.spans.push(start..self.nodes.len());
            }
        }
        if self.seeds.len() < 2 * self.spans[0].len() {
            return Err(Stop::Resume);
        }
        Ok(())
    }

    fn search(
        &mut self,
        s: &mut Search,
        r: &mut Report,
        buf: &mut Vec<Word>,
    ) -> Result<Option<Problem>> {
        let c = s.shared.compiled;
        let mut checks = Vm::new(&c.code, c.vars);
        let mut parent = [Word::FALSE; MAX_WIDTH];
        let budget = self.q.budget;
        let poll = budget.sampler();
        let mut ticks = 0;
        for level in 0..LAYERS {
            let span = self.spans[level].clone();
            if c.code.native.get().is_none()
                && crate::search::native_due(&c.code, span.len(), s.started)
            {
                let mark = Instant::now();
                c.code.promote_native(s.shared.store).map_err(fault)?;
                self.compile_time += mark.elapsed();
            }
            let end = span.end;
            let mut generated = 0u64;
            let mut found = 0u64;
            for id in span {
                let cur = self.q.state(id, &mut parent);
                let n = expand(s, cur, buf)?;
                ticks += 1 + n;
                if ticks >= 128 {
                    poll().map_err(|_| Stop::Memory)?;
                    ticks = 0;
                }
                self.nodes[id].fanout = n as u16;
                if n == 0 && c.deadlock {
                    self.spans.push(end..self.q.len);
                    return Ok(Some(Problem { parent: id, bad: None }));
                }
                let edges = u64::from(self.group.weight(self.nodes[id].mask)) * n as u64;
                generated = generated.checked_add(edges).ok_or(Stop::Resume)?;
                for (j, row) in buf.chunks_exact(c.vars).enumerate() {
                    if row == cur {
                        continue;
                    }
                    let (dest, new, mask) = self.intern(&mut s.heap, row, id, j + 1)?;
                    if new {
                        found = found
                            .checked_add(u64::from(self.group.weight(mask)))
                            .ok_or(Stop::Resume)?;
                        let changed = changes(c, row, Some(cur));
                        if violated(&mut checks, &mut s.heap, c, row, Some(cur), changed)
                            .map_err(fault)?
                            .is_some()
                        {
                            self.spans.push(end..self.q.len);
                            return Ok(Some(Problem { parent: id, bad: Some(dest) }));
                        }
                    }
                }
            }
            r.generated = r.generated.checked_add(generated).ok_or(Stop::Resume)?;
            if found == 0 {
                return Ok(None);
            }
            r.distinct = r.distinct.checked_add(found).ok_or(Stop::Resume)?;
            r.depth += 1;
            r.distinct_by_depth.try_reserve(1).map_err(|_| Stop::Memory)?;
            r.distinct_by_depth.push(r.distinct);
            self.spans.push(end..self.q.len);
        }
        Err(Stop::Resume)
    }

    // The first concrete representative records its arrival in the
    // representative graph. Reconstruct only the part of each level
    // before its chosen ancestor. Complete expansions of earlier
    // parents can be permuted, but the ancestor uses concrete order.
    fn recover(
        &mut self,
        s: &mut Search,
        r: &mut Report,
        p: &Problem,
        buf: &mut Vec<Word>,
    ) -> Result<(usize, Vec<Word>)> {
        let budget = self.q.budget;
        let poll = budget.sampler();
        let c = s.shared.compiled;
        let mut path = vec![p.parent];
        let mut root = p.parent;
        while path.len() + 1 < self.spans.len() {
            root = self.q.parent(root);
            path.push(root);
        }
        path.reverse();
        let anchor = self.q.parent(root);
        let first = &self.spans[0];
        if self.seeds.get(anchor).is_none_or(|&(id, _)| id != root) {
            return Err(Stop::Replay);
        }
        let mut before = zeros(budget, first.len())?;
        for &(id, coset) in &self.seeds[..anchor] {
            before[id - first.start] |= coset;
        }
        let mut raw = [Word::FALSE; MAX_WIDTH];
        let mut ticks = 0;
        let mut suffix = space(budget, c.vars * path.len())?;
        let mut emitted = 0u64;
        for (l, &pivot) in path.iter().enumerate() {
            let current = self.spans[l].clone();
            let next = self.spans[l + 1].clone();
            if !current.contains(&pivot) || before[pivot - current.start] != 0 {
                return Err(Stop::Replay);
            }
            let mut after = zeros(budget, next.len())?;
            let cut = if let Some(&child) = path.get(l + 1) {
                (self.nodes[child].edge as usize).checked_sub(1).ok_or(Stop::Replay)?
            } else {
                p.bad.map_or(0, |bad| self.nodes[bad].edge as usize)
            };
            for id in current.start..=pivot {
                let prefix = id == pivot;
                let mask = before[id - current.start];
                if !prefix && mask == 0 {
                    return Err(Stop::Replay);
                }
                let cur = self.q.state(id, &mut raw);
                if prefix && l > 0 {
                    suffix.extend_from_slice(cur);
                }
                let n = expand(s, cur, buf)?;
                ticks += n + 1;
                if ticks >= 128 {
                    poll().map_err(|_| Stop::Memory)?;
                    ticks = 0;
                }
                if !prefix && n != self.nodes[id].fanout as usize || prefix && cut > n {
                    return Err(Stop::Replay);
                }
                let take = if prefix { cut } else { n };
                if l + 1 == path.len() {
                    let copies = if prefix { 1 } else { size(mask, self.nodes[id].mask)? };
                    emitted =
                        emitted.checked_add(u64::from(copies) * take as u64).ok_or(Stop::Replay)?;
                }
                for row in buf.chunks_exact(c.vars).take(take) {
                    if row == cur {
                        continue;
                    }
                    let (dest, new, child) = self.intern(&mut s.heap, row, id, 0)?;
                    if new || dest >= next.end {
                        return Err(Stop::Replay);
                    }
                    if !next.contains(&dest) {
                        continue;
                    }
                    let coset = self.group.transport(self.nodes[dest].mask, child);
                    let image = if prefix { coset } else { self.group.product(mask, coset) };
                    after[dest - next.start] |= image;
                }
            }
            before = after;
        }
        let final_span = self.spans.last().ok_or(Stop::Replay)?;
        let mut extra = 0u64;
        for (j, m) in before.into_iter().enumerate() {
            extra = extra
                .checked_add(u64::from(size(m, self.nodes[final_span.start + j].mask)?))
                .ok_or(Stop::Replay)?;
        }
        if let Some(id) = p.bad {
            suffix.extend_from_slice(self.q.state(id, &mut raw));
        }
        r.generated = r.generated.checked_add(emitted).ok_or(Stop::Replay)?;
        r.distinct = r.distinct.checked_add(extra).ok_or(Stop::Replay)?;
        r.depth += u32::from(extra > 0);
        Ok((anchor, suffix))
    }
}

fn zeros(budget: &Budget, n: usize) -> Result<Vec<u32>> {
    let mut v = space(budget, n)?;
    v.resize(n, 0);
    Ok(v)
}

fn size(mask: u32, minima: u32) -> Result<u32> {
    let stab = minima.count_ones();
    let n = mask.count_ones();
    if stab == 0 || !n.is_multiple_of(stab) {
        return Err(Stop::Replay);
    }
    Ok(n / stab)
}

fn expand(s: &mut Search, cur: &[Word], out: &mut Vec<Word>) -> Result<usize> {
    let c = s.shared.compiled;
    out.clear();
    let done = s
        .walk
        .run(&mut s.heap, &c.next, cur, &mut |_, state, emit| {
            if emit.overflow.is_some() || out.len() >= c.vars * FANOUT {
                return Ok(false);
            }
            out.extend_from_slice(state);
            Ok(true)
        })
        .map_err(fault)?;
    if !done {
        return Err(Stop::Resume);
    }
    Ok(out.len() / c.vars)
}

pub(super) fn attempt(s: &mut Search, req: &mut Request) -> Result<Report> {
    let start = Instant::now();
    let shared = s.shared;
    let c = shared.compiled;
    let budget = &shared.budget;
    if s.frontiers.first().is_none_or(|f| f.len() != 1) || !c.code.wants_native {
        return Err(Stop::Resume);
    }
    let carrier = proof::prove(shared.program).ok_or(Stop::Resume)?;
    let group = Group::new(carrier, &c.code.layout, budget)?;
    let mut search = Orbits {
        group,
        q: Queue::with_width(budget, c, 2 * c.vars)?,
        nodes: vec![],
        compile_time: Duration::ZERO,
        seeds: space(budget, s.distinct)?,
        spans: space(budget, LAYERS + 1)?,
    };
    search.seed(s)?;

    let mut report = Report {
        outcome: Outcome::Ok,
        distinct: s.distinct as u64,
        generated: s.generated,
        depth: s.frontiers.len() as u32,
        distinct_by_depth: s.distinct_by_depth.clone(),
        elapsed: Duration::ZERO,
        unchecked: vec![],
        witnesses: vec![],
        search: None,
    };
    let mut buf = space(budget, FANOUT * c.vars)?;
    let setup = start.elapsed();
    let problem = search.search(s, &mut report, &mut buf)?;
    let setup = setup + search.compile_time;
    let forward = start.elapsed() - setup;
    let nodes = search.nodes.len();
    if let Some(p) = problem {
        let (anchor, suffix) = search.recover(s, &mut report, &p, &mut buf)?;
        drop(search);
        let targets = suffix.chunks_exact(c.vars).map(|w| Some(shared.fields(shared.store, w)));
        report.outcome = s.confirm_steps(anchor, p.bad.is_none(), targets).ok_or(Stop::Replay)?;
        req.orbit(nodes, setup, forward, start.elapsed() - setup - forward);
        req.confirmed();
    } else {
        req.orbit(nodes, setup, forward, Duration::ZERO);
    }
    budget.check(0).map_err(|_| Stop::Memory)?;
    Ok(report)
}
