//! An abstract interpreter of spock's IR over sets of possible values.
//!
//! Each value carries the slots it depends on, so running an action gives its footprint. Three
//! rules keep the footprint honest:
//!
//! - A value that can be only one thing depends on nothing, since every state the bounds allow
//!   gives it. This is the only way a read is dropped.
//! - Whatever can decide an error is read at once ([`Interp::charge`]), used or not.
//! - A copy of a slot is known by where it came from ([`Av::copy`]), not by its value, so only
//!   assigning a slot to itself leaves it unwritten.

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use spock_ir::{
    BinOp, Builtin, ConstId, Domain, Expr, ExprKind, FnId, LocalId, PathStep, Pattern, Program,
    Step, Ty, Type, TypeDefKind, UnOp, Value,
};

use crate::footprint::{
    SlotSet, Slots,
    value::{self, Res, Val},
};

/// The most values a slot may have in its bounds before it may have any.
const MAX_BOUND: usize = 32;
/// The most values a value inside an action may have before it may be any.
const MAX_VALUES: usize = 256;
/// The most values an interpreter may copy or compare, counted by [`value::size`]. One step can copy
/// a value of any size, and a value can hold another twice over, so `fuel` alone bounds neither its
/// time nor its memory.
const MAX_COPIED: u64 = 1 << 20;
/// The largest value it makes, counted the same way: some way under `MAX_COPIED`, so that it gives up
/// on one that keeps doubling before that costs much.
const MAX_SIZE: u64 = 1 << 14;
/// The deepest nesting of expressions, steps and calls the interpreter follows.
const MAX_DEPTH: u32 = 96;

/// The values something may have, or none if it may be anything. An empty set is a value that
/// is never computed: every path to it stops or fails.
pub(crate) type Vals = Option<Rc<BTreeSet<Val>>>;

/// An abstract value.
#[derive(Clone, Debug)]
pub(crate) struct Av {
    pub shape: Shape,
    /// The slots the value depends on, for [`Shape::Vals`]. The other shapes keep them inside.
    pub deps: SlotSet,
    /// The slot of the parent state this is the value of, whatever that is.
    pub copy: Option<usize>,
}

#[derive(Clone, Debug)]
pub(crate) enum Shape {
    Vals(Vals),
    /// A map, key by key. A key without a cell is absent.
    Map(Rc<BTreeMap<Val, Cell>>),
    /// A state, field by field.
    State(Rc<Vec<Av>>),
}

/// What a map holds at one key.
#[derive(Clone, Debug)]
pub(crate) struct Cell {
    /// Whether the key may be absent.
    pub absent: bool,
    /// Its value if it is present, always a [`Shape::Vals`]. Its `deps` and `copy` cover
    /// whether the key is present too.
    pub av: Av,
}

/// What a slot may hold in any reachable state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bound {
    pub absent: bool,
    pub vals: Vals,
}

impl Bound {
    /// The bound of a slot nothing has written yet.
    pub(crate) fn empty() -> Bound {
        Bound { absent: false, vals: none() }
    }

    /// Anything, for a slot of a map or of another field.
    pub(crate) fn any(keyed: bool) -> Bound {
        Bound { absent: keyed, vals: None }
    }

    /// Adds what `other` allows, and says if that was anything new.
    pub(crate) fn join(&mut self, other: &Bound, keyed: bool) -> bool {
        let absent = self.absent || other.absent;
        let new = match (&self.vals, &other.vals) {
            (Some(a), Some(b)) => {
                let all: BTreeSet<Val> = a.union(b).cloned().collect();
                if all.len() > MAX_BOUND {
                    Bound::any(keyed)
                } else {
                    Bound { absent, vals: Some(Rc::new(all)) }
                }
            }
            _ => Bound::any(keyed),
        };
        let grew = new != *self;
        *self = new;
        grew
    }

    fn is_absent(&self) -> bool {
        self.absent && self.vals.as_ref().is_some_and(|v| v.is_empty())
    }
}

/// How many values `vals` holds, by [`value::size`].
pub(crate) fn weight(vals: &Vals) -> u64 {
    vals.as_ref().map_or(0, |vals| value::total(vals.iter().map(|v| &v.0)))
}

fn none() -> Vals {
    Some(Rc::new(BTreeSet::new()))
}

impl Av {
    fn new(vals: Vals, deps: SlotSet) -> Av {
        Av { shape: Shape::Vals(vals), deps, copy: None }.settled()
    }

    pub(crate) fn any(deps: SlotSet) -> Av {
        Av { shape: Shape::Vals(None), deps, copy: None }
    }

    /// A value never computed.
    fn never() -> Av {
        Av { shape: Shape::Vals(none()), deps: SlotSet::default(), copy: None }
    }

    pub(crate) fn known(v: Value) -> Av {
        Av::new(Some(Rc::new(BTreeSet::from([Val(v)]))), SlotSet::default())
    }

    fn bools(t: bool, f: bool, deps: SlotSet) -> Av {
        let vals = [(t, true), (f, false)].into_iter().filter(|(may, _)| *may);
        Av::new(Some(Rc::new(vals.map(|(_, b)| Val(Value::Bool(b))).collect())), deps)
    }

    /// A value that can be only one thing depends on nothing.
    fn settled(mut self) -> Av {
        if matches!(&self.shape, Shape::Vals(Some(v)) if v.len() == 1) {
            self.deps = SlotSet::default();
        }
        self
    }

    /// The value, if it can be only one.
    pub(crate) fn single(&self) -> Option<&Value> {
        match &self.shape {
            Shape::Vals(Some(v)) if v.len() == 1 => v.first().map(|v| &v.0),
            _ => None,
        }
    }

    fn is_never(&self) -> bool {
        match &self.shape {
            Shape::Vals(v) => v.as_ref().is_some_and(|v| v.is_empty()),
            Shape::Map(cells) => cells.values().any(|c| !c.absent && c.av.is_never()),
            Shape::State(fields) => fields.iter().any(Av::is_never),
        }
    }

    /// Whether it may be true, and whether it may be false.
    fn truth(&self) -> (bool, bool) {
        let may = |b| match &self.shape {
            Shape::Vals(Some(v)) => v.contains(&Val(Value::Bool(b))),
            _ => true,
        };
        (may(true), may(false))
    }

    /// Everything it depends on.
    pub(crate) fn all_deps(&self) -> SlotSet {
        let mut deps = self.deps.clone();
        match &self.shape {
            Shape::Vals(_) => {}
            Shape::Map(cells) => cells.values().for_each(|c| deps.union(&c.av.deps)),
            Shape::State(fields) => fields.iter().for_each(|f| deps.union(&f.all_deps())),
        }
        deps
    }
}

impl Cell {
    fn absent() -> Cell {
        Cell { absent: true, av: Av::never() }
    }

    fn present(av: Av) -> Cell {
        Cell { absent: false, av }
    }

    fn is_absent(&self) -> bool {
        self.absent && self.av.is_never()
    }

    /// As [`Av::settled`], for the value and whether there is one.
    fn new(absent: bool, vals: Vals, deps: SlotSet, copy: Option<usize>) -> Cell {
        let sure = vals.as_ref().is_some_and(|v| v.len() + usize::from(absent) == 1);
        let deps = if sure { SlotSet::default() } else { deps };
        Cell { absent, av: Av { shape: Shape::Vals(vals), deps, copy } }
    }

    fn vals(&self) -> Vals {
        match &self.av.shape {
            Shape::Vals(v) => v.clone(),
            _ => None,
        }
    }
}

