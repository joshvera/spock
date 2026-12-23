//! Checks the analysis against the engine on the ports in `specs/`, state by state.
//!
//! The engine says what the unrolled `next` does. The interpreter, given one state, runs one
//! instance from it, and a plain search with it must count what the engine counts; then what each
//! instance did is held against its footprint.

use std::collections::{BTreeSet, HashSet};

use spock_ir::{Program, Step};

use super::*;
use crate::{
    Backend, Options, Outcome, check_on, compile::compile, footprint::eval::Shape, rt::Heap,
    store::Store,
};

/// A state, slot by slot, none where a key is absent.
type Concrete = Vec<Option<Val>>;

fn ports() -> Vec<(String, String, String)> {
    let dir = format!("{}/../../specs", env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "spock") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for line in source.lines() {
            if let Some(name) = line.strip_prefix("model ") {
                let name: String =
                    name.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                out.push((path.display().to_string(), source.clone(), name));
            }
        }
    }
    out.sort();
    out
}

/// Every port the analysis takes, with its program.
fn analyzed(mode: ValueBounds) -> Vec<(String, Program, Footprints)> {
    let mut out = Vec::new();
    for (path, source, model) in ports() {
        let Ok(mut p) = spock_types::load(&path, &source, Some(&model)) else { continue };
        // What a footprint is doesn't depend on these, and they need whole graphs.
        p.model.properties.clear();
        p.model.fairness.clear();
        // Models of one file often differ only in what they check.
        let same = |(_, q, _): &(String, Program, Footprints)| {
            (&q.files, &q.actions, &q.consts, &q.model.constraints)
                == (&p.files, &p.actions, &p.consts, &p.model.constraints)
        };
        if out.iter().any(same) {
            continue;
        }
        // A model without instances checks only its assumptions.
        if let Ok(f) = analyze(&p, mode)
            && !f.instances.is_empty()
        {
            let file = path.rsplit('/').next().unwrap();
            out.push((format!("{file}:{model}"), p, f));
        }
    }
    out
}

struct Machine<'p> {
    p: &'p Program,
    f: &'p Footprints,
    interp: Interp<'p>,
}

enum Ran {
    Disabled,
    Next(Concrete),
    /// An error, or something the interpreter doesn't follow.
    Unknown,
}

impl<'p> Machine<'p> {
    fn new(p: &'p Program, f: &'p Footprints) -> Machine<'p> {
        Machine { p, f, interp: Interp::new(p, &f.slots, Vec::new(), 0) }
    }

    /// The interpreter, at the one state `s`.
    fn at(&mut self, s: &Concrete) -> &mut Interp<'p> {
        let bound = |v: &Option<Val>| Bound {
            absent: v.is_none(),
            vals: Some(std::rc::Rc::new(v.iter().cloned().collect())),
        };
        self.interp.bounds = s.iter().map(bound).collect();
        self.interp.fuel = FUEL;
        self.interp.fx = Default::default();
        &mut self.interp
    }

    fn run(&mut self, s: &Concrete, step: &Step) -> Ran {
        let locals = self.f.locals.len();
        let i = self.at(s);
        run(i, step, locals);
        if i.spent() || i.fx.faults > 0 || i.fx.overflow || i.fx.emits > 1 {
            return Ran::Unknown;
        }
        if i.fx.emits == 0 {
            return Ran::Disabled;
        }
        let mut next = s.clone();
        for (slot, bound) in &i.fx.given {
            match one(bound) {
                Some(v) => next[*slot] = v,
                None => return Ran::Unknown,
            }
        }
        Ran::Next(next)
    }

    /// Whether the constraints keep `s`, if that is known.
    fn kept(&mut self, s: &Concrete) -> Option<bool> {
        let p = self.p;
        let i = self.at(s);
        for f in &p.model.constraints {
            let this = i.parent();
            let holds = i.call(*f, vec![this]);
            if i.fx.faults > 0 {
                return None;
            }
            match holds.single()? {
                Value::Bool(true) => {}
                _ => return Some(false),
            }
        }
        Some(true)
    }

    /// The initial states, if `init` yields one that is known.
    fn init(&self) -> Option<Concrete> {
        let init = inline(self.p, self.p.model.init).ok()?;
        if emissions(&init.body) != Some(1) {
            return None;
        }
        let mut i =
            Interp::new(self.p, &self.f.slots, vec![Bound::empty(); self.f.slots.len], FUEL);
        i.step(&init.body, &mut vec![None; init.locals.len()]);
        (0..self.f.slots.len).map(|slot| one(i.fx.given.get(&slot)?)).collect()
    }
}

/// The one thing a bound allows.
fn one(b: &Bound) -> Option<Option<Val>> {
    let vals = b.vals.as_ref()?;
    match (b.absent, vals.len()) {
        (true, 0) => Some(None),
        (false, 1) => Some(vals.first().cloned()),
        _ => None,
    }
}

