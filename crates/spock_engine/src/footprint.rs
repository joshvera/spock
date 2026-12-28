//! Per-slot read and write footprints of action instances (RFD0028).
//!
//! [`analyze`] unrolls `next` into **instances**, one for each path through its choices with the
//! binders fixed, and finds which slots of the state (RFD0004) each may read and may write.
//! [`sleep_plan`] says which of them are independent, and which may sleep in a breadth-first search.
//! In a long search, the compiler gives each instance a gate by that plan, and `search/sleep.rs`
//! picks the masks.
//!
//! Two instances are independent if neither writes a slot the other reads or writes. That has to
//! hold only in reachable states, so footprints may use a proven bound on what each slot holds:
//! the least fixed point of `init` and every instance, with each slot taken on its own. The
//! product of the bounds contains the initial states and is closed under `next`, so it contains
//! every reachable state. The bounds are found with the full footprints, and only then used to drop
//! a read or a write: a bound can't justify the omission it came from.
//!
//! Whatever the analysis can't follow makes a footprint larger, or [`Decline`]s the model.

mod eval;
mod unroll;
mod value;

#[cfg(test)]
pub(crate) mod tests;

use std::fmt;

use spock_ir::{ConstId, Local, Program, Step, Ty, Type, Value};

use crate::{
    footprint::{
        eval::{Bound, Env, Interp, weight},
        unroll::{Inlined, emissions, inline, unroll},
        value::Val,
    },
    layout::{Key, KeyType},
};

/// The most instances a model may have: a state's sleep set is a `u64`.
pub const MAX_INSTANCES: usize = 64;

/// How much each part of the analysis may do before it gives up.
const FUEL: u64 = 400_000;

/// A set of the state's slots, of any size.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotSet(Vec<u64>);

impl SlotSet {
    pub(crate) fn of(slot: usize) -> SlotSet {
        let mut set = SlotSet::default();
        set.insert(slot);
        set
    }

    pub(crate) fn insert(&mut self, slot: usize) {
        if self.0.len() <= slot / 64 {
            self.0.resize(slot / 64 + 1, 0);
        }
        self.0[slot / 64] |= 1 << (slot % 64);
    }

    pub(crate) fn union(&mut self, other: &SlotSet) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a |= b);
    }

    pub fn is_empty(&self) -> bool {
        // No slot is ever taken out, so the last word is never zero.
        self.0.is_empty()
    }

    pub fn contains(&self, slot: usize) -> bool {
        self.0.get(slot / 64).is_some_and(|w| w >> (slot % 64) & 1 == 1)
    }

    pub fn intersects(&self, other: &SlotSet) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }

    /// The slots, in order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.0.len() * 64).filter(|slot| self.contains(*slot))
    }
}

/// Where a field of the state lives, as `layout::Layout` has it: one slot, or one for each key.
#[derive(Debug)]
pub(crate) struct FieldSlots {
    pub first: usize,
    /// The keys, in order: key `i` has slot `first + i`.
    pub keys: Option<Vec<Val>>,
}

#[derive(Debug, Default)]
pub(crate) struct Slots {
    pub fields: Vec<FieldSlots>,
    pub len: usize,
}

impl Slots {
    fn new(p: &Program) -> Result<Slots, Decline> {
        let none = Slots::default();
        let mut consts = Interp::new(p, &none, Vec::new(), FUEL);
        let mut slots = Slots::default();
        for field in p.state_fields() {
            let keys = match p.ty(field.ty) {
                Type::Map(k, _) => key_values(p, &mut consts, *k)?,
                _ => None,
            };
            let first = slots.len;
            slots.len += keys.as_ref().map_or(1, Vec::len);
            slots.fields.push(FieldSlots { first, keys });
        }
        Ok(slots)
    }

    /// Whether `slot` is a key's, and so may be absent.
    fn keyed(&self, slot: usize) -> bool {
        self.fields.iter().rfind(|f| f.first <= slot).is_some_and(|f| f.keys.is_some())
    }

    fn any(&self) -> Vec<Bound> {
        (0..self.len).map(|slot| Bound::any(self.keyed(slot))).collect()
    }
}