/// The locals of the body being run.
pub(crate) type Env = Vec<Option<Av>>;

/// What running some code did.
#[derive(Debug, Default)]
pub(crate) struct Effects {
    pub reads: SlotSet,
    pub writes: SlotSet,
    /// Whether a map field may get a key that has no slot.
    pub overflow: bool,
    /// The errors that may have happened.
    pub faults: u64,
    /// The successors it may have yielded: how many yields it may have reached.
    pub emits: u64,
    /// What each slot in `writes` may have been given.
    pub given: BTreeMap<usize, Bound>,
}

/// The elements of a domain: each with whether it is there in every state, or none if they
/// aren't known.
struct Elements {
    items: Option<Vec<(Value, bool)>>,
    deps: SlotSet,
}

/// A combination of binders' elements.
#[derive(Clone, Copy)]
struct Combo {
    /// Whether it is there in every state.
    sure: bool,
    /// Whether it is one combination, and not any number of them, of a set not known here.
    one: bool,
}

impl Combo {
    const ALL: Combo = Combo { sure: true, one: true };
}

/// An arm of a match that may be taken, with what its pattern binds.
pub(crate) struct Taken {
    pub arm: usize,
    pub binds: Vec<(LocalId, Av)>,
}

/// A path step whose key is evaluated.
enum At {
    Part(u32),
    Key(Av),
}

pub(crate) struct Interp<'p> {
    pub p: &'p Program,
    pub slots: &'p Slots,
    /// What each slot of the parent state may hold.
    pub bounds: Vec<Bound>,
    pub fx: Effects,
    /// How much more it may do. At zero its results mean nothing: see [`Interp::spent`].
    pub fuel: u64,
    /// How many more values it may copy or compare: see [`Interp::copy`].
    copies: u64,
    consts: BTreeMap<ConstId, Av>,
    depth: u32,
}

impl<'p> Interp<'p> {
    pub(crate) fn new(p: &'p Program, slots: &'p Slots, bounds: Vec<Bound>, fuel: u64) -> Self {
        Interp {
            p,
            slots,
            bounds,
            fx: Effects::default(),
            fuel,
            copies: MAX_COPIED,
            consts: BTreeMap::new(),
            depth: 0,
        }
    }

    /// Whether it ran out of fuel or of copies, or met code nested too deeply, and so gave up.
    pub(crate) fn spent(&self) -> bool {
        self.fuel == 0
    }

    fn burn(&mut self, n: u64) -> bool {
        self.fuel = self.fuel.saturating_sub(n);
        self.fuel > 0
    }

    /// Whether it may copy `n` values. It must ask before it does, and if not, it gives up.
    pub(crate) fn copy(&mut self, n: u64) -> bool {
        match self.copies.checked_sub(n) {
            Some(left) => self.copies = left,
            None => (self.copies, self.fuel) = (0, 0),
        }
        self.fuel > 0
    }

    /// [`Interp::copy`], to make `count` values, none of them over [`MAX_SIZE`] on average.
    fn make(&mut self, n: u64, count: usize) -> bool {
        let large = n / (count as u64).max(1) > MAX_SIZE;
        self.copy(if large { u64::MAX } else { n })
    }

    /// Something that `deps` decide may be an error.
    fn charge(&mut self, deps: &SlotSet) {
        self.fx.faults += 1;
        self.fx.reads.union(deps);
    }

    /// Code that ran only for some values of `deps` may have failed since `before`: then they
    /// decide an error too.
    fn guard(&mut self, before: u64, deps: &SlotSet) {
        if self.fx.faults != before {
            self.fx.reads.union(deps);
        }
    }

    /// The parent state.
    pub(crate) fn parent(&self) -> Av {
        let field = |f: &crate::footprint::FieldSlots| match &f.keys {
            None => {
                let vals = self.bounds[f.first].vals.clone();
                let deps = SlotSet::of(f.first);
                Av { shape: Shape::Vals(vals), deps, copy: Some(f.first) }.settled()
            }
            Some(keys) => {
                let cell = |(i, k): (usize, &Val)| {
                    let slot = f.first + i;
                    let Bound { absent, vals } = self.bounds[slot].clone();
                    (k.clone(), Cell::new(absent, vals, SlotSet::of(slot), Some(slot)))
                };
                let cells = keys.iter().enumerate().map(cell).collect();
                Av { shape: Shape::Map(Rc::new(cells)), deps: SlotSet::default(), copy: None }
            }
        };
        let fields = self.slots.fields.iter().map(field).collect();
        Av { shape: Shape::State(Rc::new(fields)), deps: SlotSet::default(), copy: None }
    }

    // Shapes.

    fn is_state(&self, ty: Ty) -> bool {
        matches!(self.p.ty(ty), Type::Def(id) if *id == self.p.state)
    }

    /// `av` as a set of values, without what is known of its parts.
    fn flat(&mut self, av: &Av) -> Av {
        match &av.shape {
            Shape::Vals(_) => av.clone(),
            Shape::State(_) if av.is_never() => Av::never(),
            Shape::State(_) => Av::any(av.all_deps()),
            Shape::Map(cells) => {
                let mut maps: Vec<Vec<(Value, Value)>> = vec![Vec::new()];
                // The size of all of `maps`.
                let mut size = 1;
                for (k, c) in cells.iter() {
                    let Some(vals) = c.vals() else { return Av::any(av.all_deps()) };
                    let n = maps.len() * (vals.len() + usize::from(c.absent));
                    if n > MAX_VALUES || !self.burn(n as u64) {
                        return Av::any(av.all_deps());
                    }
                    let ways = vals.len() as u64;
                    let added =
                        value::size(&k.0).saturating_mul(ways) + weight(&Some(vals.clone()));
                    size = u64::saturating_mul(size, ways + u64::from(c.absent))
                        .saturating_add(added.saturating_mul(maps.len() as u64));
                    if !self.make(size, n) {
                        return Av::any(av.all_deps());
                    }
                    let mut next = Vec::with_capacity(n);
                    for m in &maps {
                        if c.absent {
                            next.push(m.clone());
                        }
                        for v in vals.iter() {
                            let mut m = m.clone();
                            m.push((k.0.clone(), v.0.clone()));
                            next.push(m);
                        }
                    }
                    maps = next;
                }
                let vals = maps.into_iter().map(|m| Val(Value::Map(m))).collect();
                Av::new(Some(Rc::new(vals)), av.all_deps())
            }
        }
    }

    /// `av`, a map, key by key, if its possible keys are known.
    fn cells(&mut self, av: &Av) -> Option<Rc<BTreeMap<Val, Cell>>> {
        match &av.shape {
            Shape::Map(cells) => Some(cells.clone()),
            Shape::State(_) | Shape::Vals(None) => None,
            Shape::Vals(vals @ Some(maps)) => {
                if !self.copy(weight(vals)) {
                    return None;
                }
                let mut cells: BTreeMap<Val, (usize, BTreeSet<Val>)> = BTreeMap::new();
                for m in maps.iter() {
                    let Value::Map(pairs) = &m.0 else { return None };
                    for (k, v) in pairs {
                        let (n, vals) = cells.entry(Val(k.clone())).or_default();
                        *n += 1;
                        vals.insert(Val(v.clone()));
                    }
                }
                let cell = |(k, (n, vals)): (Val, (usize, BTreeSet<Val>))| {
                    let absent = n < maps.len();
                    (k, Cell::new(absent, Some(Rc::new(vals)), av.deps.clone(), None))
                };
                Some(Rc::new(cells.into_iter().map(cell).collect()))
            }
        }
    }

