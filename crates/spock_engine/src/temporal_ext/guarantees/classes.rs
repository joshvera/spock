//! A finite quotient of unrestricted continuations for literal and equality guards.
//!
//! Partition each field at the union of its pre- and post-state cuts. Within
//! an interval predicates can see whether a field changed, but not its
//! precise value. From *any* member of a nonsingleton interval we can
//! choose a different member for the next step. Record that choice on
//! the edge, without duplicating rows. See StepNBA.row_live_iff.

use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Column {
    values: Vec<i128>,
    flexible: Vec<bool>,
    stride: usize,
}

impl Column {
    fn index(&self, row: usize) -> usize {
        row / self.stride % self.values.len()
    }

    fn value(&self, row: usize) -> i128 {
        self.values[self.index(row)]
    }

    fn can_change(&self, x: usize, y: usize) -> bool {
        self.index(x) != self.index(y) || self.flexible[self.index(x)]
    }

    fn partition(&mut self, lo: i128, hi: i128) {
        self.values.push(lo);
        self.values.sort_unstable();
        self.values.dedup();
        for (i, &start) in self.values.iter().enumerate() {
            let end = self.values.get(i + 1).map_or(hi, |&next| next - 1);
            self.flexible.push(start < end);
        }
    }
}

/// Nonstuttering alternatives for one control label. An equality test
/// constrains one coordinate. A signed literal may reverse that test.
#[derive(Default)]
struct Change<'a> {
    fixed: Vec<&'a Column>,
    different: Vec<&'a Column>,
    free: Vec<&'a Column>,
    guards: Vec<(&'a IntegerGuard, bool)>,
}

impl Change<'_> {
    fn allows(&self, x: usize, y: usize, spare: bool, columns: &BTreeMap<&[u32], Column>) -> bool {
        // Distinct rows differ on a visible interval or hidden assignment.
        // Within one row there must still be a witness for a *real* change.
        (x != y
            || spare
            || !self.different.is_empty()
            || self.free.iter().any(|c| c.can_change(x, y)))
            && self.fixed.iter().all(|c| c.index(x) == c.index(y))
            && self.different.iter().all(|c| c.can_change(x, y))
            && self.guards.iter().all(|(guard, sign)| {
                guard.holds(|post, path| columns[path].value(if post { y } else { x })) == *sign
            })
    }
}

impl Classifier<'_> {
    fn change<'a>(
        &'a self,
        label: &[Literal],
        columns: &'a BTreeMap<&[u32], Column>,
    ) -> Option<Change<'a>> {
        let mut test = Change::default();
        let mut fixed = BTreeMap::new();
        for l in label.iter().filter(|l| l.atom.step) {
            let i = l.atom.pred as usize;
            if let StepTable::Uniform(v) = self.steps[i] {
                if v != l.positive {
                    return None;
                }
                continue;
            }
            let id = self.planner.steps[i].0.f;
            if let Some((path, same)) = self.checks.equality.get(&id) {
                let keep = *same == l.positive;
                if fixed.insert(path.as_slice(), keep).is_some_and(|prev| prev != keep) {
                    return None;
                }
            } else {
                test.guards.push((&self.checks.steps[&id], l.positive));
            }
        }
        for (&path, col) in columns {
            match fixed.get(path) {
                Some(true) => test.fixed.push(col),
                Some(false) => test.different.push(col),
                None => test.free.push(col),
            }
        }
        Some(test)
    }

    pub(super) fn partition(
        &self,
        aut: &Automaton,
        view: &StateView<'_>,
        ctx: &EvalCtx<'_, '_, '_>,
    ) -> Result<Option<Continuations>, Error> {
        let Some(fields) = &self.checks.fields else { return Ok(None) };
        let mut columns: BTreeMap<&[u32], Column> = BTreeMap::new();
        for literal in aut.labels.iter().flatten() {
            let i = literal.atom.pred as usize;
            let guard = if literal.atom.step {
                if matches!(self.steps[i], StepTable::Uniform(_)) {
                    continue;
                }
                let id = self.planner.steps[i].0.f;
                if let Some((path, _)) = self.checks.equality.get(&id) {
                    columns.entry(path).or_default();
                    continue;
                }
                self.checks.steps.get(&id)
            } else {
                if self.tables[i].is_some() {
                    continue;
                }
                self.checks.integer.get(&self.planner.states[i].0.f)
            };
            let Some(guard) = guard else { return Ok(None) };
            if !guard.interval_partitionable() {
                return Ok(None);
            }
            for (_, path, _, _, cuts) in guard.axes() {
                columns.entry(path).or_default().values.extend_from_slice(cuts);
            }
        }
        let hidden = view.prod.map_or(1, |dom| dom.len);
        let mut width = hidden;
        let mut spare = false;
        for (path, &(lo, hi)) in fields {
            if let Some(col) = columns.get_mut(path.as_slice()) {
                col.partition(lo, hi);
                col.stride = width;
                width = width.saturating_mul(col.values.len());
            } else {
                spare |= lo < hi;
            }
        }
        if columns.values().any(|col| col.stride == 0) {
            return Ok(None);
        }
        check_size(aut, width)?;
        // The initial representative is arbitrary within its interval.
        // Never use equality of two projected graph rows as a step test:
        // the observed prefix is evaluated on the original State values.
        let mut rows = Vec::with_capacity(view.states());
        for u in 0..view.states() {
            let state = (ctx.words)(view.visible_state(u as u32));
            let mut row = u % hidden;
            for (&path, col) in &columns {
                let mut word = state[path[0] as usize];
                for &field in &path[1..] {
                    word = ctx.store.words(word)[field as usize];
                }
                let value =
                    word.as_bool().map_or_else(|| i128::from(ctx.heap.as_int(word)), i128::from);
                let i = col.values.partition_point(|&v| v <= value);
                row += i.saturating_sub(1) * col.stride;
            }
            rows.push(row);
        }
        let state = |i: usize, x: usize| {
            if let Some(values) = &self.tables[i] {
                return values[x % hidden];
            }
            self.checks.integer[&self.planner.states[i].0.f].holds(|_, path| columns[path].value(x))
        };
        let changes: Vec<_> = aut.labels.iter().map(|label| self.change(label, &columns)).collect();
        Ok(Some(product(aut, width, rows, state, |q, x, y| {
            changes[q].as_ref().is_some_and(|change| change.allows(x, y, spare, &columns))
        })))
    }
}
