//! Exact breadth-first search by images of disjoint guarded assignments.
//! Each action contributes once per enabled parent, even on a self loop or
//! when another action has the same image. Only discovery takes a union.
mod compile;
mod sets;

use crate::packed::lower::PackedProgram;
use crate::packed_cpu::diagram::{
    compile::Program,
    sets::{EMPTY, Result, Set, Sets, Stop, Stop::Decline},
};
use crate::packed_cpu::search::Finish;
use crate::{
    Report,
    memory::{Budget, OUT_OF_MEMORY},
};
use std::time::{Duration, Instant};

impl Sets<'_> {
    fn keys(&mut self, keys: &[u64]) -> Result<Set> {
        let mut set = EMPTY;
        for &key in keys {
            let single = self.cube(!0, key)?;
            set = self.or(set, single)?;
        }
        Ok(set)
    }

    fn expand(&mut self, program: &Program, parents: Set) -> Result<(Set, u64)> {
        let mut children = EMPTY;
        let mut generated = 0u64;
        for rule in &program.rules {
            let domain = self.and(parents, rule.guard)?;
            if domain != EMPTY {
                generated = generated.checked_add(self.count(domain)).ok_or(Decline)?;
                let image = self.image(domain, rule.cube)?;
                children = self.or(children, image)?;
            }
        }
        Ok((children, generated))
    }

    fn parents(&mut self, program: &Program, target: Set, layer: Set) -> Result<Set> {
        let mut parents = EMPTY;
        for rule in &program.rules {
            let domain = self.and(layer, rule.guard)?;
            if domain != EMPTY {
                let pre = self.preimage(target, rule.cube)?;
                let enabled = self.and(domain, pre)?;
                parents = self.or(parents, enabled)?;
            }
        }
        Ok(parents)
    }
}

struct Search<'a> {
    program: Program,
    anchors: &'a [u64],
    seen: Set,
    layers: Vec<Set>,
    report: Report,
}

impl Search<'_> {
    /// Work backwards to identify *all* earliest paths to a problem,
    /// then forwards in source order to choose the first such path.
    /// 'before' is the set discovered on this level before the chosen
    /// state: children of earlier parents plus its earlier siblings,
    /// intersected with the new states on this level. This also gives
    /// the exact partial counts when a deadlock and a failure compete.
    fn recover(&mut self, s: &mut Sets, dead: Set, bad: Set) -> Result<Finish> {
        let p = &self.program;
        let mut wanted = self.layers.clone();
        let (last, earlier) = wanted.split_last_mut().ok_or(Decline)?;
        let failures = s.parents(p, bad, *last)?;
        *last = s.or(dead, failures)?;
        let mut target = *last;
        for level in earlier.iter_mut().rev() {
            target = s.parents(p, target, *level)?;
            *level = target;
        }
        let anchor = self.anchors.iter().position(|&k| s.contains(target, k)).ok_or(Decline)?;
        let mut before = s.keys(&self.anchors[..anchor])?;
        let mut cur = self.anchors[anchor];
        let mut suffix = vec![];
        for (&level, &wanted) in self.layers.iter().zip(&wanted).skip(1) {
            let (mut earlier, _) = s.expand(p, before)?;
            let mut chosen = None;
            for rule in &p.rules {
                if !s.contains(rule.guard, cur) {
                    continue;
                }
                let child = (cur & !rule.mask) | rule.value;
                if s.contains(wanted, child) {
                    chosen = Some(child);
                    break;
                }
                let single = s.cube(!0, child)?;
                earlier = s.or(earlier, single)?;
            }
            cur = chosen.ok_or(Decline)?;
            before = s.and(level, earlier)?;
            if s.contains(before, cur) {
                return Err(Decline);
            }
            suffix.push(cur);
        }
        let (mut partial, mut count) = s.expand(p, before)?;
        let deadlock = s.contains(dead, cur);
        if !deadlock {
            let mut failed = false;
            for rule in &p.rules {
                if !s.contains(rule.guard, cur) {
                    continue;
                }
                let child = (cur & !rule.mask) | rule.value;
                count = count.checked_add(1).ok_or(Decline)?;
                let single = s.cube(!0, child)?;
                partial = s.or(partial, single)?;
                if s.contains(bad, child) {
                    suffix.push(child);
                    failed = true;
                    break;
                }
            }
            if !failed {
                return Err(Decline);
            }
        }
        let total = s.or(self.seen, partial)?;
        self.report.generated = self.report.generated.checked_add(count).ok_or(Decline)?;
        self.report.distinct = s.count(total);
        self.report.depth += u32::from(total != self.seen);
        Ok(Finish::Path { anchor, suffix, deadlock })
    }

    fn run(&mut self, s: &mut Sets, deadlock: bool, ordered: bool) -> Result<Finish> {
        while self.layers.len() <= 512 {
            s.poll()?;
            let frontier = *self.layers.last().ok_or(Decline)?;
            let (children, count) = s.expand(&self.program, frontier)?;
            let dead = if deadlock { s.minus(frontier, self.program.enabled)? } else { EMPTY };
            let bad = s.minus(children, self.program.valid)?;
            if dead != EMPTY || bad != EMPTY {
                return if ordered { self.recover(s, dead, bad) } else { Ok(Finish::Replay) };
            }
            self.report.generated = self.report.generated.checked_add(count).ok_or(Decline)?;
            let next = s.minus(children, self.seen)?;
            if next == EMPTY {
                return Ok(Finish::Complete);
            }
            self.seen = s.or(self.seen, next)?;
            self.report.distinct = s.count(self.seen);
            self.report.distinct_by_depth.push(self.report.distinct);
            self.report.depth += 1;
            self.layers.push(next);
        }
        Err(Decline)
    }
}