    fn map_of(cells: BTreeMap<Val, Cell>) -> Av {
        Av { shape: Shape::Map(Rc::new(cells)), deps: SlotSet::default(), copy: None }
    }

    /// `av`, a state, field by field.
    fn fields(&mut self, av: &Av) -> Rc<Vec<Av>> {
        if let Shape::State(fields) = &av.shape {
            return fields.clone();
        }
        let n = self.slots.fields.len();
        if let Shape::Vals(vals) = &av.shape
            && !self.copy(weight(vals))
        {
            return Rc::new(vec![Av::any(av.deps.clone()); n]);
        }
        let part = |i: usize| match &av.shape {
            Shape::Vals(Some(states)) => {
                let field = |s: &Val| match value::part(&s.0, i as u32) {
                    Res::Ok(v) => Some(Val(v)),
                    _ => None,
                };
                let vals: Option<BTreeSet<Val>> = states.iter().map(field).collect();
                Av::new(vals.map(Rc::new), av.deps.clone())
            }
            _ => Av::any(av.deps.clone()),
        };
        Rc::new((0..n).map(part).collect())
    }

    /// Either of `a` and `b`, as the slots in `choice` decide.
    ///
    /// The choice is added to each joined value, key by key and field by field, and only then may
    /// one be settled. Added to a side alone it would be lost: what is always one thing on its side
    /// depends on nothing, and a key a side lacks has no cell there to hold it.
    fn join(&mut self, a: Av, b: Av, choice: &SlotSet) -> Av {
        let copy = a.copy.filter(|_| a.copy == b.copy);
        match (&a.shape, &b.shape) {
            (Shape::State(_), _) | (_, Shape::State(_)) => {
                if a.is_never() || b.is_never() {
                    return if a.is_never() { b } else { a };
                }
                let (x, y) = (self.fields(&a), self.fields(&b));
                let fields = x
                    .iter()
                    .zip(y.iter())
                    .map(|(x, y)| self.join(x.clone(), y.clone(), choice))
                    .collect();
                Av { shape: Shape::State(Rc::new(fields)), deps: SlotSet::default(), copy: None }
            }
            (Shape::Map(_), _) | (_, Shape::Map(_)) => {
                if a.is_never() || b.is_never() {
                    return if a.is_never() { b } else { a };
                }
                let (Some(x), Some(y)) = (self.cells(&a), self.cells(&b)) else {
                    let mut deps = a.all_deps();
                    deps.union(&b.all_deps());
                    deps.union(choice);
                    return Av::any(deps);
                };
                let keys: BTreeSet<&Val> = x.keys().chain(y.keys()).collect();
                let mut cells = BTreeMap::new();
                for k in keys {
                    if !self.copy(value::size(&k.0)) {
                        break;
                    }
                    let (c, d) = (x.get(k).cloned(), y.get(k).cloned());
                    let (c, d) = (c.unwrap_or(Cell::absent()), d.unwrap_or(Cell::absent()));
                    cells.insert(k.clone(), self.join_cells(c, d, choice));
                }
                Self::map_of(cells)
            }
            (Shape::Vals(x), Shape::Vals(y)) => {
                let vals = match (x, y) {
                    (Some(_), Some(_)) if !self.copy(weight(x) + weight(y)) => None,
                    (Some(x), Some(y)) => {
                        let all: BTreeSet<Val> = x.union(y).cloned().collect();
                        self.burn(all.len() as u64);
                        (all.len() <= MAX_VALUES).then(|| Rc::new(all))
                    }
                    _ => None,
                };
                let mut deps = a.deps;
                deps.union(&b.deps);
                deps.union(choice);
                Av { shape: Shape::Vals(vals), deps, copy }.settled()
            }
        }
    }

    fn join_cells(&mut self, a: Cell, b: Cell, choice: &SlotSet) -> Cell {
        let copy = a.av.copy.filter(|_| a.av.copy == b.av.copy);
        let absent = a.absent || b.absent;
        // Unsettled: what one side alone decides, the choice between them may not.
        let mut deps = a.av.deps.clone();
        deps.union(&b.av.deps);
        deps.union(choice);
        let vals = match self.join(a.av, b.av, choice).shape {
            Shape::Vals(v) => v,
            _ => None,
        };
        Cell::new(absent, vals, deps, copy)
    }

    // Operations on sets of values.

    /// `f` of every combination of `args`. `total` says it can't fail, even on values not
    /// known here, and gives what it can be then. `cost` is at least as many values as `f` copies.
    fn lift(
        &mut self,
        args: &[Av],
        total: Option<Vals>,
        cost: impl Fn(&[&Value]) -> u64,
        f: impl Fn(&[&Value]) -> Res,
    ) -> Av {
        let args: Vec<Av> = args.iter().map(|a| self.flat(a)).collect();
        if args.iter().any(Av::is_never) {
            return Av::never();
        }
        let mut deps = SlotSet::default();
        args.iter().for_each(|a| deps.union(&a.deps));
        let mut sets = Vec::with_capacity(args.len());
        let mut n = 1usize;
        for a in &args {
            if let Shape::Vals(Some(v)) = &a.shape {
                n = n.saturating_mul(v.len());
                sets.push(v.iter().map(|v| &v.0).collect::<Vec<_>>());
            }
        }
        let known = sets.len() == args.len() && n <= MAX_VALUES && self.burn(n as u64);
        let unknown = |me: &mut Self, deps: SlotSet| match &total {
            Some(vals) => Av::new(vals.clone(), deps),
            None => {
                me.charge(&deps);
                Av::any(deps)
            }
        };
        if !known {
            return unknown(self, deps);
        }
        let mut out = BTreeSet::new();
        let mut failed = false;
        let mut row = Vec::with_capacity(sets.len());
        for mut i in 0..n {
            row.clear();
            for s in &sets {
                row.push(s[i % s.len()]);
                i /= s.len();
            }
            if !self.make(cost(&row), 1) {
                return Av::any(deps);
            }
            match f(&row) {
                Res::Ok(v) => {
                    out.insert(Val(v));
                }
                Res::Fails => failed = true,
                Res::Unknown => return unknown(self, deps),
            }
        }
        if failed {
            self.charge(&deps);
        }
        Av::new(Some(Rc::new(out)), deps)
    }

    /// Any boolean, for an operation that can't fail.
    fn either() -> Option<Vals> {
        let both = [false, true].map(|b| Val(Value::Bool(b)));
        Some(Some(Rc::new(BTreeSet::from(both))))
    }

    /// The keys `key` may be of those in `cells`, whether it may be another, and the slots that
    /// choose between them.
    fn keys(&mut self, cells: &BTreeMap<Val, Cell>, key: &Av) -> (Vec<Val>, bool, SlotSet) {
        let copied = match &key.shape {
            Shape::Vals(keys @ Some(_)) => weight(keys),
            _ => value::total(cells.keys().map(|k| &k.0)),
        };
        if !self.copy(copied) {
            return (Vec::new(), true, key.all_deps());
        }
        match &key.shape {
            Shape::Vals(Some(keys)) => {
                let (there, others): (Vec<Val>, Vec<Val>) =
                    keys.iter().cloned().partition(|k| cells.contains_key(k));
                (there, !others.is_empty(), key.deps.clone())
            }
            _ => (cells.keys().cloned().collect(), true, key.all_deps()),
        }
    }

