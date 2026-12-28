//! Checks the analysis against the engine, on the ports in `specs/` and on small models.
//!
//! The port and each instance alone are compiled into one store, so their states compare word for
//! word. The engine says what each does: nothing here is the interpreter's word for it.

use std::collections::{BTreeMap, HashSet};

use spock_ir::{Program, Ty, Type};

use super::*;
use crate::{
    Backend, Options, Outcome, check_on,
    code::{Compiled, Entry},
    compile::compile,
    footprint::eval::Shape,
    layout::Layout,
    report::decode,
    rt::{Error, Heap},
    store::Store,
    trace::encode,
    vm::Vm,
    word::Word,
};

const MODES: [ValueBounds; 2] = [ValueBounds::Unbounded, ValueBounds::FixedPoint];

pub(crate) fn ports() -> Vec<(String, String, String)> {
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

/// The ports the analysis takes, each with its program, and why it doesn't take the others.
struct Ports {
    taken: Vec<(String, Program, Footprints)>,
    declined: BTreeMap<String, Vec<String>>,
}

fn analyzed(mode: ValueBounds) -> Ports {
    let mut out = Ports { taken: Vec::new(), declined: BTreeMap::new() };
    for (path, source, model) in ports() {
        let file = path.rsplit('/').next().unwrap();
        let name = format!("{file}:{model}");
        let mut decline = |why: String| out.declined.entry(why).or_default().push(name.clone());
        let Ok(mut p) = spock_types::load(&path, &source, Some(&model)) else {
            decline("it doesn't load alone".into());
            continue;
        };
        // What a footprint is doesn't depend on these, and they need whole graphs.
        p.model.properties.clear();
        p.model.fairness.clear();
        // Models of one file often differ only in what they check.
        let same = |(_, q, _): &(String, Program, Footprints)| {
            (&q.files, &q.types, &q.actions, &q.consts, &q.model.constraints)
                == (&p.files, &p.types, &p.actions, &p.consts, &p.model.constraints)
        };
        if out.taken.iter().any(same) {
            decline("it is another port but for what it checks".into());
            continue;
        }
        match analyze(&p, mode) {
            // Such a model checks only its assumptions.
            Ok(f) if f.instances.is_empty() => decline("it has no instances".into()),
            Ok(f) => out.taken.push((name, p, f)),
            Err(why) => decline(why.to_string()),
        }
    }
    out
}

/// How many states of each port to expand: `SPOCK_FOOTPRINT_STATES`, or `default`.
fn cap(default: usize) -> usize {
    std::env::var("SPOCK_FOOTPRINT_STATES").map_or(default, |n| n.parse().expect("a number"))
}

/// A successor's slots, and the maps of the fields that hold a key without a slot, whose slots
/// then say nothing.
#[derive(Clone, PartialEq)]
struct Successor {
    slots: Vec<Word>,
    overflow: Option<Vec<Option<Word>>>,
}

/// What running some code did: the successors in order, repeats too, and then the error if any, with
/// where it is: two may say the same of different places.
#[derive(Clone, PartialEq)]
struct Ran {
    out: Vec<Successor>,
    error: Option<Error>,
}

/// A model and each of its instances alone, compiled into one store.
struct Engine<'c, 's> {
    p: &'c Program,
    f: &'c Footprints,
    heap: Heap<'s>,
    layout: &'c Layout,
    model: &'c Compiled,
    vm: Vm<'c, 's>,
    alone: Vec<(&'c Compiled, Vm<'c, 's>)>,
    /// What each slot holds.
    types: Vec<Ty>,
}

/// Runs `body` with the engine for `p` and the instances in `f`, unless `p` doesn't compile.
fn on_engine<R>(
    p: &Program,
    f: &Footprints,
    body: impl FnOnce(&mut Engine<'_, '_>) -> R,
) -> Result<R, String> {
    let store = Store::new(18, 1);
    let mut heap = Heap::new(store.writer(0));
    let mut build = |p: &Program| {
        compile(p, &[], &[], &mut heap, Backend::Vm, false, None)
            .map_err(|err| format!("it fails: {err}"))
    };
    let model = build(p)?;
    let mut alone = Vec::new();
    for a in &f.instances {
        let mut q = p.clone();
        let next = &mut q.actions[p.model.next.index()];
        next.body = a.step.clone();
        next.locals = f.locals.clone();
        alone.push(build(&q)?);
    }
    let layout = &model.code.layout;
    let mut types = Vec::new();
    for (i, field) in p.state_fields().iter().enumerate() {
        let ty = match (layout.fields[i].keys, p.ty(field.ty)) {
            (Some(_), Type::Map(_, v)) => *v,
            _ => field.ty,
        };
        types.extend(std::iter::repeat_n(ty, layout.width(i)));
    }
    let vars = layout.slots;
    Ok(body(&mut Engine {
        p,
        f,
        heap,
        layout,
        model: &model,
        vm: Vm::new(&model.code, vars),
        alone: alone.iter().map(|c| (c, Vm::new(&c.code, vars))).collect(),
        types,
    }))
}

fn drive<'s>(
    vm: &mut Vm<'_, 's>,
    heap: &mut Heap<'s>,
    layout: &Layout,
    entry: &Entry,
    s: &[Word],
    most: usize,
) -> Ran {
    let mut out = Vec::new();
    let done = vm.run(heap, entry, s, &mut |_, slots, emitted| {
        let mut slots = slots.to_vec();
        for (i, map) in emitted.overflow.iter().copied().flatten().enumerate() {
            if map.is_some() {
                let first = layout.fields[i].slot as usize;
                slots[first..first + layout.width(i)].fill(Word::ABSENT);
            }
        }
        out.push(Successor { slots, overflow: emitted.overflow.map(<[_]>::to_vec) });
        Ok(out.len() < most)
    });
    Ran { out, error: done.err() }
}

impl Engine<'_, '_> {
    fn next(&mut self, s: &[Word]) -> Ran {
        drive(&mut self.vm, &mut self.heap, self.layout, &self.model.next, s, usize::MAX)
    }

    /// Runs instance `a` alone.
    fn instance(&mut self, a: usize, s: &[Word]) -> Ran {
        let (model, vm) = &mut self.alone[a];
        drive(vm, &mut self.heap, self.layout, &model.next, s, usize::MAX)
    }

    /// Whether the constraints keep `s`.
    fn kept(&mut self, s: &[Word]) -> Result<bool, Error> {
        for c in &self.model.constraints {
            let holds = self.vm.holds(&mut self.heap, &c.entry, s, None);
            if !holds.map_err(|err| err.context(&c.name))? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The initial states to search from, each once, of the first `most` that `init` yields, and how
    /// many it yields.
    fn init(&mut self, most: usize) -> Result<(Vec<Vec<Word>>, usize), String> {
        let ran = drive(&mut self.vm, &mut self.heap, self.layout, &self.model.init, &[], most);
        if let Some(err) = ran.error {
            return Err(format!("its `init` fails: {}", err.message));
        }
        let yielded = ran.out.len();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for s in ran.out {
            let kept = s.overflow.is_none() && self.kept(&s.slots).map_err(|err| err.message)?;
            if kept && seen.insert(s.slots.clone()) {
                out.push(s.slots);
            }
        }
        Ok((out, yielded))
    }

    fn show(&self, slot: usize, w: Word) -> String {
        if w == Word::ABSENT {
            return "nothing".into();
        }
        format!("{:?}", decode(self.p, self.heap.store, w, self.types[slot]))
    }

    /// Fails unless the bounds allow `s`.
    fn bounded(&self, s: &[Word]) -> Result<(), String> {
        for (slot, w) in s.iter().enumerate() {
            let bound = &self.f.bounds[slot];
            let ok = match &bound.vals {
                _ if *w == Word::ABSENT => bound.absent,
                Some(vals) => {
                    vals.contains(&Val(decode(self.p, self.heap.store, *w, self.types[slot])))
                }
                None => true,
            };
            if !ok {
                return Err(format!("bounds: slot {slot} holds {}", self.show(slot, *w)));
            }
        }
        Ok(())
    }

    /// Fails unless the instances, in order, do what `next` does in `s`: the same successors in
    /// the same order, repeats too, and then the same error. Returns what each does.
    fn ordered(&mut self, s: &[Word]) -> Result<Vec<Ran>, String> {
        let all: Vec<Ran> = (0..self.alone.len()).map(|a| self.instance(a, s)).collect();
        if let Some(a) = all.iter().position(|ran| ran.out.len() > 1) {
            return Err(format!("order: {} yields twice", self.f.instances[a].name));
        }
        let mut whole = Ran { out: Vec::new(), error: None };
        for ran in &all {
            whole.out.extend(ran.out.iter().cloned());
            if ran.error.is_some() {
                whole.error = ran.error.clone();
                break;
            }
        }
        let next = self.next(s);
        if next == whole {
            return Ok(all);
        }
        let at = next.out.iter().zip(&whole.out).position(|(x, y)| x != y);
        Err(format!(
            "order: `next` yields {} and then {:?}, the instances {} and then {:?}; \
             they first differ at {at:?}",
            next.out.len(),
            next.error,
            whole.out.len(),
            whole.error
        ))
    }

    /// Fails if `ran`, instance `a` from `s`, changed a slot it isn't said to write.
    fn writes(&self, a: usize, s: &[Word], ran: &Ran) -> Result<(), String> {
        let a = &self.f.instances[a];
        for t in &ran.out {
            if t.overflow.is_some() && !a.overflow {
                return Err(format!("writes: {} overflows a map", a.name));
            }
            let changed = |slot: &usize| s[*slot] != t.slots[*slot];
            if let Some(slot) = (0..s.len()).filter(changed).find(|i| !a.writes.contains(*i)) {
                return Err(format!("writes: {} changes slot {slot}", a.name));
            }
        }
        Ok(())
    }

    /// Fails if instance `a`, which did `ran` from `s`, does something else from `t`, which
    /// differs from `s` only in slots it isn't said to read.
    fn unread(&mut self, a: usize, s: &[Word], ran: &Ran, t: &[Word]) -> Result<(), String> {
        let other = self.instance(a, t);
        let a = &self.f.instances[a];
        // A slot it may write gets the same value both times, or is left alone both times.
        let same_slot = |x: &[Word], y: &[Word], slot: usize| {
            let left_alone = x[slot] == s[slot] && y[slot] == t[slot];
            left_alone || a.writes.contains(slot) && x[slot] == y[slot]
        };
        let same = |(x, y): (&Successor, &Successor)| {
            x.overflow == y.overflow
                && (x.overflow.is_some()
                    || (0..s.len()).all(|slot| same_slot(&x.slots, &y.slots, slot)))
        };
        if ran.error == other.error
            && ran.out.len() == other.out.len()
            && ran.out.iter().zip(&other.out).all(same)
        {
            return Ok(());
        }
        let changed: Vec<usize> = (0..s.len()).filter(|i| s[*i] != t[*i]).collect();
        Err(format!("reads: {} depends on one of slots {changed:?}", a.name))
    }

    /// What to put in each slot: its bound's values, or without a bound those seen in `states`.
    fn others(&mut self, states: &[Vec<Word>]) -> Vec<Vec<Word>> {
        let mut out = Vec::new();
        for (slot, bound) in self.f.bounds.iter().enumerate() {
            let mut words: Vec<Word> = match &bound.vals {
                Some(vals) => {
                    vals.iter().map(|v| encode(&mut self.heap, &v.0).expect("a value")).collect()
                }
                None => {
                    let mut seen = HashSet::new();
                    states.iter().map(|s| s[slot]).filter(|w| seen.insert(*w)).take(32).collect()
                }
            };
            if bound.absent && !words.contains(&Word::ABSENT) {
                words.push(Word::ABSENT);
            }
            out.push(words);
        }
        out
    }
}

/// How much [`hold`] checked.
#[derive(Debug, Default)]
struct Held {
    states: usize,
    /// Whether those were all the states.
    finished: bool,
    /// The states whose slots were changed.
    sampled: usize,
    /// The runs with a slot changed that the instance doesn't read.
    changed: u64,
    /// The runs of two independent instances in both orders.
    pairs: u64,
}

/// The most states of a model to change slots in.
const SAMPLE: usize = 24;

/// Checks the footprints on the first `cap` states. On each: the bounds allow it, the instances
/// do what `next` does in its order, and each changes only what it is said to write. On a sample of
/// them: an instance does the same whatever the bounds allow in the slots it isn't said to read, and
/// independent instances commute.
fn hold(e: &mut Engine<'_, '_>, cap: usize) -> Result<Held, String> {
    let (mut states, yielded) = e.init(cap)?;
    // At the cap, there may be more initial states.
    let all = yielded < cap;
    let mut seen: HashSet<Vec<Word>> = states.iter().cloned().collect();
    let mut held = Held::default();
    while held.states < states.len().min(cap) {
        let s = states[held.states].clone();
        held.states += 1;
        e.bounded(&s)?;
        for (a, ran) in e.ordered(&s)?.into_iter().enumerate() {
            e.writes(a, &s, &ran)?;
            for t in ran.out.into_iter().filter(|t| t.overflow.is_none()) {
                if !seen.contains(&t.slots) && e.kept(&t.slots) == Ok(true) {
                    seen.insert(t.slots.clone());
                    states.push(t.slots);
                }
            }
        }
    }
    held.finished = all && held.states == states.len();

    let others = e.others(&states);
    let f = e.f;
    for n in (0..held.states).step_by(held.states.div_ceil(SAMPLE).max(1)) {
        let s = &states[n];
        held.sampled += 1;
        let ran: Vec<Ran> = (0..f.instances.len()).map(|a| e.instance(a, s)).collect();
        for (i, a) in f.instances.iter().enumerate() {
            // Each slot alone, and then all of them.
            let mut all = s.clone();
            for slot in (0..s.len()).filter(|slot| !a.reads.contains(*slot)) {
                let words: Vec<Word> =
                    others[slot].iter().copied().filter(|w| *w != s[slot]).collect();
                let Some(w) = words.get((n + i) % words.len().max(1)) else { continue };
                let mut t = s.clone();
                t[slot] = *w;
                e.unread(i, s, &ran[i], &t)?;
                all[slot] = words[(n + i + slot) % words.len()];
                held.changed += 1;
            }
            e.unread(i, s, &ran[i], &all)?;

            let [Successor { slots: t, overflow: None }] = &ran[i].out[..] else { continue };
            for (j, b) in f.instances.iter().enumerate() {
                if i == j || a.depends_on(b) {
                    continue;
                }
                held.pairs += 1;
                let after = e.instance(j, t);
                let turned = format!("commute: {} changes what {} does", a.name, b.name);
                if after.error != ran[j].error || after.out.len() != ran[j].out.len() {
                    return Err(turned);
                }
                if let [Successor { slots: u, overflow: None }] = &ran[j].out[..]
                    && e.instance(i, u) != after
                {
                    return Err(turned);
                }
            }
        }
    }
    Ok(held)
}

/// A search, as far as it went.
#[derive(PartialEq)]
struct Search {
    /// The states in the order found.
    order: Vec<Vec<Word>>,
    /// The parent of each and its index among the parent's successors, but for the initial ones.
    marks: Vec<Option<(usize, usize)>>,
    generated: u64,
    /// The states expanded: all of them if the search finished.
    expanded: usize,
    /// Where an error, or a map that overflowed, stopped it: the parent, the instance, the error.
    stopped: Option<(usize, usize, Option<Error>)>,
    /// Whether it had all the initial states and expanded every state.
    finished: bool,
}

/// How many of the instances up to and including `c` are in `enabled`.
fn emitted_by(enabled: u64, c: usize) -> u32 {
    (enabled & (u64::MAX >> (63 - c))).count_ones()
}

/// A breadth-first search that expands `limit` states, with the sleep sets of `plan` if there is
/// one: each state's mask comes from the arrival with the lowest mark.
fn search(
    e: &mut Engine<'_, '_>,
    plan: Option<&SleepPlan>,
    limit: usize,
) -> Result<Search, String> {
    let (order, yielded) = e.init(limit)?;
    let mut seen: HashSet<Vec<Word>> = order.iter().cloned().collect();
    let mut sleep = vec![0u64; order.len()];
    let mut out = Search {
        marks: vec![None; order.len()],
        generated: yielded as u64,
        order,
        expanded: 0,
        stopped: None,
        finished: false,
    };
    while out.stopped.is_none() && out.expanded < out.order.len().min(limit) {
        let at = out.expanded;
        let s = out.order[at].clone();
        let asleep = sleep[at];
        let mut enabled = asleep;
        for c in (0..e.f.instances.len()).filter(|c| asleep >> c & 1 == 0) {
            let mut ran = e.instance(c, &s);
            let Some(t) = ran.out.pop() else {
                if ran.error.is_some() {
                    out.stopped = Some((at, c, ran.error));
                    break;
                }
                continue;
            };
            let below = enabled & ((1u64 << c) - 1);
            let mask = plan.map_or(0, |p| (asleep | below) & p.can_sleep & !p.dep[c]);
            enabled |= 1 << c;
            let kept =
                if t.overflow.is_some() { Err(None) } else { e.kept(&t.slots).map_err(Some) };
            match kept {
                Err(err) => {
                    out.stopped = Some((at, c, err));
                    break;
                }
                Ok(true) if seen.insert(t.slots.clone()) => {
                    out.order.push(t.slots);
                    out.marks.push(Some((at, below.count_ones() as usize)));
                    sleep.push(mask);
                }
                Ok(_) => {}
            }
        }
        // A stop hides the instances after it, those asleep too.
        let last = out.stopped.as_ref().map_or(63, |(_, c, _)| *c);
        out.generated += u64::from(emitted_by(enabled, last));
        out.expanded += 1;
    }
    out.finished = yielded < limit && out.stopped.is_none() && out.expanded == out.order.len();
    Ok(out)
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

/// Fails unless the analysis has the engine's slots, with its keys in its order.
fn same_slots(e: &Engine<'_, '_>) -> Result<(), String> {
    let (layout, slots) = (e.layout, &e.f.slots);
    if layout.slots != slots.len {
        return Err(format!("{} slots, not {}", slots.len, layout.slots));
    }
    for (i, field) in slots.fields.iter().enumerate() {
        let at = layout.fields[i];
        let keys = match (at.keys, e.p.ty(e.p.state_fields()[i].ty)) {
            (Some(d), Type::Map(k, _)) => {
                let words = &layout.domains[d as usize].keys;
                Some(words.iter().map(|w| Val(decode(e.p, e.heap.store, *w, *k))).collect())
            }
            _ => None,
        };
        if at.slot as usize != field.first || keys != field.keys {
            return Err(format!("field {i} is laid out differently"));
        }
    }
    Ok(())
}

#[test]
fn slots_are_the_engines() {
    for (name, p, f) in analyzed(ValueBounds::Unbounded).taken {
        let same =
            on_engine(&p, &f, |e| same_slots(e)).unwrap_or_else(|why| panic!("{name}: {why}"));
        assert_eq!(same, Ok(()), "{name}");
    }
}

/// The gate of RFD0028's first phase, as far as the cap lets it go. It says what it didn't cover.
#[test]
fn footprints_hold_on_the_ports() {
    let Ports { taken, declined } = analyzed(ValueBounds::FixedPoint);
    let cap = cap(120);
    let (mut finished, mut capped, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    let (mut changed, mut pairs) = (0, 0);
    for (name, p, f) in &taken {
        match on_engine(p, f, |e| (e.init(cap).err(), hold(e, cap))) {
            Err(why) | Ok((Some(why), _)) => skipped.push(format!("{name}: {why}")),
            Ok((None, held)) => {
                let held = held.unwrap_or_else(|why| panic!("{name}: {why}"));
                changed += held.changed;
                pairs += held.pairs;
                let states = format!("{name} ({}, {} sampled)", held.states, held.sampled);
                if held.finished { finished.push(states) } else { capped.push(states) }
            }
        }
    }
    println!("every state of {} models: {finished:#?}", finished.len());
    println!("only the first {cap} states of {} models: {capped:#?}", capped.len());
    println!("nothing of {} models: {skipped:#?}", skipped.len());
    println!("declined: {declined:#?}");
    println!("{changed} runs with an unread slot changed, {pairs} independent pairs");
    assert_eq!(skipped, Vec::<String>::new(), "models the analysis takes but the engine doesn't");
    assert!(finished.len() >= 20, "only {} models were covered", finished.len());
    assert!(changed >= 10_000, "only {changed} unread slots were changed");
    assert!(pairs >= 1000, "only {pairs} independent pairs were tried");
}

/// With sleep sets a search finds the same states, in the same order, from the same parents, and
/// stops at the same place. Without them, the search here counts what the engine's does.
#[test]
fn sleep_sets_change_no_mark_on_the_ports() {
    let cap = cap(120);
    let (mut counted, mut slept) = (0, 0);
    for (name, p, f) in analyzed(ValueBounds::FixedPoint).taken {
        let plan = sleep_plan(&p, ValueBounds::FixedPoint);
        let (plain, with) = on_engine(&p, &f, |e| {
            let plain = search(e, None, cap).unwrap();
            (plain, plan.ok().map(|plan| search(e, Some(&plan), cap).unwrap()))
        })
        .unwrap_or_else(|why| panic!("{name}: {why}"));
        // The engine stops where a plain search doesn't, and stores other states.
        if plain.finished
            && p.model.symmetry.is_empty()
            && p.model.view.is_none()
            && p.model.step_constraints.is_empty()
        {
            let report = check_on(&p, &options(cap as u64), Backend::Vm);
            if report.outcome == Outcome::Ok {
                let counts = (plain.order.len() as u64, plain.generated);
                assert_eq!(counts, (report.distinct, report.generated), "{name}");
                counted += 1;
            }
        }
        if let Some(with) = with {
            assert!(plain == with, "{name}: sleep sets change the search");
            slept += 1;
        }
    }
    println!("{counted} models counted, {slept} searched with sleep sets, to {cap} states each");
    assert!(counted >= 10, "only {counted} ports were counted");
    assert!(slept >= 3, "only {slept} ports had a plan");
}

fn load(source: &str) -> Program {
    spock_types::load("test.spock", source, Some("m")).unwrap_or_else(|err| panic!("{err:?}"))
}

/// Checks everything about a small model, all of whose states it visits.
fn holds(p: &Program, f: &Footprints) -> Result<Held, String> {
    on_engine(p, f, |e| {
        same_slots(e)?;
        let held = hold(e, 1000)?;
        assert!(held.finished);
        Ok(held)
    })
    .unwrap()
}

/// The index of the instance of action `name`.
fn at(f: &Footprints, name: &str) -> usize {
    f.instances.iter().position(|a| a.name.contains(name)).unwrap()
}

/// `put` does `put`, and `set` sets `flag`, in the order given.
fn conditional(put: &str, order: &str, rest: &str) -> Program {
    load(&format!(
        "const FULL: Map<0..2, Int>;
        struct State {{ flag: Bool, m: Map<0..2, Int>, done: Bool }}
        impl State {{
            action init() -> State {{ State {{ flag: false, m: {{}}, done: false }} }}
            action put(self) -> State {{ require !self.done; {put} }}
            action set(self) -> State {{ require !self.flag; Self {{ ..self, flag: true }} }}
            action next(self) -> State {{ any {{ {order} }} }}
            fn small(self) -> Bool {{
                let mm = if self.flag {{ FULL }} else {{ {{}} }};
                mm.len() == 0
            }}
        }}
        model m {{ const FULL = {{0 -> 1}}; init = State::init; next = State::next; {rest} }}"
    ))
}

#[test]
fn a_map_chosen_by_a_branch_depends_on_what_chose_it() {
    let choices = [
        // A constant and a literal, both ways around, and a constant from a `match`.
        "if self.flag { FULL } else { {} }",
        "if self.flag { {} } else { FULL }",
        "match self.flag { true => FULL, false => ({}) }",
        // Maps the analysis has key by key.
        "if self.flag { self.m.update(0, 1) } else { self.m }",
        "if self.flag { {k -> 1 for k in {0}} } else { {k -> 1 for k in {1}} }",
    ];
    for choice in choices {
        let put = format!("Self {{ ..self, done: true, m: {choice} }}");
        let p = conditional(&put, "self.put(), self.set()", "");
        for mode in MODES {
            let f = analyze(&p, mode).unwrap();
            let [put, set] = ["put", "set"].map(|name| &f.instances[at(&f, name)]);
            assert!(put.reads.contains(0), "{choice}, {mode:?}: `put` reads `flag`");
            assert!(put.depends_on(set), "{choice}, {mode:?}");
            let differ = on_engine(&p, &f, |e| {
                let [put, set] = ["put", "set"].map(|name| at(e.f, name));
                let s = e.init(usize::MAX).unwrap().0.remove(0);
                let mut then = |a, b| {
                    let t = e.instance(a, &s).out.remove(0);
                    e.instance(b, &t.slots).out.remove(0).slots
                };
                then(put, set) != then(set, put)
            });
            assert_eq!(differ, Ok(true), "{choice}: the orders reach two states");
            holds(&p, &f).unwrap_or_else(|why| panic!("{choice}, {mode:?}: {why}"));
        }
    }
}

#[test]
fn a_key_a_branch_may_leave_out_makes_an_error_depend_on_it() {
    let put = "let mm = if !self.flag { FULL } else { {} };
        let unused = mm[0];
        Self { ..self, done: true }";
    let p = conditional(put, "self.put(), self.set()", "");
    for mode in MODES {
        let f = analyze(&p, mode).unwrap();
        assert!(f.instances[0].reads.contains(0), "{mode:?}: `flag` decides the error");
        assert!(f.instances[0].depends_on(&f.instances[1]), "{mode:?}");
        let errors = on_engine(&p, &f, |e| {
            let s = e.init(usize::MAX).unwrap().0.remove(0);
            let t = e.instance(1, &s).out.remove(0).slots;
            [s, t].map(|s| e.instance(0, &s).error.is_some())
        });
        assert_eq!(errors, Ok([false, true]), "`put` fails only after `set`");
        holds(&p, &f).unwrap_or_else(|why| panic!("{mode:?}: {why}"));
    }
}

#[test]
fn a_constraint_on_a_map_a_branch_chose_reads_what_chose_it() {
    let put = "Self { ..self, done: true }";
    let p = conditional(put, "self.set(), self.put()", "constraints = [State::small];");
    for mode in MODES {
        let f = analyze(&p, mode).unwrap();
        assert!(f.constraint_reads.contains(0), "{mode:?}: the constraint reads `flag`");
        // `put` is the only one left that may sleep, and nothing comes after it.
        assert_eq!(sleep_plan(&p, mode).err(), Some(Decline::NoIndependentPair), "{mode:?}");
        let kept = on_engine(&p, &f, |e| {
            let s = e.init(usize::MAX).unwrap().0.remove(0);
            let t = e.instance(at(e.f, "set"), &s).out.remove(0).slots;
            [e.kept(&s), e.kept(&t)]
        });
        assert_eq!(kept, Ok([Ok(true), Ok(false)]), "`set` leaves the model");
        holds(&p, &f).unwrap_or_else(|why| panic!("{mode:?}: {why}"));
    }
}

#[test]
fn keys_no_word_holds_leave_the_map_whole() {
    use crate::word::{SMALL_MAX as MAX, SMALL_MIN as MIN};
    let ranges = [
        ((MAX - 1, MAX), true),
        ((MAX, MAX + 1), false),
        ((MAX + 1, MAX + 3), false),
        ((MIN, MIN + 1), true),
        ((MIN - 1, MIN), false),
        ((MIN - 3, MIN - 1), false),
    ];
    for ((lo, hi), slotted) in ranges {
        for (key, each) in [(format!("{lo}..={hi}"), 1), (format!("(Bool, {lo}..={hi})"), 2)] {
            let p = load(&format!(
                "struct State {{ m: Map<{key}, Int>, done: Bool }}
                impl State {{
                    action init() -> State {{ State {{ m: {{}}, done: false }} }}
                    action next(self) -> State {{ require !self.done; Self {{ ..self, done: true }} }}
                }}
                model m {{ init = State::init; next = State::next; }}"
            ));
            for mode in MODES {
                let f = analyze(&p, mode).unwrap();
                let first = if slotted { each * (hi - lo + 1) as usize } else { 1 };
                assert_eq!(f.slot(1, None), Some(first), "`done`, after a map from {key}");
                assert_eq!(f.instances[0].writes, SlotSet::of(first), "{key}");
                holds(&p, &f).unwrap_or_else(|why| panic!("{key}, {mode:?}: {why}"));
            }
        }
    }
}

#[test]
fn a_layout_the_analysis_cannot_know_is_declined() {
    // The engine runs the recursive function, and gives the map two slots. The analysis doesn't.
    let p = load(
        "fn down(n: Int) -> Int { if n == 0 { 1 } else { down(n - 1) } }
        const N: Int;
        struct State { m: Map<0..=N, Int>, done: Bool }
        impl State {
            action init() -> State { State { m: {}, done: false } }
            action next(self) -> State { require !self.done; Self { ..self, done: true } }
        }
        model m { const N = down(3); init = State::init; next = State::next; }",
    );
    for mode in MODES {
        assert_eq!(analyze(&p, mode).err(), Some(Decline::UnknownLayout));
    }
}

/// The checks above must be able to fail: each wrong footprint here is one they must catch.
#[test]
fn a_wrong_footprint_is_caught() {
    let without = |set: &SlotSet, slot| {
        let mut out = SlotSet::default();
        set.iter().filter(|s| *s != slot).for_each(|s| out.insert(s));
        out
    };
    let caught = |p: &Program, f: &Footprints, by: &str| {
        let why = holds(p, f).err().unwrap_or_else(|| panic!("not caught by {by}"));
        assert!(why.starts_with(by), "{why}");
    };

    let put = "Self { ..self, done: true, m: if self.flag { FULL } else { {} } }";
    let p = conditional(put, "self.put(), self.set()", "");
    for mode in MODES {
        let wrong = |change: &dyn Fn(&mut Footprints)| {
            let mut f = analyze(&p, mode).unwrap();
            holds(&p, &f).unwrap();
            change(&mut f);
            f
        };
        let selector = wrong(&|f| f.instances[0].reads = without(&f.instances[0].reads, 0));
        caught(&p, &selector, "reads: ");
        let write = wrong(&|f| f.instances[0].writes = without(&f.instances[0].writes, 1));
        caught(&p, &write, "writes: ");
        caught(&p, &wrong(&|f| f.instances.swap(0, 1)), "order: ");
    }
    // One that only sometimes writes what it writes: `flag` decides which.
    let sometimes = conditional(
        "Self { ..self, done: true, m: if self.flag { self.m.update(0, 1) } else { self.m } }",
        "self.put(), self.set()",
        "",
    );
    let mut f = analyze(&sometimes, ValueBounds::FixedPoint).unwrap();
    holds(&sometimes, &f).unwrap();
    f.instances[0].reads = without(&f.instances[0].reads, 0);
    caught(&sometimes, &f, "reads: ");

    let mut f = analyze(&p, ValueBounds::FixedPoint).unwrap();
    f.bounds[0].vals = Some(Default::default());
    caught(&p, &f, "bounds: ");

    // Two instances with one successor, one that fails, and one the error hides. The same counts
    // and outcome could come of another order.
    let p = load(
        "struct State { x: 0..3, m: Map<0..3, Int> }
        impl State {
            action init() -> State { State { x: 0, m: {0 -> 0} } }
            action one(self) -> State { require self.x == 0; Self { ..self, x: 1 } }
            action two(self) -> State { require self.x == 0; Self { ..self, x: 2 } }
            action read(self) -> State { require self.m[self.x + 1] == 1; Self { ..self, x: 0 } }
            action next(self) -> State {
                any { self.one(), self.one(), self.two(), self.read(), self.two() }
            }
        }
        model m { init = State::init; next = State::next; }",
    );
    let f = || analyze(&p, ValueBounds::FixedPoint).unwrap();
    holds(&p, &f()).unwrap();
    for (i, j) in [(1, 2), (2, 3), (3, 4)] {
        let mut f = f();
        f.instances.swap(i, j);
        caught(&p, &f, "order: ");
    }
    let mut once = f();
    once.instances.remove(1);
    caught(&p, &once, "order: ");
    let mut silent = f();
    silent.instances.remove(3);
    caught(&p, &silent, "order: ");

    // Two that fail with one message, in different places.
    let p = load(
        "struct State { z: Int }
        impl State {
            action init() -> State { State { z: 0 } }
            action one(self) -> State { require 1 / self.z > 0; self }
            action two(self) -> State { require 1 / self.z > 0; self }
            action next(self) -> State { any { self.one(), self.two() } }
        }
        model m { init = State::init; next = State::next; }",
    );
    let mut f = analyze(&p, ValueBounds::FixedPoint).unwrap();
    holds(&p, &f).unwrap();
    let messages = on_engine(&p, &f, |e| {
        let s = e.init(1).unwrap().0.remove(0);
        [0, 1].map(|a| e.instance(a, &s).error.unwrap().message)
    })
    .unwrap();
    assert_eq!(messages[0], messages[1]);
    f.instances.swap(0, 1);
    caught(&p, &f, "order: ");
}

#[test]
fn a_search_that_stops_counts_no_later_sleeper() {
    // After `go`, `a` sleeps after the instance that fails before it yields.
    let before = load(
        "struct State { a: Bool, go: Bool, z: Int }
        impl State {
            action init() -> State { State { a: false, go: false, z: 0 } }
            action bad(self) -> State { require self.go; require 1 / self.z > 0; self }
            action a(self) -> State { require !self.a; Self { ..self, a: true } }
            action go(self) -> State { require !self.go; Self { ..self, go: true } }
            action next(self) -> State { any { self.bad(), self.a(), self.go() } }
        }
        model m { init = State::init; next = State::next; }",
    );
    // After `go`, `a` sleeps before the instance whose successor the constraint fails on, and `b`
    // after it. That successor counts, and so does `a`.
    let after = load(
        "struct State { a: Bool, b: Bool, go: Bool, z: Int }
        impl State {
            action init() -> State { State { a: false, b: false, go: false, z: 0 } }
            action a(self) -> State { require !self.a; Self { ..self, a: true } }
            action bad(self) -> State { require self.go; Self { ..self, z: 1 } }
            action b(self) -> State { require !self.b; Self { ..self, b: true } }
            action go(self) -> State { require !self.go; Self { ..self, go: true } }
            action next(self) -> State { any { self.a(), self.bad(), self.b(), self.go() } }
            fn fine(self) -> Bool { 1 / (1 - self.z) > 0 }
        }
        model m { init = State::init; next = State::next; constraints = [State::fine]; }",
    );
    for (p, sleepers, parent, generated) in [(before, 0b010, 2, 4), (after, 0b101, 3, 10)] {
        let report = check_on(&p, &options(1000), Backend::Vm);
        let Outcome::Error { message, span, .. } = report.outcome else {
            panic!("{:?}", report.outcome)
        };
        assert_eq!(report.generated, generated);
        let plan = sleep_plan(&p, ValueBounds::FixedPoint).unwrap();
        let bad = at(&plan.footprints, "bad");
        let go = at(&plan.footprints, "go");
        assert_eq!(plan.can_sleep & !plan.dep[go] & sleepers, sleepers, "they sleep after `go`");
        let (plain, with) = on_engine(&p, &plan.footprints, |e| {
            (search(e, None, 1000).unwrap(), search(e, Some(&plan), 1000).unwrap())
        })
        .unwrap();
        for found in [&plain, &with] {
            let Some((at, c, Some(err))) = &found.stopped else { panic!("it doesn't stop") };
            assert_eq!((*at, *c), (parent, bad));
            // The engine says what it was doing, too.
            assert!(message.ends_with(&err.message), "{message}, not {}", err.message);
            assert_eq!(err.span, span);
            let counts = (found.order.len() as u64, found.generated);
            assert_eq!(counts, (report.distinct, generated));
        }
        assert!(plain == with);
    }
    assert_eq!(emitted_by(u64::MAX, 0), 1);
    assert_eq!(emitted_by(u64::MAX, 63), 64);
    assert_eq!(emitted_by(1 << 63, 62), 0);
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

/// Two independent actions, the first of which runs `work`.
fn working(types: &str, work: &str) -> Program {
    load(&format!(
        "{types}
        struct State {{ a: Bool, b: Bool }}
        impl State {{
            action init() -> State {{ State {{ a: false, b: false }} }}
            action a(self) -> State {{ require !self.a; {work} Self {{ ..self, a: true }} }}
            action b(self) -> State {{ require !self.b; Self {{ ..self, b: true }} }}
            action next(self) -> State {{ any {{ self.a(), self.b() }} }}
        }}
        model m {{ init = State::init; next = State::next; deadlock = false; }}"
    ))
}

/// `let`s that each hold the one before twice, `n` deep: the engine shares it, and a tree doubles.
pub(crate) fn doubled(n: usize, twice: &str) -> Program {
    let lets: String = (1..=n)
        .map(|i| format!("let s{i} = {};", twice.replace('$', &format!("s{}", i - 1))))
        .collect();
    working("", &format!("let s0 = {{1}}; {lets} require s{n} == s{n};"))
}

const TWICE: [&str; 5] =
    ["[$, $]", "($, $)", "{0 -> $, 1 -> $}", "{($, 0), ($, 1)}", "[$].push($)"];

#[test]
fn values_that_double_in_size_run_out_of_copies() {
    for twice in TWICE {
        assert!(sleep_plan(&doubled(4, twice), ValueBounds::FixedPoint).is_ok(), "{twice}");
        // From 2^16 values up, all from as many small expressions as `n`.
        for n in [16, 17, 18, 40] {
            let plan = sleep_plan(&doubled(n, twice), ValueBounds::FixedPoint);
            assert_eq!(plan.err(), Some(Decline::TooComplex), "{n}: {twice}");
        }
    }
}

#[test]
fn a_choice_of_values_that_double_in_size_runs_out_of_copies() {
    // Each type has one value, which holds the one before twice.
    let choice = |n: usize| {
        let types: String =
            (1..=n).map(|i| format!("struct T{i} {{ x: T{0}, y: T{0} }}\n", i - 1)).collect();
        load(&format!(
            "struct T0 {{ x: 0..=0 }}
            {types}
            struct State {{ a: Bool, b: Bool }}
            impl State {{
                action init() -> State {{ State {{ a: false, b: false }} }}
                action a(self) -> State {{
                    require !self.a;
                    any v: T{n} {{ Self {{ ..self, a: v == v }} }}
                }}
                action b(self) -> State {{ require !self.b; Self {{ ..self, b: true }} }}
                action next(self) -> State {{ any {{ self.a(), self.b() }} }}
            }}
            model m {{ init = State::init; next = State::next; deadlock = false; }}"
        ))
    };
    assert!(sleep_plan(&choice(3), ValueBounds::FixedPoint).is_ok());
    assert!(sleep_plan(&choice(16), ValueBounds::FixedPoint).is_err());
}

#[test]
fn a_bound_that_doubles_in_size_is_given_up() {
    // The bounds don't follow that `n` stops `t`: they would hold 32 trees, the last of 2^32
    // values.
    let p = load(
        "type Tree = | Leaf | Node(Tree, Tree)
        struct State { t: Tree, n: 0..=2, b: Bool }
        impl State {
            action init() -> State { State { t: Leaf, n: 0, b: false } }
            action grow(self) -> State {
                require self.n < 2;
                Self { ..self, t: Node(self.t, self.t), n: self.n + 1 }
            }
            action b(self) -> State { require !self.b; Self { ..self, b: true } }
            action next(self) -> State { any { self.grow(), self.b() } }
        }
        model m { init = State::init; next = State::next; deadlock = false; }",
    );
    let plan = sleep_plan(&p, ValueBounds::FixedPoint).unwrap();
    assert_eq!(plan.footprints.bound(0), Some((false, None)), "`t` may be anything");
    holds(&p, &plan.footprints).unwrap();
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