/// The keys that have a slot each in a map from `ty`, if they do in the engine.
fn key_values(p: &Program, consts: &mut Interp<'_>, ty: Ty) -> Result<Option<Vec<Val>>, Decline> {
    let int = &mut |c: ConstId| consts.int(c).ok_or(Decline::UnknownLayout);
    let mut atom = |key| match key {
        Key::Int(n) => Value::Int(n),
        Key::Bool(b) => Value::Bool(b),
        Key::Atom(ty, i) => Value::Atom(ty, i),
        Key::Ctor(ty, i) => Value::Ctor(ty, i, Vec::new()),
    };
    let key = KeyType::of(p, ty, int)?;
    Ok(key.map(|k| k.values(&mut atom, &mut Value::Tuple).into_iter().map(Val).collect()))
}

/// Why a model has no footprints, or no sleep sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decline {
    /// Step properties are checked on every step, and a skipped step isn't seen.
    StepProperties,
    /// They can exclude a step from one state and allow it from another.
    StepConstraints,
    /// Temporal properties and fairness need every edge of the graph.
    Liveness,
    /// Renaming a state's atoms changes which instances a mask names.
    Symmetry,
    /// The state stored may differ from the one a mask is for.
    View,
    /// Every weighted edge is needed.
    Probability,
    /// More than [`MAX_INSTANCES`], or a choice too large to list.
    TooManyInstances,
    /// A choice depends on the state, so one gate might guard several raw emissions.
    MultipleEmissions,
    /// A map's key type depends on a constant the analysis can't evaluate, so it can't tell which
    /// slots the engine gives the state.
    UnknownLayout,
    /// Work before a choice with nothing in it may fail, and unrolling would lose the error.
    FalliblePrefix,
    /// The analysis gave up: the model is too large, or its code nests too deeply.
    TooComplex,
    /// No instance that may sleep is independent of a later one, so nothing would be skipped.
    NoIndependentPair,
}

impl fmt::Display for Decline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Decline::StepProperties => "it has step properties",
            Decline::StepConstraints => "it has step constraints",
            Decline::Liveness => "it has temporal properties or fairness",
            Decline::Symmetry => "it has symmetry",
            Decline::View => "it has a view",
            Decline::Probability => "it has probabilistic choices",
            Decline::TooManyInstances => "it has too many action instances",
            Decline::MultipleEmissions => "an instance may yield more than once",
            Decline::UnknownLayout => {
                "its key types depend on a constant the analysis can't evaluate"
            }
            Decline::FalliblePrefix => "work before an empty choice may fail",
            Decline::TooComplex => "it is too complex to analyze",
            Decline::NoIndependentPair => "no instance that may sleep is independent of another",
        })
    }
}

/// Whether footprints may use a proven bound on what each slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueBounds {
    /// Any slot may hold anything, or nothing if it is a key's.
    Unbounded,
    /// What the fixed point over `init` and `next` allows.
    FixedPoint,
}

/// One path through the choices of `next`, and what it may touch.
#[derive(Clone, Debug)]
pub struct Instance {
    /// The calls and binders it fixes, as `State::pick(seat = 2, fork = 3)`.
    pub name: String,
    /// Its body, over [`Footprints::locals`], with `self` as local 0. It yields at most once.
    pub step: Step,
    /// The slots that may decide whether it is enabled, what it writes, or whether it fails.
    pub reads: SlotSet,
    /// The slots it may change, in their value or in whether they have one.
    pub writes: SlotSet,
    /// Whether it may give a map field a key that has no slot.
    pub overflow: bool,
}

impl Instance {
    /// Whether the two may not commute.
    pub fn depends_on(&self, other: &Instance) -> bool {
        self.writes.intersects(&other.writes)
            || self.writes.intersects(&other.reads)
            || self.reads.intersects(&other.writes)
    }
}

/// The instances of a model's `next`, in the order it takes them.
#[derive(Debug)]
pub struct Footprints {
    pub instances: Vec<Instance>,
    /// The locals of every instance's body.
    pub locals: Vec<Local>,
    /// The slots the state constraints may read.
    pub constraint_reads: SlotSet,
    slots: Slots,
    bounds: Vec<Bound>,
}