    /// `map[key]`.
    fn get(&mut self, map: &Av, key: &Av) -> Av {
        let key = self.flat(key);
        if map.is_never() || key.is_never() {
            return Av::never();
        }
        let Some(cells) = self.cells(map) else {
            let mut deps = map.all_deps();
            deps.union(&key.deps);
            self.charge(&deps);
            return Av::any(deps);
        };
        let (keys, mut missing, choice) = self.keys(&cells, &key);
        let mut decide = choice.clone();
        let mut out: Option<Av> = None;
        for k in &keys {
            let c = &cells[k];
            if c.absent {
                missing = true;
                decide.union(&c.av.deps);
            }
            let av = c.av.clone().settled();
            out = Some(match out {
                Some(out) => self.join(out, av, &choice),
                None => av,
            });
        }
        if missing {
            self.charge(&decide);
        }
        out.unwrap_or(Av::never())
    }

    /// Whether `key` is a key of `map`.
    fn has_key(&mut self, map: &Av, key: &Av) -> Av {
        let key = self.flat(key);
        if map.is_never() || key.is_never() {
            return Av::never();
        }
        let Some(cells) = self.cells(map) else {
            let mut deps = map.all_deps();
            deps.union(&key.deps);
            return Av::bools(true, true, deps);
        };
        let (keys, mut absent, mut deps) = self.keys(&cells, &key);
        let mut present = false;
        for k in &keys {
            let c = &cells[k];
            absent |= c.absent;
            present |= !c.av.is_never();
            deps.union(&c.av.deps);
        }
        Av::bools(present, absent, deps)
    }

    /// The set of `map`'s keys.
    fn key_set(&mut self, map: &Av) -> Av {
        if map.is_never() {
            return Av::never();
        }
        let Some(cells) = self.cells(map) else { return Av::any(map.all_deps()) };
        let mut deps = SlotSet::default();
        let mut sets: Vec<Vec<Value>> = vec![Vec::new()];
        let mut known = true;
        // The size of all of `sets`.
        let mut size = 1;
        for (k, c) in cells.iter().filter(|(_, c)| !c.is_absent()) {
            let added = value::size(&k.0).saturating_mul(sets.len() as u64);
            size = u64::saturating_mul(size, 1 + u64::from(c.absent)).saturating_add(added);
            if !self.copy(if c.absent { size } else { added }) {
                return Av::any(map.all_deps());
            }
            let without = c.absent.then(|| sets.clone());
            sets.iter_mut().for_each(|s| s.push(k.0.clone()));
            if let Some(without) = without {
                deps.union(&c.av.deps);
                known &= sets.len() * 2 <= MAX_VALUES;
                if known {
                    sets.extend(without);
                }
            }
        }
        if !known || !self.burn(sets.len() as u64) {
            return Av::any(deps);
        }
        let vals = sets.into_iter().map(|s| Val(Value::Set(s))).collect();
        Av::new(Some(Rc::new(vals)), deps)
    }

    /// `map` with `key` given `new`, or removed if it is none.
    fn put(&mut self, map: &Av, key: &Av, new: Option<&Av>) -> Av {
        let key = self.flat(key);
        let new = new.map(|v| self.flat(v));
        if map.is_never() || key.is_never() || new.as_ref().is_some_and(Av::is_never) {
            return Av::never();
        }
        let mut deps = map.all_deps();
        deps.union(&key.deps);
        if let Some(new) = &new {
            deps.union(&new.deps);
        }
        let Some(cells) = self.cells(map) else {
            return Av::any(deps);
        };
        let new = match new {
            Some(av) => Cell::present(av),
            None => Cell::absent(),
        };
        let key_weight = match &key.shape {
            Shape::Vals(keys) => weight(keys),
            _ => 0,
        };
        if !self.copy(value::total(cells.keys().map(|k| &k.0)) + key_weight) {
            return Av::any(deps);
        }
        let mut cells = (*cells).clone();
        match &key.shape {
            Shape::Vals(Some(keys)) if keys.len() == 1 => {
                keys.iter().for_each(|k| {
                    cells.insert(k.clone(), new.clone());
                });
            }
            Shape::Vals(Some(keys)) => {
                for k in keys.iter() {
                    let old = cells.remove(k).unwrap_or(Cell::absent());
                    let cell = self.join_cells(old, new.clone(), &key.deps);
                    cells.insert(k.clone(), cell);
                }
            }
            _ => return Av::any(deps),
        }
        Self::map_of(cells)
    }

    /// `base`, of type `ty`, with what is at `path` replaced by `new`.
    fn replace(&mut self, base: Av, ty: Ty, path: &[At], new: Av) -> Av {
        let Some((at, rest)) = path.split_first() else { return new };
        match at {
            At::Part(i) if self.is_state(ty) => {
                if base.is_never() || new.is_never() {
                    return Av::never();
                }
                let mut fields = (*self.fields(&base)).clone();
                let i = *i as usize;
                let (Some(old), Some(field)) = (fields.get(i), self.p.state_fields().get(i)) else {
                    return self.unknown(&[&base, &new]);
                };
                fields[i] = self.replace(old.clone(), field.ty, rest, new);
                Av { shape: Shape::State(Rc::new(fields)), deps: SlotSet::default(), copy: None }
            }
            At::Part(i) => {
                let new = if rest.is_empty() {
                    new
                } else {
                    let Some(part) = self.part_ty(ty, *i) else {
                        return self.unknown(&[&base, &new]);
                    };
                    let old = self.part(&base, *i);
                    self.replace(old, part, rest, new)
                };
                self.lift(&[base, new], None, copies_all, |v| value::with_part(v[0], *i, v[1]))
            }
            At::Key(key) => match *self.p.ty(ty) {
                Type::Map(_, v) => {
                    let new = if rest.is_empty() {
                        new
                    } else {
                        let old = self.get(&base, key);
                        self.replace(old, v, rest, new)
                    };
                    self.put(&base, key, Some(&new))
                }
                Type::Seq(t) => {
                    let args = [base.clone(), key.clone()];
                    let new = if rest.is_empty() {
                        new
                    } else {
                        let old = self.element(&args);
                        self.replace(old, t, rest, new)
                    };
                    let [base, key] = args;
                    self.lift(
                        &[base, key, new],
                        None,
                        |v| value::element_cost(v[0], v[1], Some(v[2])),
                        |v| value::element(v[0], v[1], Some(v[2])),
                    )
                }
                _ => self.unknown(&[&base, key, &new]),
            },
        }
    }

    fn part_ty(&self, ty: Ty, i: u32) -> Option<Ty> {
        match self.p.ty(ty) {
            Type::Def(id) => match &self.p.def(*id).kind {
                TypeDefKind::Struct(fields) => fields.get(i as usize).map(|f| f.ty),
                _ => None,
            },
            Type::Tuple(tys) => tys.get(i as usize).copied(),
            _ => None,
        }
    }

    fn part(&mut self, base: &Av, i: u32) -> Av {
        if let Shape::State(fields) = &base.shape
            && let Some(field) = fields.get(i as usize)
        {
            return field.clone();
        }
        // A part of a value not known here can't fail to be there.
        self.lift(
            std::slice::from_ref(base),
            Some(None),
            |v| value::part_cost(v[0], i),
            |v| value::part(v[0], i),
        )
    }

    /// Element `args[1]` of the sequence `args[0]`.
    fn element(&mut self, args: &[Av; 2]) -> Av {
        self.lift(
            args,
            None,
            |v| value::element_cost(v[0], v[1], None),
            |v| value::element(v[0], v[1], None),
        )
    }