/// A search, as far as it went: the states in the order found, each with the parent and index that
/// found it.
struct Search {
    order: Vec<Concrete>,
    marks: Vec<Option<(usize, usize)>>,
    generated: u64,
    /// The states expanded: all of them if the search finished.
    expanded: usize,
}

/// A breadth-first search that expands `limit` states, with the sleep sets of `plan` if there is
/// one: each state's mask comes from the arrival with the lowest mark. None if the interpreter
/// can't follow it.
fn search(m: &mut Machine<'_>, plan: Option<&SleepPlan>, limit: usize) -> Option<Search> {
    let init = m.init()?;
    m.kept(&init)?.then_some(())?;
    let mut seen = BTreeSet::from([init.clone()]);
    let mut out = Search { order: vec![init], marks: vec![None], generated: 1, expanded: 0 };
    let mut sleep = vec![0u64];
    while out.expanded < out.order.len().min(limit) {
        let at = out.expanded;
        let s = out.order[at].clone();
        let mut enabled = sleep[at];
        for (c, a) in m.f.instances.iter().enumerate() {
            if sleep[at] >> c & 1 == 1 {
                continue;
            }
            let t = match m.run(&s, &a.step) {
                Ran::Disabled => continue,
                Ran::Unknown => return None,
                Ran::Next(t) => t,
            };
            let below = (1u64 << c) - 1;
            let index = (enabled & below).count_ones() as usize;
            let mask = plan.map_or(0, |p| (sleep[at] | enabled & below) & p.can_sleep & !p.dep[c]);
            enabled |= 1 << c;
            if m.kept(&t)? && seen.insert(t.clone()) {
                out.order.push(t);
                out.marks.push(Some((at, index)));
                sleep.push(mask);
            }
        }
        out.generated += u64::from(enabled.count_ones());
        out.expanded += 1;
    }
    Some(out)
}

/// `p` with its instances, in order, for `next`.
fn unrolled(p: &Program, f: &Footprints) -> Program {
    let mut q = p.clone();
    let next = &mut q.actions[p.model.next.index()];
    next.body = Step::Any(f.instances.iter().map(|a| a.step.clone()).collect());
    next.locals = f.locals.clone();
    q
}

fn options(max_distinct: u64) -> Options {
    Options {
        workers: 1,
        progress: false,
        max_distinct: Some(max_distinct),
        por: false,
        ..Options::exact()
    }
}

#[test]
fn slots_are_the_engines() {
    for (name, p, f) in analyzed(ValueBounds::Unbounded) {
        let store = Store::new(12, 1);
        let mut heap = Heap::new(store.writer(0));
        let Ok(compiled) = compile(&p, &[], &[], &mut heap, Backend::Vm) else { continue };
        let layout = &compiled.code.layout;
        assert_eq!(layout.slots, f.slots.len, "{name}");
        for (i, field) in f.slots.fields.iter().enumerate() {
            assert_eq!(layout.fields[i].slot as usize, field.first, "{name}, field {i}");
            assert_eq!(layout.fields[i].keys.is_some(), field.keys.is_some(), "{name}, field {i}");
        }
    }
}

/// Marks hold a successor's index among its parent's, so the instances must yield what `next`
/// does, in its order. A limit on the states stops both searches at the same one if they do.
#[test]
fn unrolled_instances_do_what_next_does() {
    let mut checked = 0;
    for (name, p, f) in analyzed(ValueBounds::FixedPoint) {
        let q = unrolled(&p, &f);
        {
            let limit = 300;
            let [a, b] = [&p, &q].map(|p| check_on(p, &options(limit), Backend::Vm));
            let counts = |r: &crate::Report| (r.distinct, r.generated, r.depth);
            assert_eq!(counts(&a), counts(&b), "{name}");
            match (&a.outcome, &b.outcome) {
                // The same states. The steps to them are named by action, which inlining loses.
                (
                    Outcome::InvariantViolated { name: x, trace: s },
                    Outcome::InvariantViolated { name: y, trace: t },
                ) => {
                    assert_eq!(x, y, "{name}");
                    let states = |t: &[crate::State]| -> Vec<_> {
                        t.iter().map(|s| s.fields.clone()).collect()
                    };
                    assert_eq!(states(s), states(t), "{name}");
                }
                (a, b) => assert_eq!(
                    std::mem::discriminant(a),
                    std::mem::discriminant(b),
                    "{name}: {a:?} and {b:?}"
                ),
            }
        }
        checked += 1;
    }
    assert!(checked >= 20, "only {checked} ports were unrolled");
}