impl Footprints {
    /// How many slots a state has.
    pub fn slots(&self) -> usize {
        self.slots.len
    }

    /// The slot of field `field`, or of its key `key`.
    pub fn slot(&self, field: usize, key: Option<&Value>) -> Option<usize> {
        let f = self.slots.fields.get(field)?;
        match (&f.keys, key) {
            (None, None) => Some(f.first),
            (Some(keys), Some(key)) => Some(f.first + keys.iter().position(|k| k.0 == *key)?),
            _ => None,
        }
    }

    /// Whether `slot` may be absent, and the values it may have, or none if it may have any.
    pub fn bound(&self, slot: usize) -> Option<(bool, Option<Vec<Value>>)> {
        let b = self.bounds.get(slot)?;
        Some((b.absent, b.vals.as_ref().map(|v| v.iter().map(|v| v.0.clone()).collect())))
    }

    /// The slots' names: `owner[2]`.
    fn show(&self, p: &Program, set: &SlotSet) -> String {
        let name = |slot: usize| {
            let at = self.slots.fields.iter().rposition(|f| f.first <= slot)?;
            let (f, name) = (&self.slots.fields[at], &p.state_fields().get(at)?.name);
            Some(match &f.keys {
                None => name.clone(),
                Some(keys) => format!("{name}[{}]", keys.get(slot - f.first)?.0.show(p)),
            })
        };
        set.iter().filter_map(name).collect::<Vec<_>>().join(", ")
    }

    /// The plan, for a person to read: each instance with what it reads and writes.
    pub fn dump(&self, p: &Program) -> String {
        let mut out = String::new();
        for (i, a) in self.instances.iter().enumerate() {
            let overflow = if a.overflow { " (may overflow a map)" } else { "" };
            out += &format!(
                "{i}: {}{overflow}\n  reads  {}\n  writes {}\n",
                a.name,
                self.show(p, &a.reads),
                self.show(p, &a.writes)
            );
        }
        if !self.constraint_reads.is_empty() {
            out += &format!("constraints read {}\n", self.show(p, &self.constraint_reads));
        }
        out
    }
}

/// Which instances may sleep, and across which others.
#[derive(Debug)]
pub struct SleepPlan {
    pub footprints: Footprints,
    /// `dep[a]` has bit `b` if `a` and `b` may be dependent, and bit `a`.
    pub dep: Box<[u64]>,
    /// The instances that can't change what a state constraint says.
    pub can_sleep: u64,
}

/// The footprint of every action instance of `p`.
pub fn analyze(p: &Program, mode: ValueBounds) -> Result<Footprints, Decline> {
    if p.probability_model().unwrap_or(true) {
        return Err(Decline::Probability);
    }
    let slots = Slots::new(p)?;
    let next = inline(p, p.model.next)?;
    let paths = unroll(&next, &mut Interp::new(p, &slots, slots.any(), FUEL))?;
    let locals = next.locals;

    let mut steps = Vec::new();
    // Paths that yield nothing. Unrolled they would vanish, with any error in them.
    let mut silent = Vec::new();
    for path in paths {
        match emissions(&path.step) {
            Some(0) => silent.push(path.step),
            Some(1) => steps.push(path),
            _ => return Err(Decline::MultipleEmissions),
        }
    }
    if steps.len() > MAX_INSTANCES {
        return Err(Decline::TooManyInstances);
    }

    let bounds = match mode {
        ValueBounds::Unbounded => None,
        ValueBounds::FixedPoint => {
            let init = inline(p, p.model.init)?;
            let steps: Vec<&Step> = steps.iter().map(|path| &path.step).collect();
            fixed_point(p, &slots, &init, &steps, locals.len())
        }
    };
    let bounds = bounds.unwrap_or_else(|| slots.any());

    // The bounds are final from here on.
    let mut interp = Interp::new(p, &slots, bounds, FUEL);
    let mut instances = Vec::with_capacity(steps.len());
    for path in steps {
        run(&mut interp, &path.step, locals.len());
        let fx = std::mem::take(&mut interp.fx);
        instances.push(Instance {
            name: path.names.join(" / "),
            step: path.step,
            reads: fx.reads,
            writes: fx.writes,
            overflow: fx.overflow,
        });
    }
    for step in &silent {
        run(&mut interp, step, locals.len());
        if interp.fx.faults > 0 {
            return Err(if interp.spent() { Decline::TooComplex } else { Decline::FalliblePrefix });
        }
    }
    let mut constraint_reads = SlotSet::default();
    for f in &p.model.constraints {
        interp.fx = Default::default();
        let this = interp.parent();
        let holds = interp.call(*f, vec![this]);
        constraint_reads.union(&interp.fx.reads);
        constraint_reads.union(&holds.all_deps());
    }
    if interp.spent() {
        return Err(Decline::TooComplex);
    }
    let bounds = interp.bounds;
    Ok(Footprints { instances, locals, constraint_reads, slots, bounds })
}