    /// Any value or an error, decided by `args`.
    fn unknown(&mut self, args: &[&Av]) -> Av {
        let mut deps = SlotSet::default();
        args.iter().for_each(|a| deps.union(&a.all_deps()));
        self.charge(&deps);
        Av::any(deps)
    }

    // Domains.

    /// The values of `ty` in order, if there are few and they can be listed here.
    pub(crate) fn values(&mut self, ty: Ty) -> Option<Vec<Value>> {
        let p = self.p;
        let product = |me: &mut Self, tys: Vec<Ty>| -> Option<Vec<Vec<Value>>> {
            let mut rows = vec![Vec::new()];
            for ty in tys {
                let column = me.values(ty)?;
                if rows.len() * column.len() > MAX_VALUES {
                    return None;
                }
                let copied = value::total(rows.iter().flatten())
                    .saturating_mul(column.len() as u64)
                    + value::total(&column).saturating_mul(rows.len() as u64);
                if !me.make(copied, rows.len() * column.len()) {
                    return None;
                }
                let extend = |row: &Vec<Value>| -> Vec<Vec<Value>> {
                    column.iter().map(|v| row.iter().chain([v]).cloned().collect()).collect()
                };
                rows = rows.iter().flat_map(extend).collect();
            }
            Some(rows)
        };
        if !self.burn(1) {
            return None;
        }
        match p.ty(ty) {
            Type::Bool => Some(vec![Value::Bool(false), Value::Bool(true)]),
            Type::Range { lo, hi } => {
                let (lo, hi) = (self.int(*lo)?, self.int(*hi)?);
                if lo > hi {
                    return Some(Vec::new());
                }
                (hi.abs_diff(lo) < MAX_VALUES as u64).then(|| (lo..=hi).map(Value::Int).collect())
            }
            Type::Tuple(tys) => {
                Some(product(self, tys.clone())?.into_iter().map(Value::Tuple).collect())
            }
            Type::Def(id) => match &p.def(*id).kind {
                TypeDefKind::Atoms(atoms) => (atoms.len() <= MAX_VALUES)
                    .then(|| (0..atoms.len() as u32).map(|i| Value::Atom(*id, i)).collect()),
                TypeDefKind::Variant(ctors) => {
                    self.depth += 1;
                    let mut all = Some(Vec::new());
                    if self.depth <= MAX_DEPTH {
                        for (i, ctor) in ctors.iter().enumerate() {
                            let rows = product(self, ctor.fields.iter().map(|f| f.ty).collect());
                            all = all.zip(rows).map(|(mut all, rows)| {
                                let ctor = |row| Value::Ctor(*id, i as u32, row);
                                all.extend(rows.into_iter().map(ctor));
                                all
                            });
                        }
                    } else {
                        all = None;
                    }
                    self.depth -= 1;
                    all.filter(|all| all.len() <= MAX_VALUES)
                }
                TypeDefKind::Struct(fields) => {
                    let rows = product(self, fields.iter().map(|f| f.ty).collect())?;
                    Some(rows.into_iter().map(|row| Value::Struct(*id, row)).collect())
                }
                TypeDefKind::Abstract => None,
            },
            _ => None,
        }
    }

    /// The integer constant `id` is.
    pub(crate) fn int(&mut self, id: ConstId) -> Option<i64> {
        match self.constant(id).single() {
            Some(Value::Int(n)) => Some(*n),
            _ => None,
        }
    }

    fn elements(&mut self, domain: &Domain, env: &mut Env) -> Elements {
        let set = match domain {
            Domain::Type(ty) => {
                let items = self.values(*ty).map(|vs| vs.into_iter().map(|v| (v, true)).collect());
                if items.is_none() {
                    self.charge(&SlotSet::default());
                }
                return Elements { items, deps: SlotSet::default() };
            }
            Domain::Set(set) | Domain::Seq(set) => {
                let av = self.expr(set, env);
                self.flat(&av)
            }
        };
        let items = match &set.shape {
            Shape::Vals(vals @ Some(sets)) if self.copy(weight(vals)) => {
                let mut counts: BTreeMap<Val, usize> = BTreeMap::new();
                for s in sets.iter() {
                    if let Value::Set(items) | Value::Seq(items) = &s.0 {
                        for v in items {
                            *counts.entry(Val(v.clone())).or_default() += 1;
                        }
                    }
                }
                let sure = |n| n == sets.len();
                Some(counts.into_iter().map(|(v, n)| (v.0, sure(n))).collect())
            }
            _ => None,
        };
        Elements { items, deps: set.deps }
    }

    /// Runs `f` for each combination of the binders' elements, or once for all those of a set not
    /// known here. Returns the slots the domains depend on.
    fn combinations(
        &mut self,
        binders: &[(LocalId, Domain)],
        env: &mut Env,
        combo: Combo,
        f: &mut dyn FnMut(&mut Self, &mut Env, Combo),
    ) -> SlotSet {
        let Some(((local, domain), rest)) = binders.split_first() else {
            f(self, env, combo);
            return SlotSet::default();
        };
        let Elements { items, mut deps } = self.elements(domain, env);
        match items {
            Some(items) => {
                for (v, always) in items {
                    if !self.burn(1) {
                        break;
                    }
                    env[local.index()] = Some(Av::known(v));
                    let combo = Combo { sure: combo.sure && always, ..combo };
                    deps.union(&self.combinations(rest, env, combo, f));
                }
            }
            None => {
                env[local.index()] = Some(Av::any(deps.clone()));
                let combo = Combo { sure: false, one: false };
                deps.union(&self.combinations(rest, env, combo, f));
            }
        }
        deps
    }

    // Expressions.

    fn constant(&mut self, id: ConstId) -> Av {
        if let Some(av) = self.consts.get(&id) {
            return av.clone();
        }
        let p = self.p;
        let c = &p.consts[id.index()];
        // The engine evaluates constants before it searches: an error in one is no action's.
        let outer = std::mem::take(&mut self.fx);
        let av = match &c.value {
            Some(value) => {
                let av = self.expr(value, &mut vec![None; c.locals.len()]);
                self.flat(&av)
            }
            None => Av::any(SlotSet::default()),
        };
        let av = if self.fx.faults == 0 { av } else { Av::any(SlotSet::default()) };
        self.fx = outer;
        self.consts.insert(id, av.clone());
        av
    }

    /// `f(args)`.
    pub(crate) fn call(&mut self, f: FnId, args: Vec<Av>) -> Av {
        let p = self.p;
        let f = &p.fns[f.index()];
        if f.recursive {
            // Its answer, or its never having one, is a function of its arguments.
            return self.unknown(&args.iter().collect::<Vec<_>>());
        }
        let mut env: Env = args.into_iter().map(Some).collect();
        env.resize(f.locals.len(), None);
        self.expr(&f.body, &mut env)
    }

    pub(crate) fn expr(&mut self, e: &Expr, env: &mut Env) -> Av {
        if self.depth >= MAX_DEPTH {
            self.fuel = 0;
        }
        if !self.burn(1) {
            return Av::any(SlotSet::default());
        }
        self.depth += 1;
        let av = self.expr_inner(e, env);
        self.depth -= 1;
        av
    }

    fn exprs(&mut self, es: &[Expr], env: &mut Env) -> Vec<Av> {
        es.iter().map(|e| self.expr(e, env)).collect()
    }