pub(super) struct Completed {
    pub(super) report: Report,
    pub(super) finish: Finish,
    pub(super) nodes: usize,
    pub(super) compiled: Duration,
}

fn solve(
    p: &PackedProgram,
    keys: &[u64],
    prefix: &Report,
    ordered: bool,
    budget: &Budget,
) -> Result<Completed> {
    let start = Instant::now();
    let mut s = Sets::new(compile::order(p)?, budget)?;
    let program = compile::compile(p, &mut s)?;
    let levels = &prefix.distinct_by_depth;
    let at = levels.iter().rev().nth(1).copied().unwrap_or_default() as usize;
    let anchors = keys.get(at..).ok_or(Decline)?;
    let frontier = s.keys(anchors)?;
    let old = s.keys(&keys[..at])?;
    let seen = s.or(old, frontier)?;
    if frontier == EMPTY
        || s.count(seen) != keys.len() as u64
        || s.minus(seen, program.valid)? != EMPTY
    {
        return Err(Decline);
    }
    let mut report = crate::packed_cpu::empty_report(crate::Outcome::Ok);
    report.distinct = keys.len() as u64;
    report.depth = prefix.depth;
    report.generated = prefix.generated;
    report.distinct_by_depth.clone_from(levels);
    let mut bfs = Search { program, anchors, seen, layers: vec![frontier], report };
    let compiled = start.elapsed();
    let finish = bfs.run(&mut s, p.deadlock, ordered)?;
    s.poll()?;
    Ok(Completed { report: bfs.report, finish, nodes: s.size(), compiled })
}

/// On a complexity limit or unsuccessful proof discard all speculative
/// counts. The ordinary frontier and any native plan remain usable.
pub(super) fn attempt(
    p: &PackedProgram,
    keys: &[u64],
    prefix: &Report,
    ordered: bool,
    budget: &Budget,
) -> std::result::Result<Option<Completed>, &'static str> {
    match solve(p, keys, prefix, ordered, budget) {
        Ok(result) => Ok(Some(result)),
        Err(Stop::Memory) => Err(OUT_OF_MEMORY),
        Err(Decline) => {
            budget.check(0)?;
            Ok(None)
        }
    }
}