/// Every state reached is in the bounds, every instance changes only what it says it writes, and
/// two instances that are independent commute, neither turning the other on or off.
#[test]
fn footprints_hold_on_every_state_of_the_ports() {
    let (mut searched, mut pairs) = (0, 0u64);
    for (name, p, f) in analyzed(ValueBounds::FixedPoint) {
        let mut m = Machine::new(&p, &f);
        let Some(found) = search(&mut m, None, 60) else { continue };
        searched += 1;
        let stride = found.expanded.div_ceil(8);
        for (n, s) in found.order[..found.expanded].iter().enumerate() {
            for (slot, v) in s.iter().enumerate() {
                let bound = &f.bounds[slot];
                let ok = match (v, &bound.vals) {
                    (None, _) => bound.absent,
                    (Some(v), Some(vals)) => vals.contains(v),
                    (Some(_), None) => true,
                };
                assert!(ok, "{name}: slot {slot} holds {v:?}, outside {bound:?}");
            }
            let next: Vec<Ran> = f.instances.iter().map(|a| m.run(s, &a.step)).collect();
            for (a, ran) in f.instances.iter().zip(&next) {
                let Ran::Next(t) = ran else { continue };
                for slot in (0..s.len()).filter(|i| s[*i] != t[*i]) {
                    assert!(a.writes.contains(slot), "{name}: {} writes slot {slot}", a.name);
                }
            }
            if n % stride != 0 {
                continue;
            }
            for (i, a) in f.instances.iter().enumerate() {
                let Ran::Next(t) = &next[i] else { continue };
                for (j, b) in f.instances.iter().enumerate() {
                    if i == j || a.depends_on(b) {
                        continue;
                    }
                    pairs += 1;
                    match (&next[j], m.run(t, &b.step)) {
                        (Ran::Disabled, Ran::Disabled) => {}
                        (Ran::Next(u), Ran::Next(tb)) => {
                            let Ran::Next(ua) = m.run(u, &a.step) else {
                                panic!("{name}: {} turns {} off", b.name, a.name)
                            };
                            assert_eq!(tb, ua, "{name}: {} and {}", a.name, b.name);
                        }
                        _ => panic!("{name}: {} turns {} on or off", a.name, b.name),
                    }
                }
            }
        }
    }
    assert!(searched >= 10, "only {searched} ports were searched");
    assert!(pairs >= 1000, "only {pairs} independent pairs were tried");
}

/// The interpreter counts what the engine does, and with sleep sets it finds the same states, in
/// the same order, from the same parents.
#[test]
fn sleep_sets_change_no_mark_on_the_ports() {
    let (mut counted, mut slept) = (0, 0);
    for (name, p, f) in analyzed(ValueBounds::FixedPoint) {
        let mut m = Machine::new(&p, &f);
        let Some(plain) = search(&mut m, None, 80) else { continue };
        let finished = plain.expanded == plain.order.len();
        let report = check_on(&p, &options(1_000), Backend::Vm);
        // A plain search doesn't stop where the engine does.
        if finished
            && report.outcome == Outcome::Ok
            && p.model.symmetry.is_empty()
            && p.model.view.is_none()
            && p.model.step_constraints.is_empty()
        {
            let counts = (plain.order.len() as u64, plain.generated);
            assert_eq!(counts, (report.distinct, report.generated), "{name}");
            counted += 1;
        }
        let Ok(plan) = sleep_plan(&p, ValueBounds::FixedPoint) else { continue };
        let with = search(&mut m, Some(&plan), 80).expect("sleeping only skips work");
        assert_eq!(plain.order, with.order, "{name}");
        assert_eq!(plain.marks, with.marks, "{name}");
        assert_eq!(plain.generated, with.generated, "{name}");
        slept += 1;
    }
    assert!(counted >= 10, "only {counted} ports were counted");
    assert!(slept >= 3, "only {slept} ports had a plan");
}

#[test]
fn a_join_keeps_what_chose_between_two_known_values() {
    // Each branch alone is a constant, which depends on nothing. Their join depends on the test.
    let p = spock_types::load(
        "test.spock",
        "struct State { x: 0..=1, y: 0..=3 }
        impl State {
            action init() -> State { State { x: 0, y: 0 } }
            action flip(self) -> State { Self { ..self, x: 1 - self.x } }
            action copy(self) -> State { Self { ..self, y: if self.x == 0 { 2 } else { 3 } } }
            action next(self) -> State { any { self.flip(), self.copy() } }
        }
        model m { init = State::init; next = State::next; }",
        Some("m"),
    )
    .unwrap();
    let f = analyze(&p, ValueBounds::FixedPoint).unwrap();
    assert_eq!(f.instances[1].reads, SlotSet::of(0));
    assert_eq!(f.instances[1].writes, SlotSet::of(1));
}

#[test]
fn values_are_ordered_as_spock_orders_them() {
    let set = |xs: &[i64]| Val(value::set(xs.iter().copied().map(Value::Int).collect()));
    // Shorter first, then element by element.
    assert!(set(&[9]) < set(&[1, 2]));
    assert!(set(&[1, 9]) < set(&[2, 3]));
    let all: HashSet<String> =
        [set(&[1, 1, 2]), set(&[2, 1])].iter().map(|v| format!("{v:?}")).collect();
    assert_eq!(all.len(), 1);
    assert!(matches!(eval::Av::known(Value::Int(1)).shape, Shape::Vals(Some(_))));
}