    fn expr_inner(&mut self, e: &Expr, env: &mut Env) -> Av {
        let known = Av::known;
        match &e.kind {
            ExprKind::Bool(b) => known(Value::Bool(*b)),
            ExprKind::Int(n) => known(Value::Int(*n)),
            ExprKind::Atom(ty, i) => known(Value::Atom(*ty, *i)),
            // Some constant, whose value the analysis doesn't follow.
            ExprKind::BitVec(_)
            | ExprKind::Float(_)
            | ExprKind::Rational(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_) => Av::any(SlotSet::default()),
            ExprKind::Const(id) => self.constant(*id),
            ExprKind::Local(l) => match env.get(l.index()) {
                Some(Some(av)) => av.clone(),
                // Unbound: not a program the front end makes.
                _ => {
                    self.fuel = 0;
                    Av::any(SlotSet::default())
                }
            },
            ExprKind::Field(a, i) | ExprKind::Component(a, i) => {
                let a = self.expr(a, env);
                self.part(&a, *i)
            }
            ExprKind::Index(a, k) => {
                let map = matches!(self.p.ty(a.ty), Type::Map(..));
                let (a, k) = (self.expr(a, env), self.expr(k, env));
                if map { self.get(&a, &k) } else { self.element(&[a, k]) }
            }
            ExprKind::Unary(op, a) => {
                let a = self.expr(a, env);
                let total = if *op == UnOp::Not { Self::either() } else { None };
                self.lift(&[a], total, |_| 1, |v| value::unary(*op, v[0]))
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or | BinOp::Implies), a, b) => {
                self.lazy(*op, a, b, env)
            }
            ExprKind::Binary(op, a, b) => {
                let args = [self.expr(a, env), self.expr(b, env)];
                let total = match op {
                    BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::In
                    | BinOp::Subset => Self::either(),
                    _ => None,
                };
                self.lift(
                    &args,
                    total,
                    |v| value::binary_cost(*op, v[0], v[1]),
                    |v| value::binary(*op, v[0], v[1]),
                )
            }
            ExprKind::Builtin(b, args) => {
                let map = args.first().is_some_and(|a| matches!(self.p.ty(a.ty), Type::Map(..)));
                let args = self.exprs(args, env);
                let mut lift = |args: &[Av], total| {
                    self.lift(
                        args,
                        total,
                        |v| value::builtin_cost(*b, v),
                        |v| value::builtin(*b, v),
                    )
                };
                match (b, args.as_slice()) {
                    (Builtin::HasKey, [m, k]) => self.has_key(m, k),
                    (Builtin::Keys, [m]) => self.key_set(m),
                    (Builtin::Remove, [m, k]) => self.put(m, k, None),
                    (Builtin::Len, [m]) if map => {
                        let keys = self.key_set(m);
                        self.lift(&[keys], Some(None), |_| 1, |v| value::builtin(*b, v))
                    }
                    (Builtin::Len, _) => lift(&args, Some(None)),
                    _ => lift(&args, None),
                }
            }
            ExprKind::Call(f, args) => {
                let args = self.exprs(args, env);
                self.call(*f, args)
            }
            ExprKind::Enabled(_, args) => {
                let args = self.exprs(args, env);
                let mut deps = SlotSet::default();
                args.iter().for_each(|a| deps.union(&a.all_deps()));
                self.charge(&deps);
                Av::bools(true, true, deps)
            }
            ExprKind::If { cond, then, otherwise } => {
                let cond = self.expr(cond, env);
                let before = self.fx.faults;
                let av = match cond.truth() {
                    (true, false) => self.expr(then, env),
                    (false, true) => self.expr(otherwise, env),
                    (false, false) => return Av::never(),
                    (true, true) => {
                        let (a, b) = (self.expr(then, env), self.expr(otherwise, env));
                        self.join(a, b, &cond.deps)
                    }
                };
                self.guard(before, &cond.deps);
                av
            }
            ExprKind::Match { scrutinee, arms } => {
                let v = self.expr(scrutinee, env);
                let taken = self.taken(&v, arms.iter().map(|(p, _)| p));
                let deps = if taken.len() > 1 { v.all_deps() } else { SlotSet::default() };
                let before = self.fx.faults;
                let mut out: Option<Av> = None;
                for Taken { arm, binds } in taken {
                    binds.into_iter().for_each(|(l, av)| env[l.index()] = Some(av));
                    let av = self.expr(&arms[arm].1, env);
                    out = Some(match out {
                        Some(out) => self.join(out, av, &deps),
                        None => av,
                    });
                }
                self.guard(before, &deps);
                out.unwrap_or(Av::never())
            }
            ExprKind::Let { local, value, body } => {
                let v = self.expr(value, env);
                if v.is_never() {
                    return Av::never();
                }
                env[local.index()] = Some(v);
                self.expr(body, env)
            }
            ExprKind::Struct(id, fields) if *id == self.p.state => {
                let fields = self.exprs(fields, env);
                Av { shape: Shape::State(Rc::new(fields)), deps: SlotSet::default(), copy: None }
            }
            ExprKind::Struct(id, xs) => self.build(xs, env, |v| Value::Struct(*id, v)),
            ExprKind::Ctor(id, i, xs) => self.build(xs, env, |v| Value::Ctor(*id, *i, v)),
            ExprKind::Tuple(xs) => self.build(xs, env, Value::Tuple),
            ExprKind::Seq(xs) => self.build(xs, env, Value::Seq),
            ExprKind::Set(xs) => self.build(xs, env, value::set),
            ExprKind::Map(pairs) => {
                let mut cells = BTreeMap::new();
                let mut all = Vec::new();
                let mut plain = true;
                for (k, v) in pairs {
                    let (k, v) = (self.expr(k, env), self.expr(v, env));
                    let (k, v) = (self.flat(&k), self.flat(&v));
                    if !self.copy(k.single().map_or(0, value::size)) {
                        all.extend([k, v]);
                        return self.unknown(&all.iter().collect::<Vec<_>>());
                    }
                    let new = k
                        .single()
                        .map(|k| cells.insert(Val(k.clone()), Cell::present(v.clone())).is_none());
                    plain &= new == Some(true);
                    all.extend([k, v]);
                }
                match () {
                    () if all.iter().any(Av::is_never) => Av::never(),
                    () if plain => Self::map_of(cells),
                    // A key may be there twice, which is an error.
                    () => self.unknown(&all.iter().collect::<Vec<_>>()),
                }
            }
            ExprKind::Update { base, updates } => {
                let ty = base.ty;
                let mut out = self.expr(base, env);
                for (path, new) in updates {
                    let mut at = Vec::with_capacity(path.len());
                    for step in path {
                        at.push(match step {
                            PathStep::Field(i) | PathStep::Component(i) => At::Part(*i),
                            PathStep::Index(k) => At::Key(self.expr(k, env)),
                        });
                    }
                    let new = self.expr(new, env);
                    out = self.replace(out, ty, &at, new);
                }
                out
            }
            ExprKind::Quant { exists, binders, body } => {
                // One element can force the answer: a hit is true for `any`, and false for `all`.
                let (mut may, mut forced) = (false, false);
                let mut deps = SlotSet::default();
                let before = self.fx.faults;
                let domains = self.combinations(binders, env, Combo::ALL, &mut |me, env, combo| {
                    let b = me.expr(body, env);
                    let (t, f) = b.truth();
                    let (hit, miss) = if *exists { (t, f) } else { (f, t) };
                    may |= hit;
                    forced |= combo.sure && hit && !miss;
                    deps.union(&b.deps);
                });
                deps.union(&domains);
                // An element decides whether the ones after it are looked at at all.
                self.guard(before, &deps);
                let (t, f) = if *exists { (may, !forced) } else { (!forced, may) };
                Av::bools(t, f, deps)
            }
            ExprKind::Choose { local, domain, body } => {
                let before = self.fx.faults;
                let Elements { items, mut deps } = self.elements(domain, env);
                let mut picked = BTreeSet::new();
                let mut found = false;
                for (v, sure) in items.iter().flatten() {
                    if !self.burn(1) || !self.copy(2 * value::size(v)) {
                        break;
                    }
                    env[local.index()] = Some(Av::known(v.clone()));
                    let b = self.expr(body, env);
                    let (t, f) = b.truth();
                    deps.union(&b.deps);
                    if t && !found {
                        picked.insert(Val(v.clone()));
                    }
                    found |= *sure && t && !f;
                }
                if items.is_none() {
                    env[local.index()] = Some(Av::any(deps.clone()));
                    deps.union(&self.expr(body, env).deps);
                }
                if !found {
                    self.charge(&deps);
                }
                self.guard(before, &deps);
                Av::new(items.is_some().then(|| Rc::new(picked)), deps)
            }
            ExprKind::SetOf { binders, filter, value } => {
                let before = self.fx.faults;
                let mut deps = SlotSet::default();
                let mut sets: Option<BTreeSet<Val>> =
                    Some(BTreeSet::from([Val(Value::Set(Vec::new()))]));
                let domains = self.combinations(binders, env, Combo::ALL, &mut |me, env, combo| {
                    let (t, f) = match filter {
                        Some(filter) => {
                            let av = me.expr(filter, env);
                            deps.union(&av.deps);
                            av.truth()
                        }
                        None => (true, false),
                    };
                    if !t {
                        return;
                    }
                    let v = me.expr(value, env);
                    let v = me.flat(&v);
                    deps.union(&v.deps);
                    let (Shape::Vals(Some(vals)), true) = (&v.shape, combo.one) else {
                        sets = None;
                        return;
                    };
                    let Some(old) = &sets else { return };
                    let maybe = f || !combo.sure;
                    let n = old.len() * (vals.len() + usize::from(maybe));
                    // Each old set, for each value added and once as it is.
                    let copied = value::total(old.iter().map(|s| &s.0))
                        .saturating_mul(1 + vals.len() as u64)
                        + weight(&Some(vals.clone())).saturating_mul(old.len() as u64);
                    if n > 4 * MAX_VALUES || !me.burn(n as u64) || !me.copy(copied) {
                        sets = None;
                        return;
                    }
                    let mut next = if maybe { old.clone() } else { BTreeSet::new() };
                    for s in old {
                        let Value::Set(items) = &s.0 else { continue };
                        for v in vals.iter() {
                            next.insert(Val(value::set(
                                items.iter().chain([&v.0]).cloned().collect(),
                            )));
                        }
                    }
                    sets = (next.len() <= MAX_VALUES).then_some(next);
                });
                deps.union(&domains);
                self.guard(before, &deps);
                if sets.is_none() {
                    // It may be too large, too.
                    self.charge(&deps);
                    return Av::any(deps);
                }
                Av::new(sets.map(Rc::new), deps)
            }
            ExprKind::MapOf { local, domain, value } => {
                let before = self.fx.faults;
                let Elements { items, mut deps } = self.elements(domain, env);
                let Some(items) = items else {
                    env[local.index()] = Some(Av::any(deps.clone()));
                    let v = self.expr(value, env);
                    deps.union(&v.all_deps());
                    self.charge(&deps);
                    return Av::any(deps);
                };
                let mut cells = BTreeMap::new();
                for (k, sure) in items {
                    if !self.burn(1) || !self.copy(value::size(&k)) {
                        break;
                    }
                    env[local.index()] = Some(Av::known(k.clone()));
                    let v = self.expr(value, env);
                    let mut cell = Cell::present(self.flat(&v));
                    if !sure {
                        cell = self.join_cells(cell, Cell::absent(), &deps);
                    }
                    cells.insert(Val(k), cell);
                }
                self.guard(before, &deps);
                Self::map_of(cells)
            }
            ExprKind::SeqOf { binders, filter, value } => {
                let mut deps = SlotSet::default();
                for (l, d) in binders {
                    let dom = self.elements(d, env);
                    deps.union(&dom.deps);
                    env[l.index()] = Some(Av::any(dom.deps));
                }
                if let Some(f) = filter {
                    let av = self.expr(f, env);
                    deps.union(&av.all_deps());
                }
                let av = self.expr(value, env);
                deps.union(&av.all_deps());
                self.charge(&deps);
                Av::any(deps)
            }
            ExprKind::SumOf { binders, value } => {
                let mut deps = SlotSet::default();
                for (l, d) in binders {
                    let dom = self.elements(d, env);
                    deps.union(&dom.deps);
                    env[l.index()] = Some(Av::any(dom.deps));
                }
                let av = self.expr(value, env);
                deps.union(&av.all_deps());
                self.charge(&deps);
                Av::any(deps)
            }
        }
    }

    fn build(&mut self, xs: &[Expr], env: &mut Env, f: impl Fn(Vec<Value>) -> Value) -> Av {
        let args = self.exprs(xs, env);
        // Making a value can't fail: `Some(None)` is any value.
        self.lift(&args, Some(None), copies_all, |v| {
            Res::Ok(f(v.iter().map(|v| (*v).clone()).collect()))
        })
    }

    /// The operators that may not evaluate their right side.
    fn lazy(&mut self, op: BinOp, a: &Expr, b: &Expr, env: &mut Env) -> Av {
        let a = self.expr(a, env);
        if a.is_never() {
            return a;
        }
        let (t, f) = a.truth();
        // `go`: `b` is the answer. `stop`: it is `short` without it.
        let (go, stop, short) = match op {
            BinOp::And => (t, f, false),
            BinOp::Or => (f, t, true),
            _ => (t, f, true),
        };
        let mut out = (stop && short, stop && !short);
        let mut deps = a.deps.clone();
        if go {
            let before = self.fx.faults;
            let b = self.expr(b, env);
            self.guard(before, &a.deps);
            let (t, f) = b.truth();
            out = (out.0 || t, out.1 || f);
            deps.union(&b.deps);
        }
        Av::bools(out.0, out.1, deps)
    }

    // Patterns.

    /// The arms `v` may take, in order. Matching no arm is an error.
    pub(crate) fn taken<'a>(
        &mut self,
        v: &Av,
        patterns: impl Iterator<Item = &'a Pattern>,
    ) -> Vec<Taken> {
        let mut out = Vec::new();
        let mut v = v.clone();
        for (arm, pattern) in patterns.enumerate() {
            if v.is_never() {
                return out;
            }
            let mut binds = Vec::new();
            let (may, must) = self.matches(pattern, &v, &mut binds);
            if may {
                out.push(Taken { arm, binds });
            }
            if must {
                return out;
            }
            // Only what this arm leaves can reach the next.
            if let Shape::Vals(Some(vals)) = &v.shape {
                // What the pattern binds, and what is left.
                if !self.copy(2 * weight(&Some(vals.clone()))) {
                    return out;
                }
                let left = |x: &&Val| !value::matches(pattern, &x.0, &mut Vec::new());
                let left: BTreeSet<Val> = vals.iter().filter(left).cloned().collect();
                v.shape = Shape::Vals(Some(Rc::new(left)));
            }
        }
        if !v.is_never() {
            self.charge(&v.all_deps());
        }
        out
    }

    /// Whether `v` may match `pattern`, and whether it must.
    fn matches(
        &mut self,
        pattern: &Pattern,
        v: &Av,
        binds: &mut Vec<(LocalId, Av)>,
    ) -> (bool, bool) {
        match (pattern, &v.shape) {
            (Pattern::Wild, _) => return (true, true),
            (Pattern::Bind(l), _) => {
                binds.push((*l, v.clone()));
                return (true, true);
            }
            (Pattern::Struct(_, ps), Shape::State(fields)) => {
                let fields = fields.clone();
                let mut all = (true, true);
                for (p, f) in ps.iter().zip(fields.iter()) {
                    let (may, must) = self.matches(p, f, binds);
                    all = (all.0 && may, all.1 && must);
                }
                return all;
            }
            _ => {}
        }
        let v = self.flat(v);
        let Shape::Vals(Some(vals)) = &v.shape else {
            bind_any(pattern, &v.deps, binds);
            return (true, irrefutable(pattern));
        };
        if !self.copy(weight(&Some(vals.clone()))) {
            bind_any(pattern, &v.deps, binds);
            return (true, irrefutable(pattern));
        }
        let mut found: BTreeMap<LocalId, BTreeSet<Val>> = BTreeMap::new();
        let mut matched = 0;
        for x in vals.iter() {
            let mut bound = Vec::new();
            if value::matches(pattern, &x.0, &mut bound) {
                matched += 1;
                bound.into_iter().for_each(|(l, v)| {
                    found.entry(l).or_default().insert(Val(v));
                });
            }
        }
        let bind = |(l, vals)| (l, Av::new(Some(Rc::new(vals)), v.deps.clone()));
        binds.extend(found.into_iter().map(bind));
        (matched > 0, matched == vals.len())
    }

    // Steps.

    /// Runs a step without binds, following every choice.
    pub(crate) fn step(&mut self, s: &Step, env: &mut Env) {
        if self.depth >= MAX_DEPTH {
            self.fuel = 0;
        }
        if !self.burn(1) {
            return;
        }
        self.depth += 1;
        self.step_inner(s, env);
        self.depth -= 1;
    }

    fn step_inner(&mut self, s: &Step, env: &mut Env) {
        match s {
            Step::Stop => {}
            Step::Yield(e) => {
                let av = self.expr(e, env);
                self.emit(&av);
            }
            Step::Let { local, value, then } => {
                let v = self.expr(value, env);
                if !v.is_never() {
                    env[local.index()] = Some(v);
                    self.step(then, env);
                }
            }
            Step::If { cond, then, otherwise } => {
                let cond = self.expr(cond, env);
                let (t, f) = cond.truth();
                // Settled if there is only one way to go.
                self.fx.reads.union(&cond.deps);
                if t {
                    self.step(then, env);
                }
                if f {
                    self.step(otherwise, env);
                }
            }
            Step::Match { scrutinee, arms } => {
                let v = self.expr(scrutinee, env);
                let taken = self.taken(&v, arms.iter().map(|(p, _)| p));
                if taken.len() > 1 {
                    self.fx.reads.union(&v.all_deps());
                }
                for Taken { arm, binds } in taken {
                    binds.into_iter().for_each(|(l, av)| env[l.index()] = Some(av));
                    self.step(&arms[arm].1, env);
                }
            }
            Step::Any(arms) => arms.iter().for_each(|arm| self.step(arm, env)),
            Step::OneOf { local, domain, then } => {
                self.each(*local, domain, env, &mut |me, env| me.step(then, env));
            }
            Step::Random { local, domain, outcome } => {
                self.each(*local, domain, env, &mut |me, env| {
                    let av = me.expr(outcome, env);
                    me.emit(&av);
                });
            }
            // The unroller inlines every bind before anything runs.
            Step::Bind { .. } => self.fuel = 0,
        }
    }

    fn each(
        &mut self,
        local: LocalId,
        domain: &Domain,
        env: &mut Env,
        f: &mut dyn FnMut(&mut Self, &mut Env),
    ) {
        let Elements { items, deps } = self.elements(domain, env);
        self.fx.reads.union(&deps);
        match items {
            Some(items) => {
                for (v, _) in items {
                    env[local.index()] = Some(Av::known(v));
                    f(self, env);
                }
            }
            None => {
                env[local.index()] = Some(Av::any(deps));
                f(self, env);
            }
        }
    }

    /// Yields the state `av`.
    fn emit(&mut self, av: &Av) {
        if av.is_never() {
            return;
        }
        self.fx.emits += 1;
        let fields = self.fields(av);
        for (i, field) in fields.iter().enumerate() {
            self.assign(i, field);
        }
    }

    /// Field `i` of the successor is `av`. A slot is unwritten only if it keeps its value and
    /// whether it has one.
    fn assign(&mut self, i: usize, av: &Av) {
        let slots = self.slots;
        let f = &slots.fields[i];
        let Some(keys) = &f.keys else {
            if av.copy != Some(f.first) {
                let av = self.flat(av);
                let vals = match &av.shape {
                    Shape::Vals(v) => v.clone(),
                    _ => None,
                };
                self.give(f.first, Bound { absent: false, vals }, false, &av.deps);
            }
            return;
        };
        let cells = self.cells(av);
        let inside = |cells: &BTreeMap<Val, Cell>| {
            cells.iter().all(|(k, c)| c.is_absent() || keys.binary_search(k).is_ok())
        };
        let Some(cells) = cells.filter(|cells| inside(cells)) else {
            // A key without a slot: the field is kept whole, so all of it is read and written.
            self.fx.overflow = true;
            self.fx.reads.union(&av.all_deps());
            for slot in f.first..f.first + keys.len() {
                self.give(slot, Bound::any(true), true, &SlotSet::of(slot));
            }
            return;
        };
        for (j, k) in keys.iter().enumerate() {
            let slot = f.first + j;
            let absent = Cell::absent();
            let cell = cells.get(k).unwrap_or(&absent);
            let kept =
                cell.av.copy == Some(slot) || cell.is_absent() && self.bounds[slot].is_absent();
            if !kept {
                let bound = Bound { absent: cell.absent, vals: cell.vals() };
                self.give(slot, bound, true, &cell.av.deps);
            }
        }
    }

    fn give(&mut self, slot: usize, bound: Bound, keyed: bool, deps: &SlotSet) {
        self.fx.writes.insert(slot);
        self.fx.reads.union(deps);
        let old = self.fx.given.get(&slot).map_or(0, |old| weight(&old.vals));
        if self.copy(old + weight(&bound.vals)) {
            self.fx.given.entry(slot).or_insert_with(Bound::empty).join(&bound, keyed);
        }
    }
}

/// The cost of an operation that copies each of its arguments once.
fn copies_all(args: &[&Value]) -> u64 {
    1 + value::total(args.iter().copied())
}

/// Whether every value matches `pattern`.
fn irrefutable(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Wild | Pattern::Bind(_) => true,
        Pattern::Struct(_, ps) | Pattern::Tuple(ps) => ps.iter().all(irrefutable),
        Pattern::Or(ps) => ps.iter().any(irrefutable),
        _ => false,
    }
}

/// Binds every local of `pattern` to a value that may be anything.
fn bind_any(pattern: &Pattern, deps: &SlotSet, binds: &mut Vec<(LocalId, Av)>) {
    match pattern {
        Pattern::Bind(l) => binds.push((*l, Av::any(deps.clone()))),
        Pattern::Ctor(_, _, ps) | Pattern::Struct(_, ps) | Pattern::Tuple(ps) | Pattern::Or(ps) => {
            ps.iter().for_each(|p| bind_any(p, deps, binds))
        }
        _ => {}
    }
}