/// Runs an instance from any state the bounds allow, leaving what it did in `interp.fx`.
fn run(interp: &mut Interp<'_>, step: &Step, locals: usize) {
    interp.fx = Default::default();
    let mut env: Env = vec![None; locals];
    if let Some(this) = env.first_mut() {
        *this = Some(interp.parent());
    }
    interp.step(step, &mut env);
}

/// What each slot may hold in a reachable state, or none if that takes too long to find.
fn fixed_point(
    p: &Program,
    slots: &Slots,
    init: &Inlined,
    steps: &[&Step],
    locals: usize,
) -> Option<Vec<Bound>> {
    // `init` has no parent: no slot it leaves alone, and none it can copy.
    let mut interp = Interp::new(p, slots, vec![Bound::empty(); slots.len], FUEL);
    interp.step(&init.body, &mut vec![None; init.locals.len()]);
    loop {
        let mut grew = false;
        let mut join = |interp: &mut Interp<'_>| {
            for (slot, given) in std::mem::take(&mut interp.fx).given {
                if !interp.copy(weight(&interp.bounds[slot].vals) + weight(&given.vals)) {
                    return;
                }
                grew |= interp.bounds[slot].join(&given, slots.keyed(slot));
            }
        };
        join(&mut interp);
        for step in steps {
            run(&mut interp, step, locals);
            join(&mut interp);
        }
        if interp.spent() {
            return None;
        }
        if !grew {
            return Some(interp.bounds);
        }
    }
}

/// Which instances of `p` may sleep in a breadth-first search, if any may.
///
/// This decides what follows from the model. A search has conditions of its own: limits,
/// coverage, and ample sets (`por.rs`), which nobody has proved to work together with these.
pub fn sleep_plan(p: &Program, mode: ValueBounds) -> Result<SleepPlan, Decline> {
    let m = &p.model;
    let declines = [
        (!m.step_properties.is_empty(), Decline::StepProperties),
        (!m.step_constraints.is_empty(), Decline::StepConstraints),
        (p.probability_model().unwrap_or(true), Decline::Probability),
        (!m.properties.is_empty() || !m.fairness.is_empty(), Decline::Liveness),
        (!m.symmetry.is_empty(), Decline::Symmetry),
        (m.view.is_some(), Decline::View),
    ];
    if let Some((_, why)) = declines.into_iter().find(|(applies, _)| *applies) {
        return Err(why);
    }
    let footprints = analyze(p, mode)?;
    let all = &footprints.instances;
    let bits = |f: &dyn Fn(usize) -> bool| {
        (0..all.len()).filter(|i| f(*i)).fold(0u64, |bits, i| bits | 1 << i)
    };
    let dep: Box<[u64]> =
        (0..all.len()).map(|a| bits(&|b| a == b || all[a].depends_on(&all[b]))).collect();
    let can_sleep =
        bits(&|a| !all[a].overflow && !all[a].writes.intersects(&footprints.constraint_reads));
    // `a` first goes to sleep in the child of a later instance.
    let sleeps = |c: usize| can_sleep & !dep[c] & ((1 << c) - 1) != 0;
    if !(0..all.len()).any(sleeps) {
        return Err(Decline::NoIndependentPair);
    }
    Ok(SleepPlan { footprints, dep, can_sleep })
}
