//! Liveness under fairness (RFD0006): after the safety search, each liveness part of a
//! property is checked on the graph the search found, in memory.
//!
//! A behavior of the model is a path through the graph, where every state may also step to
//! itself (a stutter), that satisfies the fairness. A part `P` is violated when some behavior
//! satisfies `!P`. The check builds a generalized Büchi automaton for `!P` by the tableau
//! construction of Gerth, Peled, Vardi and Wolper, searches the product of the graph and the
//! automaton with Tarjan's algorithm, and looks for a component that has a cycle, meets every
//! acceptance set, and satisfies the fairness:
//! - `weakly_fair(a)`: a state of the component where `a` isn't enabled, or a step in it that
//!   takes `a`;
//! - `strongly_fair(a)`: a step in it that takes `a`, or no state of it where `a` is enabled.
//!   A component that fails only this is searched again without the states where `a` is
//!   enabled (Emerson and Lei).
//!
//! It runs in steps: [`plan`] finds the predicates the parts and the fairness need, on one
//! thread. Workers check all potentially partial predicates in graph order ([`Job`]).
//! The product reads simple word comparisons on demand. For each part, [`PartSearch`] finds the components that
//! violate it if fair, the workers evaluate the fairness's predicates in those, and it looks
//! for a fair one.
//!
//! A step predicate in a temporal formula is TLA's `[P]_state` under `always`, which a stutter
//! satisfies, and `<<P>>_state` under `eventually`, which a stutter doesn't, as `always` of a
//! step is a step property (RFD0001). A step predicate under neither is an error, as in TLA+.
//! So every formula is insensitive to stuttering, and a lasso's stutters can be left out.
//!
//! The result is the same with any number of workers: the graph's states are numbered in the
//! search's order, their steps are sorted, an error is the one in the first state, and the
//! search runs in that order.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    ops::Range,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use rustc_hash::FxHashMap;
use spock_ir::FnId;

use crate::{
    code::{Compiled, Inst, Op2, Param},
    properties::{Fair, Formula, Live},
    rt::{Error, Heap},
    store::Store,
    vm::Vm,
    word::Word,
};

mod continuations;
pub(crate) use continuations::Continuations;

/// The states the search found and the steps between them, by the states' numbers.
pub(crate) struct Graph {
    /// Where each state's successors start in `succ`, and one past the last state's.
    start: Vec<u32>,
    /// Each state's successors, sorted, without the state itself: every state stutters.
    succ: Vec<u32>,
}

/// Builds a [`Graph`] a run of states at a time, as the search finishes each level, so the
/// steps it finds needn't all be kept until the end: only each state's successors, sorted and
/// without repeats or stutters.
pub(crate) struct GraphBuilder {
    start: Vec<u32>,
    succ: Vec<u32>,
    /// Whether the steps outgrew `u32` indices.
    full: bool,
}

impl Default for GraphBuilder {
    fn default() -> GraphBuilder {
        GraphBuilder::new()
    }
}

impl GraphBuilder {
    pub fn new() -> GraphBuilder {
        GraphBuilder { start: vec![0], succ: Vec::new(), full: false }
    }

    /// States added so far.
    pub fn states(&self) -> usize {
        self.start.len() - 1
    }

    /// Adds the next `n` states, numbered from [`GraphBuilder::states`] on, and `steps`, all
    /// from those states, given as pairs in any order, with repeats and stutters.
    ///
    /// The steps are bucketed by their source, a counting sort, and then each state's few
    /// successors are sorted, so it takes time linear in the steps rather than a sort of
    /// them all.
    pub fn add(&mut self, n: usize, steps: &[(u32, u32)]) {
        let base = self.states();
        let mut count = vec![0u32; n + 1];
        for &(s, t) in steps {
            if s != t {
                count[s as usize - base + 1] += 1;
            }
        }
        for s in 0..n {
            count[s + 1] += count[s];
        }
        let mut fill = count.clone();
        let mut succ = vec![0u32; count[n] as usize];
        for &(s, t) in steps {
            if s != t {
                let at = &mut fill[s as usize - base];
                succ[*at as usize] = t;
                *at += 1;
            }
        }
        for s in 0..n {
            let next = &mut succ[count[s] as usize..count[s + 1] as usize];
            next.sort_unstable();
            let first = self.succ.len();
            for &t in next.iter() {
                if self.succ.len() == first || self.succ[self.succ.len() - 1] != t {
                    self.succ.push(t);
                }
            }
            if self.succ.len() >= u32::MAX as usize {
                self.full = true;
            }
            self.start.push(self.succ.len() as u32);
        }
    }

    /// The graph, or none if its steps outgrew `u32` indices.
    pub fn finish(mut self) -> Option<Graph> {
        if self.full {
            return None;
        }
        self.succ.shrink_to_fit();
        self.start.shrink_to_fit();
        Some(Graph { start: self.start, succ: self.succ })
    }
}

/// A step of the graph: the index of a step in [`Graph::succ`], or a stutter.
pub(crate) const STUTTER: u32 = u32::MAX;

impl Graph {
    /// The graph of `states` states, numbered `0..states`, and `steps` between them, given
    /// as pairs in any order, with repeats and stutters.
    #[cfg(test)]
    pub fn new(states: usize, steps: &[(u32, u32)]) -> Graph {
        let mut graph = GraphBuilder::new();
        graph.add(states, steps);
        graph.finish().expect("fewer than 2^32 steps")
    }

    pub fn states(&self) -> usize {
        self.start.len() - 1
    }

    /// The non-stuttering successors, for the branching-time check.
    pub fn successors(&self, s: u32) -> &[u32] {
        &self.succ[self.edges(s)]
    }

    /// The same edges, reversed, for the backward CTL searches.
    pub fn reverse(&self) -> Graph {
        let n = self.states();
        let mut start = vec![0; n + 1];
        for &t in &self.succ {
            start[t as usize + 1] += 1;
        }
        for s in 0..n {
            start[s + 1] += start[s];
        }
        let mut fill = start.clone();
        let mut succ = vec![0; self.succ.len()];
        for s in 0..n as u32 {
            for &t in self.successors(s) {
                succ[fill[t as usize] as usize] = s;
                fill[t as usize] += 1;
            }
        }
        Graph { start, succ }
    }

    /// The steps of `s`, as indices of `succ`.
    pub(crate) fn edges(&self, s: u32) -> Range<usize> {
        self.start[s as usize] as usize..self.start[s as usize + 1] as usize
    }

    /// The states `s` steps to, each with its step, the stutter included, in order.
    pub(crate) fn steps(&self, s: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
        let edges = self.edges(s);
        let at = edges.start + self.succ[edges.clone()].partition_point(|t| *t < s);
        let step = |e: usize| (self.succ[e], e as u32);
        (edges.start..at)
            .map(step)
            .chain(std::iter::once((s, STUTTER)))
            .chain((at..edges.end).map(step))
    }

    /// Resume [`Graph::steps`] at step `k`. After the first step, `previous` is the
    /// target of step `k - 1`, even when the automaton rejected it. The targets are
    /// sorted, so it tells us whether the walk already passed the implicit stutter.
    fn step(&self, s: u32, k: u32, previous: u32) -> Option<(u32, u32)> {
        let edges = self.edges(s);
        let k = k as usize;
        if k > edges.len() {
            return None;
        }
        let passed = k != 0 && previous >= s;
        let e = edges.start + k - usize::from(passed);
        if !passed && (e == edges.end || self.succ[e] > s) {
            Some((s, STUTTER))
        } else {
            Some((self.succ[e], e as u32))
        }
    }
}

/// A behavior that violates a part: `states` from an initial state, the last of which steps
/// back to `states[back_to]` forever.
pub(crate) struct Lasso {
    pub name: String,
    pub states: Vec<u32>,
    pub back_to: usize,
}

/// A predicate to evaluate on every state or step: `f` with its arguments after the states.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Pred {
    pub f: FnId,
    pub args: Vec<Word>,
}

/// An atom of a formula: a predicate of a state, or of a step, by its index in [`Plan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Atom {
    pub step: bool,
    pub pred: u32,
}

/// What planning needs from the search, to evaluate the domains of binders.
pub(crate) struct Env<'a, 'c, 's> {
    pub params: &'c HashMap<FnId, Param>,
    pub store: &'s Store,
    pub heap: &'a mut Heap<'s>,
    pub vm: &'a mut Vm<'c, 's>,
    /// The words of any state: a domain reads none.
    pub any: &'a [Word],
}

/// What the check evaluates, and how it searches.
pub(crate) struct Plan {
    parts: Vec<Part>,
    /// The predicates of a state, and of a step, each with what to say if it fails.
    states: Vec<(Pred, String)>,
    steps: Vec<(Pred, String)>,
    /// The predicates the parts' formulas use, by index.
    formula_states: Vec<u32>,
    formula_steps: Vec<u32>,
}

/// A part of a property, as the automaton of the behaviors that violate it.
struct Part {
    /// Original index in Live::properties, before splitting conjunctions and quantifiers.
    owner: usize,
    name: String,
    automaton: Automaton,
    /// The first clauses are common to every part. The rest already have formula labels.
    model_clauses: usize,
    /// Model fairness plus any fairness conjuncts extracted from the negated property.
    fair: Vec<FairInstance>,
}

/// A fairness, for one combination of its binders, by its predicates.
#[derive(Clone)]
pub(crate) struct FairInstance {
    pub strong: bool,
    /// The state predicate; holds when the action is enabled if `enabled_positive`, or when
    /// disabled if `!enabled_positive`.
    pub enabled: u32,
    pub enabled_positive: bool,
    /// The step predicate: the step is such a step of the action.
    pub taken: u32,
    pub taken_positive: bool,
}

/// Builds a [`Plan`]: the predicates found so far, and which property they are for.
#[derive(Default)]
pub(crate) struct Planner {
    pub states: Vec<(Pred, String)>,
    pub steps: Vec<(Pred, String)>,
    ids: HashMap<(bool, Pred), u32>,
    pub what: String,
    /// Whether the atoms are of a part's formula, and those that are.
    pub formula: bool,
    pub formula_states: BTreeSet<u32>,
    pub formula_steps: BTreeSet<u32>,
}

impl Planner {
    pub(crate) fn for_formula(what: String) -> Self {
        Self { what, formula: true, ..Self::default() }
    }

    pub(crate) fn atom(&mut self, f: FnId, step: bool, args: &[Word]) -> Atom {
        let pred = Pred { f, args: args.to_vec() };
        let list = if step { &mut self.steps } else { &mut self.states };
        let next = list.len() as u32;
        let pred = *self.ids.entry((step, pred.clone())).or_insert_with(|| {
            list.push((pred, self.what.clone()));
            next
        });
        if self.formula {
            if step { &mut self.formula_steps } else { &mut self.formula_states }.insert(pred);
        }
        Atom { step, pred }
    }
}

/// Instantiate the model clauses (including quantified actions) for either path logic.
pub(crate) fn model_fairness(
    clauses: &[Fair],
    planner: &mut Planner,
    env: &mut Env,
) -> Result<Vec<FairInstance>, Error> {
    planner.what = "the fairness".to_owned();
    let mut fair = Vec::new();
    for f in clauses {
        let mut args = vec![Word::ABSENT; f.locals];
        let mut all = Vec::new();
        combinations(&f.binders, &mut args, env, &mut all)?;
        for args in all {
            let enabled = planner.atom(f.enabled, false, &args).pred;
            let taken = planner.atom(f.taken, true, &args).pred;
            fair.push(FairInstance {
                strong: f.strong,
                enabled,
                enabled_positive: true,
                taken,
                taken_positive: true,
            });
        }
    }
    Ok(fair)
}

/// The plan for checking `live`: its parts, in order, and the predicates they need.
pub(crate) fn plan(live: &Live, env: &mut Env) -> Result<Plan, Error> {
    let mut planner = Planner::default();
    let fair = model_fairness(&live.fairness, &mut planner, env)?;
    let mut parts = Vec::new();
    planner.formula = true;
    for (owner, property) in live.properties.iter().enumerate() {
        planner.what = property.name.clone();
        let mut instances = Vec::new();
        let mut args = vec![Word::ABSENT; property.locals];
        let context = |e: Error| e.context(&property.name);
        for part in &property.parts {
            split(part, &mut args, env, &mut instances).map_err(context)?;
        }
        for (part, mut args) in instances {
            let negated = negate(part, &mut args, true, env, &mut planner).map_err(context)?;
            let (body, extracted) = extract_fairness(negated);
            let mut part_fair = fair.clone();
            part_fair.extend(extracted);
            let automaton = Automaton::new(&body).map_err(context)?;
            parts.push(Part {
                owner,
                name: property.name.clone(),
                automaton,
                model_clauses: fair.len(),
                fair: part_fair,
            });
        }
    }
    Ok(planner.finish(parts))
}

impl Planner {
    fn finish(self, parts: Vec<Part>) -> Plan {
        let Self { states, steps, formula_states, formula_steps, .. } = self;
        Plan {
            parts,
            states,
            steps,
            formula_states: formula_states.into_iter().collect(),
            formula_steps: formula_steps.into_iter().collect(),
        }
    }
}

/// A predicate-only plan for CTL and past safety. The workers use the same
/// evaluation as for LTL, but those checkers read the resulting state labels.
pub(crate) fn state_plan(predicates: &[(FnId, String)]) -> Plan {
    let states: Vec<_> = predicates
        .iter()
        .map(|(f, what)| (Pred { f: *f, args: Vec::new() }, what.clone()))
        .collect();
    let formula_states = (0..states.len() as u32).collect();
    Plan { parts: Vec::new(), states, steps: Vec::new(), formula_states, formula_steps: Vec::new() }
}

/// The elements of the set `domain` gives with `args`.
pub(crate) fn domain(env: &mut Env, f: FnId, args: &[Word]) -> Result<Vec<Word>, Error> {
    let param = env.params.get(&f).expect("every liveness function is compiled");
    let set = env.vm.value_with(env.heap, param, args, env.any, None)?;
    let mut buf = [Word::FALSE; 56];
    Ok(crate::rt::set_words(env.store, set, &mut buf).to_vec())
}

/// Every combination of the values of `binders`, each in `args`.
pub(crate) fn combinations(
    binders: &[(spock_ir::LocalId, FnId)],
    args: &mut Vec<Word>,
    env: &mut Env,
    out: &mut Vec<Vec<Word>>,
) -> Result<(), Error> {
    let Some(((local, d), rest)) = binders.split_first() else {
        out.push(args.clone());
        return Ok(());
    };
    let prev = args[local.index()];
    for value in domain(env, *d, args)? {
        args[local.index()] = value;
        combinations(rest, args, env, out)?;
    }
    args[local.index()] = prev;
    Ok(())
}

/// The parts that must hold, with their arguments: `formula` split at `&&` and `all`.
fn split<'f>(
    formula: &'f Formula,
    args: &mut Vec<Word>,
    env: &mut Env,
    out: &mut Vec<(&'f Formula, Vec<Word>)>,
) -> Result<(), Error> {
    match formula {
        Formula::And(parts) => {
            for part in parts {
                split(part, args, env, out)?;
            }
        }
        Formula::Quant { exists: false, local, domain: d, body } => {
            let prev = args[local.index()];
            for value in domain(env, *d, args)? {
                args[local.index()] = value;
                split(body, args, env, out)?;
            }
            args[local.index()] = prev;
        }
        _ => out.push((formula, args.clone())),
    }
    Ok(())
}

/// A formula in negation normal form, with `always` and `eventually`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Ltl {
    True,
    False,
    /// An atom, or its negation if not `positive`. A step atom under `always` or `eventually`
    /// is `stutter` on a stutter, whatever the atom says.
    Lit {
        atom: Atom,
        positive: bool,
        stutter: Option<bool>,
    },
    And(Vec<Ltl>),
    Or(Vec<Ltl>),
    Always(Box<Ltl>),
    Eventually(Box<Ltl>),
}

fn and(parts: Vec<Ltl>) -> Ltl {
    junction(parts, true)
}

fn or(parts: Vec<Ltl>) -> Ltl {
    junction(parts, false)
}

/// The conjunction (`all`) or disjunction of `parts`, flattened and without its units.
fn junction(parts: Vec<Ltl>, all: bool) -> Ltl {
    let (unit, zero) = if all { (Ltl::True, Ltl::False) } else { (Ltl::False, Ltl::True) };
    let mut out = Vec::new();
    for part in parts {
        match part {
            p if p == zero => return zero,
            p if p == unit => {}
            Ltl::And(ps) if all => out.extend(ps),
            Ltl::Or(ps) if !all => out.extend(ps),
            p => out.push(p),
        }
    }
    match out.len() {
        0 => unit,
        1 => out.pop().expect("one part"),
        // The negation of "some i recurs" is a finite conjunction of
        // eventually(always(!p_i)). Take the latest of the finitely many
        // cutoffs. One promise suffices, instead of a tableau branch for
        // each subset of promises. All atoms were already planned by nnf.
        _ if all
            && out
                .iter()
                .all(|p| matches!(p, Ltl::Eventually(q) if matches!(**q, Ltl::Always(_)))) =>
        {
            let bodies = out.into_iter().map(|p| {
                let Ltl::Eventually(q) = p else { unreachable!() };
                let Ltl::Always(body) = *q else { unreachable!() };
                *body
            });
            eventually(always(and(bodies.collect())))
        }
        _ if all => Ltl::And(out),
        _ => Ltl::Or(out),
    }
}

fn always(p: Ltl) -> Ltl {
    Ltl::Always(Box::new(p))
}

fn eventually(p: Ltl) -> Ltl {
    Ltl::Eventually(Box::new(p))
}

/// The temporal operator nearest a formula, once its negations are pushed to its atoms.
#[derive(Clone, Copy)]
enum Under {
    Nothing,
    Always,
    Eventually,
}

/// `formula` with `args`, or its negation if `negated`, in negation normal form, with its
/// binders expanded.
pub(crate) fn negate(
    formula: &Formula,
    args: &mut Vec<Word>,
    negated: bool,
    env: &mut Env,
    plan: &mut Planner,
) -> Result<Ltl, Error> {
    nnf(formula, args, negated, Under::Nothing, env, plan)
}

/// [`negate`], for a formula `under` a temporal operator.
fn nnf(
    formula: &Formula,
    args: &mut Vec<Word>,
    negated: bool,
    under: Under,
    env: &mut Env,
    plan: &mut Planner,
) -> Result<Ltl, Error> {
    let mut go = |f: &Formula, negated: bool, under: Under, args: &mut Vec<Word>, env: &mut Env| {
        nnf(f, args, negated, under, env, plan)
    };
    // `always(p)` and `eventually(p)`, negated, swap.
    let (boxed, diamond) = if negated {
        (Under::Eventually, Under::Always)
    } else {
        (Under::Always, Under::Eventually)
    };
    Ok(match formula {
        Formula::Atom { f, step } => {
            let stutter = match under {
                _ if !*step => None,
                // `Program::validate` rejects it, so only a program that wasn't validated
                // gets here.
                Under::Nothing => {
                    let message = "a step predicate in a temporal formula needs `always` or \
                                   `eventually` around it, as TLA+'s `[][A]_v` and `<><<A>>_v`";
                    return Err(Error::new(message));
                }
                Under::Always => Some(true),
                Under::Eventually => Some(false),
            };
            Ltl::Lit { atom: plan.atom(*f, *step, args), positive: !negated, stutter }
        }
        Formula::Not(p) => go(p, !negated, under, args, env)?,
        Formula::And(ps) | Formula::Or(ps) => {
            let parts =
                ps.iter().map(|p| go(p, negated, under, args, env)).collect::<Result<_, _>>()?;
            let all = matches!(formula, Formula::And(_)) != negated;
            junction(parts, all)
        }
        Formula::Implies(p, q) => {
            let (p, q) = (go(p, !negated, under, args, env)?, go(q, negated, under, args, env)?);
            if negated { and(vec![p, q]) } else { or(vec![p, q]) }
        }
        Formula::Always(p) => {
            let p = go(p, negated, boxed, args, env)?;
            if negated { eventually(p) } else { always(p) }
        }
        Formula::Eventually(p) => {
            let p = go(p, negated, diamond, args, env)?;
            if negated { always(p) } else { eventually(p) }
        }
        Formula::LeadsTo(p, q) => {
            if negated {
                // `eventually(p && always(!q))`.
                let p = go(p, false, Under::Eventually, args, env)?;
                let q = go(q, true, Under::Always, args, env)?;
                eventually(and(vec![p, always(q)]))
            } else {
                // `always(!p || eventually(q))`.
                let p = go(p, true, Under::Always, args, env)?;
                let q = go(q, false, Under::Eventually, args, env)?;
                always(or(vec![p, eventually(q)]))
            }
        }
        Formula::Quant { exists, local, domain: d, body } => {
            let values = domain(env, *d, args)?;
            let mut parts = Vec::with_capacity(values.len());
            let prev = args[local.index()];
            for value in values {
                args[local.index()] = value;
                parts.push(go(body, negated, under, args, env)?);
            }
            args[local.index()] = prev;
            junction(parts, *exists == negated)
        }
    })
}

/// A generalized Büchi automaton: each state's literals hold where the behavior is in it.
pub(crate) struct Automaton {
    pub initial: Vec<u32>,
    /// Each state's literals: an atom, and whether it holds.
    pub labels: Vec<Vec<Literal>>,
    /// Each state's successors, in order.
    pub next: Vec<Vec<u32>>,
    /// Each acceptance set, as a flag per state.
    pub accepting: Vec<Vec<bool>>,
}

/// Splits top-level `weakly_fair` / `strongly_fair` conjuncts out of a negated property so
/// they are checked on SCCs directly instead of expanding `2^k` tableau states.
pub(crate) fn extract_fairness(formula: Ltl) -> (Ltl, Vec<FairInstance>) {
    let mut extracted = Vec::new();
    let mut rest = Vec::new();
    let items = match formula {
        Ltl::And(ps) => ps,
        other => vec![other],
    };
    for item in items {
        if let Some(fair) = as_fair_instance(&item) {
            extracted.push(fair);
        } else {
            rest.push(item);
        }
    }
    (and(rest), extracted)
}

/// Recognizes the NNF of `weakly_fair(a)` (`always(eventually(L_s)) || always(eventually(L_t))`)
/// and `strongly_fair(a)` (`eventually(always(L_s)) || always(eventually(L_t))`), where `L_s` is
/// a state literal (representing "disabled") and `L_t` is a non-stutter step literal ("taken").
fn as_fair_instance(formula: &Ltl) -> Option<FairInstance> {
    let Ltl::Or(ps) = formula else { return None };
    let [a, b] = ps.as_slice() else { return None };
    let as_taken = |f: &Ltl| -> Option<(u32, bool)> {
        let Ltl::Always(inner) = f else { return None };
        let Ltl::Eventually(lit) = inner.as_ref() else { return None };
        match lit.as_ref() {
            Ltl::Lit { atom, positive, stutter: Some(false) } if atom.step => {
                Some((atom.pred, *positive))
            }
            _ => None,
        }
    };
    let as_disabled = |f: &Ltl| -> Option<(bool, u32, bool)> {
        match f {
            Ltl::Always(inner) => {
                let Ltl::Eventually(lit) = inner.as_ref() else { return None };
                match lit.as_ref() {
                    // `L_s` holds when disabled, so enabled is `!L_s` (`enabled_positive = !positive`).
                    Ltl::Lit { atom, positive, stutter: None } if !atom.step => {
                        Some((false, atom.pred, !*positive))
                    }
                    _ => None,
                }
            }
            Ltl::Eventually(inner) => {
                let Ltl::Always(lit) = inner.as_ref() else { return None };
                match lit.as_ref() {
                    Ltl::Lit { atom, positive, stutter: None } if !atom.step => {
                        Some((true, atom.pred, !*positive))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    };
    if let (Some((strong, enabled, enabled_positive)), Some((taken, taken_positive))) =
        (as_disabled(a), as_taken(b))
    {
        return Some(FairInstance { strong, enabled, enabled_positive, taken, taken_positive });
    }
    if let (Some((taken, taken_positive)), Some((strong, enabled, enabled_positive))) =
        (as_taken(a), as_disabled(b))
    {
        return Some(FairInstance { strong, enabled, enabled_positive, taken, taken_positive });
    }
    None
}

/// The most work the tableau construction does for one part of a property before it gives up:
/// the formulas in the sets of every node it expands, added up. A node's sets are counted before
/// it is made to wait, so this bounds the time, and the entries in the sets of all the nodes held
/// to a few times it. It is not a bound in bytes, and leaves out the property's own formulas and
/// the finished automaton's acceptance flags, one for each state and `eventually`, of which there
/// may be no more than this either. The work is exponential in the number of `eventually`s that
/// have to hold together: `exists n in 1..=k { always(eventually(..)) }` multiplies it about
/// 4.8 times per `k`, to 4.1 million units at 7, 99 million at 9 (1 s and 90 MB on an idle M4)
/// and 477 million at 10. The most any model in `specs/` takes is 4.1 million
/// (`replicated_log`), 33 times under this.
const MAX_TABLEAU_WORK: u64 = 1 << 27;

fn too_large(over: String) -> Error {
    Error::new(format!(
        "the automaton of this temporal property is too large to build ({over}). It is \
         exponential in the cases that must hold together, such as those of an `exists` over \
         `always(eventually(..))`: use fewer cases"
    ))
}

/// The work a tableau construction may do: the sizes of the nodes it has expanded, and of those
/// waiting, each of which it will expand unless it gives up. Together they stay within `limit`,
/// so it gives up as soon as it is certain to pass it.
struct Budget {
    limit: u64,
    spent: u64,
    waiting: u64,
}

impl Budget {
    fn new(limit: u64) -> Self {
        Budget { limit, spent: 0, waiting: 0 }
    }

    /// An error unless `more` units of nodes may still be made.
    fn room(&self, more: u64) -> Result<(), Error> {
        if more > self.limit.saturating_sub(self.spent + self.waiting) {
            return Err(too_large(format!("more than {} units of tableau work", self.limit)));
        }
        Ok(())
    }

    /// Puts `node` on `work`, to be expanded.
    fn push(&mut self, work: &mut Vec<Pending>, node: Pending) -> Result<(), Error> {
        let size = node.size();
        self.room(size)?;
        self.waiting += size;
        work.push(node);
        Ok(())
    }

    /// Takes the next node off `work` to expand it, with its size.
    fn pop(&mut self, work: &mut Vec<Pending>) -> Option<(Pending, u64)> {
        let node = work.pop()?;
        let size = node.size();
        self.waiting -= size;
        self.spent += size;
        Some((node, size))
    }
}

impl Automaton {
    /// The automaton of the behaviors that satisfy `formula`, by the tableau construction
    /// (Gerth, Peled, Vardi and Wolper, 1995), or an error if it is larger than
    /// [`MAX_TABLEAU_WORK`] allows (with a tighter ceiling on the wasm heap).
    pub(crate) fn new(formula: &Ltl) -> Result<Automaton, Error> {
        let limit = if cfg!(target_arch = "wasm32") { 1 << 24 } else { MAX_TABLEAU_WORK };
        Self::build(formula, limit)
    }

    fn build(formula: &Ltl, limit: u64) -> Result<Automaton, Error> {
        let mut budget = Budget::new(limit);
        Automaton::within(formula, &mut Tableau::default(), &mut budget)
    }

    fn within(formula: &Ltl, t: &mut Tableau, budget: &mut Budget) -> Result<Automaton, Error> {
        let root = t.id(formula);
        const INIT: u32 = u32::MAX;
        let mut work = Vec::new();
        let first = Pending {
            incoming: BTreeSet::from([INIT]),
            new: BTreeSet::from([root]),
            old: BTreeSet::new(),
            next: BTreeSet::new(),
        };
        budget.push(&mut work, first)?;
        let mut nodes: Vec<Pending> = Vec::new();
        let mut index: HashMap<(BTreeSet<u32>, BTreeSet<u32>), u32> = HashMap::new();
        while let Some((mut node, _)) = budget.pop(&mut work) {
            loop {
                let Some(f) = node.new.pop_first() else {
                    let key = (node.old.clone(), node.next.clone());
                    if let Some(&same) = index.get(&key) {
                        nodes[same as usize].incoming.extend(node.incoming);
                    } else {
                        let k = nodes.len() as u32;
                        let next = node.next.clone();
                        index.insert(key, k);
                        nodes.push(node);
                        let after = Pending {
                            incoming: BTreeSet::from([k]),
                            new: next,
                            old: BTreeSet::new(),
                            next: BTreeSet::new(),
                        };
                        budget.push(&mut work, after)?;
                    }
                    break;
                };
                // Consume literals in place. A wide conjunction should pay
                // for each pending literal once, without cloning the set per leaf.
                if !node.old.insert(f) {
                    continue;
                }
                let with = |node: &Pending, new: &[u32], next: &[u32]| {
                    let mut n = node.clone();
                    n.new.extend(new.iter().filter(|g| !node.old.contains(g)));
                    n.next.extend(next);
                    n
                };
                match &*Rc::clone(&t.forms[f as usize]) {
                    Ltl::False => break,
                    Ltl::True => continue,
                    &Ltl::Lit { atom, positive, stutter } => {
                        // A literal and its opposite can't both hold, except two of a step under
                        // `always`, on a stutter.
                        let clashes = |other: Option<bool>| {
                            let opposite = Ltl::Lit { atom, positive: !positive, stutter: other };
                            !(stutter == Some(true) && other == Some(true))
                                && t.ids.get(&opposite).is_some_and(|o| node.old.contains(o))
                        };
                        if [None, Some(false), Some(true)].into_iter().any(clashes) {
                            break;
                        }
                        continue;
                    }
                    Ltl::And(ps) => {
                        // An operand at a time, so that a conjunction too wide for the budget stops
                        // before all of it is taken in.
                        let mut all = with(&node, &[], &[]);
                        for p in ps {
                            let p = t.id(p);
                            if !node.old.contains(&p) && all.new.insert(p) {
                                budget.room(all.size())?;
                            }
                        }
                        budget.push(&mut work, all)?;
                        break;
                    }
                    Ltl::Or(ps) => {
                        // Each disjunct gets a copy of the node, no smaller than it, so look for
                        // room for them all before taking any in.
                        budget.room(node.size().saturating_mul(ps.len() as u64))?;
                        let ps: Vec<u32> = ps.iter().map(|p| t.id(p)).collect();
                        // Reversed, so the first disjunct is expanded first.
                        for p in ps.iter().rev() {
                            budget.push(&mut work, with(&node, &[*p], &[]))?;
                        }
                        break;
                    }
                    // `eventually(p)`: `p` now, or `eventually(p)` next.
                    Ltl::Eventually(p) => {
                        let p = t.id(p);
                        budget.push(&mut work, with(&node, &[p], &[]))?;
                        budget.push(&mut work, with(&node, &[], &[f]))?;
                        break;
                    }
                    // `always(p)`: `p` now, and `always(p)` next.
                    Ltl::Always(p) => {
                        let p = t.id(p);
                        budget.push(&mut work, with(&node, &[p], &[f]))?;
                        break;
                    }
                }
            }
        }
        let initial = (0..nodes.len() as u32)
            .filter(|k| nodes[*k as usize].incoming.contains(&INIT))
            .collect();
        let labels = nodes
            .iter()
            .map(|n| {
                let literal = |f: &u32| match &*t.forms[*f as usize] {
                    Ltl::Lit { atom, positive, stutter } => {
                        Some(Literal { atom: *atom, positive: *positive, stutter: *stutter })
                    }
                    _ => None,
                };
                n.old.iter().filter_map(literal).collect()
            })
            .collect();
        let mut next = vec![Vec::new(); nodes.len()];
        for (j, n) in nodes.iter().enumerate() {
            for &k in &n.incoming {
                if k != INIT {
                    next[k as usize].push(j as u32);
                }
            }
        }
        next.iter_mut().for_each(|n| n.sort_unstable());
        // A set for each `eventually(q)`: the states where it isn't promised, or `q` holds.
        let promises: Vec<(u32, u32)> = (0..t.forms.len() as u32)
            .filter_map(|f| match &*t.forms[f as usize] {
                // A clash can discard every pending branch containing f before
                // expanding it. An uninterned body means f was never expanded,
                // so no completed node can have this promise in its old set.
                Ltl::Eventually(q) => t.ids.get(&**q).map(|&body| (f, body)),
                _ => None,
            })
            .collect();
        // A flag for each state and promise, which can be far more than the work that found them.
        if (nodes.len() as u64).saturating_mul(promises.len() as u64) > budget.limit {
            return Err(too_large(format!(
                "more than {} acceptance flags: {} states by {} `eventually`s",
                budget.limit,
                nodes.len(),
                promises.len()
            )));
        }
        let accepting = promises
            .iter()
            .map(|(u, q)| nodes.iter().map(|n| !n.old.contains(u) || n.old.contains(q)).collect())
            .collect();
        Ok(Automaton { initial, labels, next, accepting })
    }
}

/// A literal of an automaton state: see [`Ltl::Lit`].
#[derive(Clone, Copy)]
pub(crate) struct Literal {
    pub atom: Atom,
    pub positive: bool,
    pub stutter: Option<bool>,
}

#[derive(Default)]
struct Tableau {
    /// Shared, so that expanding a formula doesn't copy it.
    forms: Vec<Rc<Ltl>>,
    ids: HashMap<Rc<Ltl>, u32>,
}

impl Tableau {
    fn id(&mut self, f: &Ltl) -> u32 {
        if let Some(id) = self.ids.get(f) {
            return *id;
        }
        let id = self.forms.len() as u32;
        let form = Rc::new(f.clone());
        self.forms.push(Rc::clone(&form));
        self.ids.insert(form, id);
        id
    }
}

#[derive(Clone)]
struct Pending {
    incoming: BTreeSet<u32>,
    new: BTreeSet<u32>,
    old: BTreeSet<u32>,
    next: BTreeSet<u32>,
}

impl Pending {
    /// The formulas in its sets: the work of expanding it.
    fn size(&self) -> u64 {
        (self.old.len() + self.new.len() + self.next.len()) as u64
    }
}

/// A formula label can be read on demand when its entire compiled entry
/// is a load, a word comparison, and a return. Both backends compare words
/// directly for Eq and Ne. Everything else keeps the full error-ordered pass.
enum Column {
    Packed(Vec<AtomicU64>),
    Compare { slot: usize, next: bool, value: Word, equal: bool },
}

impl Column {
    fn new(len: usize) -> Self {
        Self::Packed((0..len.div_ceil(64)).map(|_| AtomicU64::new(0)).collect())
    }

    fn comparison(p: &Pred, step: bool, compiled: &Compiled) -> Option<Self> {
        let param = compiled.params.get(&p.f)?;
        let code = &compiled.code;
        let [load, Inst::Op2 { op: op @ (Op2::Eq | Op2::Ne), dst, a, b }, Inst::Ret, ..] =
            &code.insts[code.pos(param.entry.at)..]
        else {
            return None;
        };
        let (field, slot, next) = match *load {
            Inst::LoadCur { dst, var } => (dst, var as usize, false),
            Inst::LoadNext { dst, var } if step => (dst, var as usize, true),
            _ => return None,
        };
        if slot >= compiled.vars || *dst != param.entry.result || param.params.len() != p.args.len()
        {
            return None;
        }
        let other = match (*a == field, *b == field) {
            (true, false) => b,
            (false, true) => a,
            _ => return None,
        };
        let value = match param.params.iter().position(|r| r == other) {
            Some(i) => p.args[i],
            None => {
                // Compiler::konst appends fresh registers in increasing order.
                // An unknown operand keeps the normal worker evaluation.
                let i = code.consts.binary_search_by_key(other, |(reg, _)| *reg).ok()?;
                code.consts[i].1
            }
        };
        Some(Self::Compare { slot, next, value, equal: *op == Op2::Eq })
    }

    fn packed(&self) -> &[AtomicU64] {
        let Self::Packed(bits) = self else { unreachable!("worker and CTL columns are packed") };
        bits
    }

    fn set_word(&self, word: usize, mask: u64) {
        self.packed()[word].fetch_or(mask, Ordering::Relaxed);
    }
}

/// The values of a plan's predicates on a graph, as the workers find them.
pub(crate) struct Eval {
    pub graph: Arc<Graph>,
    states: Vec<Pred>,
    steps: Vec<Pred>,
    /// What each predicate is for, to say where an error is: the states', then the steps'.
    what: Vec<String>,
    state_bits: Vec<Column>,
    step_bits: Vec<Column>,
}

/// The values of a plan's predicates on a graph.
pub(crate) struct Values<'e> {
    graph: &'e Graph,
    states: &'e [Column],
    steps: &'e [Column],
    read: Option<&'e dyn Fn(u32, usize) -> Word>,
}

impl Eval {
    pub fn new(plan: &Plan, graph: Arc<Graph>) -> Eval {
        Self::build(plan, graph, |_, _, _| None)
    }

    /// Only LTL formula predicates can use direct reads. Fairness jobs
    /// retain their candidate-specific demand, and coverage traces the VM.
    pub fn ltl(plan: &Plan, graph: Arc<Graph>, compiled: &Compiled) -> (Self, Option<Job>) {
        if crate::cov::enabled() {
            return (Self::new(plan, graph), Some(Job::formulas(plan)));
        }
        let mut states = Vec::new();
        let mut steps = Vec::new();
        let eval = Self::build(plan, graph, |p, step, id| {
            let (ids, eager) = if step {
                (&plan.formula_steps, &mut steps)
            } else {
                (&plan.formula_states, &mut states)
            };
            if ids.binary_search(&id).is_err() {
                return None;
            }
            let column = Column::comparison(p, step, compiled);
            if column.is_none() {
                eager.push(id);
            }
            column
        });
        let job = (!states.is_empty() || !steps.is_empty())
            .then(|| Job::new(Work::Formulas { states, steps }));
        (eval, job)
    }

    fn build(
        plan: &Plan,
        graph: Arc<Graph>,
        mut column: impl FnMut(&Pred, bool, u32) -> Option<Column>,
    ) -> Self {
        let (n, e) = (graph.states(), graph.succ.len());
        let what = plan.states.iter().chain(&plan.steps).map(|(_, what)| what.clone());
        Eval {
            states: plan.states.iter().map(|(p, _)| p.clone()).collect(),
            steps: plan.steps.iter().map(|(p, _)| p.clone()).collect(),
            what: what.collect(),
            state_bits: plan
                .states
                .iter()
                .enumerate()
                .map(|(i, (p, _))| column(p, false, i as u32).unwrap_or_else(|| Column::new(n)))
                .collect(),
            step_bits: plan
                .steps
                .iter()
                .enumerate()
                .map(|(i, (p, _))| column(p, true, i as u32).unwrap_or_else(|| Column::new(e)))
                .collect(),
            graph,
        }
    }

    /// The bits of predicate `k`: the states', then the steps', as in `what`.
    fn bits(&self, k: usize) -> &Column {
        match k.checked_sub(self.state_bits.len()) {
            None => &self.state_bits[k],
            Some(k) => &self.step_bits[k],
        }
    }

    /// The values found so far.
    pub fn values(&self) -> Values<'_> {
        Values { read: None, graph: &self.graph, states: &self.state_bits, steps: &self.step_bits }
    }
}

/// The bits a worker sets, kept a word for each predicate until it moves on to another
/// word. Workers claim neighbouring units, whose bits share words and cache lines, so setting
/// each bit on its own makes them fight over the lines.
pub(crate) struct LocalBits(Vec<(usize, u64)>);

impl LocalBits {
    pub fn new(eval: &Eval) -> LocalBits {
        LocalBits(vec![(0, 0); eval.what.len()])
    }

    /// Sets bit `i` of predicate `k`, as in [`Eval::bits`].
    fn set(&mut self, eval: &Eval, k: usize, i: usize) {
        let (word, mask) = (i / 64, 1 << (i % 64));
        let pending = &mut self.0[k];
        if pending.0 != word {
            if pending.1 != 0 {
                eval.bits(k).set_word(pending.0, pending.1);
            }
            *pending = (word, 0);
        }
        pending.1 |= mask;
    }

    /// Sets the bits kept, which the other workers and the check then see.
    pub fn flush(&mut self, eval: &Eval) {
        for (k, pending) in self.0.iter_mut().enumerate() {
            if pending.1 != 0 {
                eval.bits(k).set_word(pending.0, pending.1);
            }
            *pending = (0, 0);
        }
    }
}

/// What a job evaluates.
enum Work {
    /// The formulas' predicates on every state and step.
    Formulas { states: Vec<u32>, steps: Vec<u32> },
    /// The fairness's predicates on some states and steps: `(state, step)`.
    Fairness { states: Vec<u32>, steps: Vec<(u32, u32)>, enabled: Vec<u32>, taken: Vec<u32> },
}

/// Predicates for the workers to evaluate, a unit at a time: a state and its steps, or, for
/// the fairness, a state or a step.
pub(crate) struct Job {
    work: Work,
    claim: AtomicUsize,
    /// The first unit with an error: the units after it aren't needed.
    cut: AtomicUsize,
    error: Mutex<Option<(usize, Error)>>,
}

/// How many units a worker claims at a time.
const CLAIM: usize = 64;

impl Job {
    /// The formulas' predicates of `plan`, on every state and step.
    pub fn formulas(plan: &Plan) -> Job {
        let (states, steps) = (plan.formula_states.clone(), plan.formula_steps.clone());
        Job::new(Work::Formulas { states, steps })
    }

    fn new(work: Work) -> Job {
        Job {
            work,
            claim: AtomicUsize::new(0),
            cut: AtomicUsize::new(usize::MAX),
            error: Mutex::new(None),
        }
    }

    fn units(&self, eval: &Eval) -> usize {
        match &self.work {
            Work::Formulas { .. } => eval.graph.states(),
            Work::Fairness { states, steps, .. } => states.len() + steps.len(),
        }
    }

    /// The next units for a worker to evaluate, if any are left.
    pub fn claim(&self, eval: &Eval) -> Option<Range<usize>> {
        let n = self.units(eval);
        let start = self.claim.fetch_add(CLAIM, Ordering::Relaxed);
        (start < n && start <= self.cut.load(Ordering::Relaxed))
            .then(|| start..(start + CLAIM).min(n))
    }

    /// Stops the job, as at an error in its first unit.
    pub fn stop(&self) {
        self.cut.store(0, Ordering::Relaxed);
    }

    /// Evaluates unit `i`: `words` gives a state's words. The bits it sets are in `bits`
    /// until it is flushed.
    #[allow(clippy::too_many_arguments)]
    pub fn run<'s>(
        &self,
        i: usize,
        eval: &Eval,
        params: &HashMap<FnId, Param>,
        vm: &mut Vm<'_, 's>,
        heap: &mut Heap<'s>,
        words: &dyn Fn(u32) -> &'s [Word],
        bits: &mut LocalBits,
    ) {
        if i > self.cut.load(Ordering::Relaxed) {
            return;
        }
        let mut run = Run { eval, params, vm, heap, words, bits };
        let done = match &self.work {
            Work::Formulas { states, steps } => run.formulas(i as u32, states, steps),
            Work::Fairness { states: at, steps, enabled, taken } => match at.get(i) {
                Some(s) => run.states(*s, enabled),
                None => {
                    let (s, e) = steps[i - at.len()];
                    run.steps(s, e, taken)
                }
            },
        };
        if let Err((k, err)) = done {
            let err = err.context(&eval.what[k]);
            let mut error = self.error.lock().expect("the error");
            if error.as_ref().is_none_or(|(first, _)| i < *first) {
                *error = Some((i, err));
            }
            self.cut.fetch_min(i, Ordering::Relaxed);
        }
    }

    /// The error in the first unit that has one, once the workers are done.
    pub fn error(&self) -> Option<Error> {
        self.error.lock().expect("the error").take().map(|(_, err)| err)
    }
}

/// A worker evaluating predicates. An error comes with what it is for.
struct Run<'r, 'c, 's> {
    eval: &'r Eval,
    params: &'r HashMap<FnId, Param>,
    vm: &'r mut Vm<'c, 's>,
    heap: &'r mut Heap<'s>,
    words: &'r dyn Fn(u32) -> &'s [Word],
    bits: &'r mut LocalBits,
}

impl Run<'_, '_, '_> {
    fn value(&mut self, p: &Pred, cur: u32, next: Option<u32>) -> Result<bool, Error> {
        let param = self.params.get(&p.f).expect("every liveness function is compiled");
        let (cur, next) = ((self.words)(cur), next.map(|t| (self.words)(t)));
        let value = self.vm.value_with(self.heap, param, &p.args, cur, next)?;
        Ok(self.heap.as_bool(value))
    }

    fn states(&mut self, s: u32, preds: &[u32]) -> Result<(), (usize, Error)> {
        for &k in preds {
            let eval = self.eval;
            if self.value(&eval.states[k as usize], s, None).map_err(|e| (k as usize, e))? {
                self.bits.set(eval, k as usize, s as usize);
            }
        }
        Ok(())
    }

    fn steps(&mut self, s: u32, e: u32, preds: &[u32]) -> Result<(), (usize, Error)> {
        let eval = self.eval;
        let t = eval.graph.succ[e as usize];
        for &k in preds {
            let what = eval.states.len() + k as usize;
            if self.value(&eval.steps[k as usize], s, Some(t)).map_err(|e| (what, e))? {
                self.bits.set(eval, what, e as usize);
            }
        }
        Ok(())
    }

    fn formulas(&mut self, s: u32, states: &[u32], steps: &[u32]) -> Result<(), (usize, Error)> {
        let eval = self.eval;
        self.states(s, states)?;
        if steps.is_empty() {
            return Ok(());
        }
        for e in eval.graph.edges(s) {
            self.steps(s, e as u32, steps)?;
        }
        Ok(())
    }
}

impl<'e> Values<'e> {
    pub fn with_reader(mut self, read: &'e dyn Fn(u32, usize) -> Word) -> Self {
        self.read = Some(read);
        self
    }

    #[inline]
    fn label(&self, column: &Column, s: u32, index: usize) -> bool {
        match *column {
            Column::Packed(ref bits) => {
                bits[index / 64].load(Ordering::Relaxed) & (1 << (index % 64)) != 0
            }
            Column::Compare { slot, next, value, equal } => {
                let state = if next { self.graph.succ[index] } else { s };
                let read = self.read.expect("LTL state reader");
                (read(state, slot) == value) == equal
            }
        }
    }

    pub fn state(&self, predicate: u32, s: u32) -> bool {
        self.label(&self.states[predicate as usize], s, s as usize)
    }

    /// CTL needs a whole column. After workers flush their labels, load
    /// each packed word once and ignore the unused bits of the last word.
    pub fn state_mask(&self, predicate: u32) -> Vec<bool> {
        let mut mask = vec![false; self.graph.states()];
        for (chunk, word) in mask.chunks_mut(64).zip(self.states[predicate as usize].packed()) {
            let bits = word.load(Ordering::Relaxed);
            for (bit, value) in chunk.iter_mut().enumerate() {
                *value = bits & (1 << bit) != 0;
            }
        }
        mask
    }

    pub fn step(&self, predicate: u32, s: u32, e: u32) -> bool {
        self.label(&self.steps[predicate as usize], s, e as usize)
    }

    /// Whether literal `l` holds on state `s`, or its step `e`.
    fn literal(&self, l: &Literal, s: u32, e: u32) -> bool {
        match l.stutter {
            Some(value) if l.atom.step && e == STUTTER => value,
            _ => self.holds(l.atom, s, e) == l.positive,
        }
    }

    /// Whether `atom` holds on state `s`, or on its step `e`, which isn't a stutter.
    pub(crate) fn holds(&self, atom: Atom, s: u32, e: u32) -> bool {
        match (atom.step, e) {
            (false, _) => self.state(atom.pred, s),
            (true, STUTTER) => unreachable!("a stutter's value is its literal's"),
            (true, e) => self.step(atom.pred, s, e),
        }
    }
}

/// Within one plan every part uses the same model fairness predicates. Each
/// job runs to completion before the next part, or the check stops at its error.
/// Track scheduled inputs separately from their values: false is a result too.
#[derive(Default)]
pub(crate) struct FairCoverage {
    states: Vec<u64>,
    steps: Vec<u64>,
}

impl FairCoverage {
    fn new_state(&mut self, s: u32) -> bool {
        let word = &mut self.states[s as usize / 64];
        let mask = 1 << (s % 64);
        let new = *word & mask == 0;
        *word |= mask;
        new
    }

    /// Different products on the same states can admit different internal edges.
    fn new_edges(&mut self, edges: &mut [u64]) {
        self.steps.resize(edges.len(), 0);
        for (word, seen) in edges.iter_mut().zip(&mut self.steps) {
            *word &= !*seen;
            *seen |= *word;
        }
    }
}

/// The search for a behavior that violates a part of a plan.
pub(crate) struct PartSearch<'v> {
    name: &'v str,
    product: Product<'v>,
    model_clauses: usize,
    roots: Vec<u32>,
    /// The components that have a cycle that meets every acceptance set.
    candidates: Vec<Vec<u32>>,
}

impl<'v> PartSearch<'v> {
    /// Searches the product for part `k` of `plan`: what needs no fairness.
    pub fn new(plan: &'v Plan, k: usize, values: &'v Values<'v>, initial: &[u32]) -> Self {
        let part = &plan.parts[k];
        let mut product = Product::new(values, &part.automaton, &part.fair);
        let roots = product.roots(initial);
        let candidates = product.candidates(&roots);
        PartSearch {
            name: &part.name,
            product,
            model_clauses: part.model_clauses,
            roots,
            candidates,
        }
    }

    /// The fairness's predicates to evaluate in the candidates, if any.
    pub fn fairness(&self, mut seen: Option<&mut FairCoverage>) -> Option<Job> {
        // Extracted fairness was evaluated with the formula, including any errors.
        let fair = &self.product.fair[..self.model_clauses];
        if fair.is_empty() || self.candidates.is_empty() {
            return None;
        }
        let product = &self.product;
        let mut states: Vec<u32> =
            self.candidates.iter().flatten().map(|n| product.state(*n)).collect();
        states.sort_unstable();
        states.dedup();
        let steps = self.internal_steps(&states, seen.as_deref_mut());
        if let Some(seen) = seen {
            seen.states.resize(product.graph.states().div_ceil(64), 0);
            states.retain(|&s| seen.new_state(s));
            if states.is_empty() && steps.is_empty() {
                return None;
            }
        }
        let enabled = fair.iter().map(|f| f.enabled).collect();
        let taken = fair.iter().map(|f| f.taken).collect();
        Some(Job::new(Work::Fairness { states, steps, enabled, taken }))
    }

    /// Distinct non-stuttering graph edges internal to at least one accepting
    /// product component. Mark base edges directly: many product edges can
    /// represent a single step, especially when the tableau branches.
    fn internal_steps(&self, states: &[u32], seen: Option<&mut FairCoverage>) -> Vec<(u32, u32)> {
        // A singleton has only stutters as internal edges.
        if self.candidates.iter().all(|component| component.len() == 1) {
            return Vec::new();
        }
        let product = &self.product;
        let mut edges = vec![0u64; product.graph.succ.len().div_ceil(64)];
        let mut member = vec![false; product.nodes.len()];
        for component in self.candidates.iter().filter(|c| c.len() > 1) {
            for &n in component {
                member[n as usize] = true;
            }
            for &n in component {
                for (m, e) in product.successors(n) {
                    if e != STUTTER && member[m as usize] {
                        edges[e as usize / 64] |= 1 << (e % 64);
                    }
                }
            }
            for &n in component {
                member[n as usize] = false;
            }
        }

        if let Some(seen) = seen {
            seen.new_edges(&mut edges);
        }
        // Keep worker units in (state, edge) order for deterministic errors.
        let count = edges.iter().map(|word| word.count_ones() as usize).sum();
        if count == 0 {
            return Vec::new();
        }
        let mut steps = Vec::with_capacity(count);
        for &s in states {
            for e in product.graph.edges(s) {
                if edges[e / 64] & (1 << (e % 64)) != 0 {
                    steps.push((s, e as u32));
                }
            }
        }
        steps
    }

    /// The shortest behavior that violates the part, once the fairness's predicates are known.
    pub fn finish(mut self) -> Option<Lasso> {
        let candidates = std::mem::take(&mut self.candidates);
        // Strong fairness can split one candidate into several fair components.
        // DFS order among them says nothing about distance from the roots.
        let mut fair = Vec::new();
        for component in candidates {
            self.product.visit_fair(component, &mut |cycle| {
                fair.push(cycle);
                false
            });
        }
        let (states, back_to) = self.product.nearest(&self.roots, &fair)?;
        Some(Lasso { name: self.name.to_owned(), states, back_to })
    }
}

impl Plan {
    /// A violation already witnessed by stuttering forever at the first product root.
    /// BFS picks that root before all other ties, and a loop meeting every acceptance
    /// set there is exactly the cycle lasso construction would pick without fairness.
    /// Only use this for one witness: continuations need *all* accepting components.
    pub fn initial_stutter(&self, k: usize, values: &Values<'_>, initial: &[u32]) -> Option<Lasso> {
        let part = &self.parts[k];
        let automaton = &part.automaton;
        let s = *initial.first()?;
        let q = *automaton.initial.first()?;
        if part.fair.is_empty()
            && automaton.accepting.iter().all(|set| set[q as usize])
            && automaton.stutters(values, s, q)
        {
            Some(Lasso { name: part.name.clone(), states: vec![s], back_to: 0 })
        } else {
            None
        }
    }

    pub fn fair_coverage(&self) -> Option<FairCoverage> {
        (self.parts.len() > 1).then(FairCoverage::default)
    }

    pub fn part_owners(&self) -> impl Iterator<Item = usize> + '_ {
        self.parts.iter().map(|part| part.owner)
    }
}

impl Automaton {
    /// The only graph step back to the same state is the implicit stutter.
    fn stutters(&self, values: &Values<'_>, s: u32, q: u32) -> bool {
        self.next[q as usize].contains(&q)
            && self.labels[q as usize].iter().all(|l| values.literal(l, s, STUTTER))
    }
}

/// The product of the graph and an automaton, built as it is searched.
///
/// A node's successors are the steps of its state that its automaton state's literals allow,
/// to each next automaton state. A search reads them several times: to number the nodes, to
/// find the components, and for each component's fairness. They are kept while they are few
/// ([`Kept`]), and past that walked again wherever they are needed, in the same order: kept,
/// they were most of a liveness check's memory, 2.8 billion of them for one property of
/// bcast_folklore's `four` (22 GB, for 501,552 states), where a node and its walk take 20
/// bytes. Walking them makes that check a quarter to a half longer (RFD0006, The method).
struct Product<'v> {
    values: &'v Values<'v>,
    graph: &'v Graph,
    automaton: &'v Automaton,
    fair: &'v [FairInstance],
    /// Each node's graph state and automaton state.
    nodes: Vec<(u32, u32)>,
    /// The node of each graph state and automaton state.
    ids: Ids,
    /// Whether each node is expanded: every one of its successors is a node.
    expanded: Vec<bool>,
    /// The successors of the expanded nodes, while the product keeps them.
    kept: Option<Kept>,
    /// The most it keeps.
    most: usize,
}

/// The successors of the expanded nodes, kept: each with the graph's step to it, a node's
/// together. A product keeps them until an expansion takes them past [`kept_edges`], and
/// then lets them all go: how many there will be isn't known before they are made.
#[derive(Default)]
struct Kept {
    /// Each node's successors, once it is expanded, as a range of `succ`.
    ranges: Vec<(u32, u32)>,
    succ: Vec<(u32, u32)>,
}

impl Kept {
    /// Expanded node `n`'s successors.
    #[inline]
    fn of(&self, n: u32) -> &[(u32, u32)] {
        let (from, to) = self.ranges[n as usize];
        &self.succ[from as usize..to as usize]
    }
}

/// The most successors a product keeps, 8 bytes each: 1 GiB of them, and 16 MiB in wasm.
/// `SPOCK_LIVE_KEPT_EDGES` gives another number: 0 to walk them always or a few to stop
/// keeping them mid-search, as `tests/live_edges.rs` does to compare the ways, or more on a
/// machine with memory to spare.
fn kept_edges() -> usize {
    const MOST: usize = if cfg!(target_family = "wasm") { 1 << 21 } else { 1 << 27 };
    let most = std::env::var("SPOCK_LIVE_KEPT_EDGES").ok().and_then(|n| n.parse().ok());
    // A range of them is two `u32`s.
    most.unwrap_or(MOST).min(u32::MAX as usize)
}

/// A node's successors, each with the graph's step to it: read where they are kept, or
/// walked again. What looks through many nodes' kept successors reads [`Kept::of`] instead:
/// a loop over this is one over a walk, which a loop over a slice shouldn't pay for.
enum Successors<'p, 'v> {
    Kept(std::slice::Iter<'p, (u32, u32)>),
    Walked { product: &'p Product<'v>, n: u32, at: Cursor },
}

impl Iterator for Successors<'_, '_> {
    type Item = (u32, u32);

    #[inline]
    fn next(&mut self) -> Option<(u32, u32)> {
        match self {
            Successors::Kept(kept) => kept.next().copied(),
            Successors::Walked { product, n, at } => product.next(*n, at),
        }
    }
}

const NONE: u32 = u32::MAX;

/// The most pairs of a graph state and an automaton state [`Ids`] keeps in a table, 4 bytes
/// each: 1 GiB of it, and 16 MiB in wasm. Past that, it keeps the pairs the search reaches in
/// a map, which is slower to look up.
const DENSE_IDS: usize = if cfg!(target_family = "wasm") { 1 << 22 } else { 1 << 28 };

/// The node of each graph state `s` and automaton state `q`: by `s * states + q` in a table,
/// or in a map when the table would be large.
enum Ids {
    Dense(Vec<u32>),
    Sparse(FxHashMap<u64, u32>),
}

/// Where a walk through a node's successors is: at the `k`th step of its state (its stutter
/// among them, in order), to `t` by step `e`, and the `r`th automaton state after it, where
/// `r` is 0 until the step is known to be allowed. Through successors that are kept
/// ([`Kept`]), it is at the `k`th of them, and ends at the `r`th.
#[derive(Clone, Copy)]
struct Cursor {
    k: u32,
    r: u32,
    t: u32,
    e: u32,
}

/// A walk from a node's first successor.
const FIRST: Cursor = Cursor { k: 0, r: 0, t: 0, e: 0 };

/// A walk that has no successors left.
const DONE: Cursor = Cursor { k: u32::MAX, r: 0, t: 0, e: 0 };

impl<'v> Product<'v> {
    fn new(values: &'v Values<'v>, automaton: &'v Automaton, fair: &'v [FairInstance]) -> Self {
        let graph = values.graph;
        let most = kept_edges();
        Product {
            values,
            graph,
            automaton,
            fair,
            nodes: Vec::new(),
            ids: match graph.states().checked_mul(automaton.labels.len()) {
                Some(pairs) if pairs <= DENSE_IDS => Ids::Dense(vec![NONE; pairs]),
                _ => Ids::Sparse(FxHashMap::default()),
            },
            expanded: Vec::new(),
            kept: (most > 0).then(Kept::default),
            most,
        }
    }

    /// The node of graph state `s` and automaton state `q`, made if it is new.
    #[inline(always)]
    fn node(&mut self, s: u32, q: u32) -> u32 {
        let states = self.automaton.labels.len();
        let fresh = self.nodes.len() as u32;
        let id = match &mut self.ids {
            Ids::Dense(ids) => {
                let id = &mut ids[s as usize * states + q as usize];
                if *id == NONE {
                    *id = fresh;
                }
                *id
            }
            Ids::Sparse(ids) => {
                *ids.entry(u64::from(s) * states as u64 + u64::from(q)).or_insert(fresh)
            }
        };
        if id == fresh {
            self.nodes.push((s, q));
            self.expanded.push(false);
            if let Some(kept) = &mut self.kept {
                kept.ranges.push((0, 0));
            }
        }
        id
    }

    /// The node of graph state `s` and automaton state `q`, which is one: a successor of an
    /// expanded node.
    #[inline]
    fn id(&self, s: u32, q: u32) -> u32 {
        let states = self.automaton.labels.len();
        let id = match &self.ids {
            Ids::Dense(ids) => ids[s as usize * states + q as usize],
            Ids::Sparse(ids) => {
                ids.get(&(u64::from(s) * states as u64 + u64::from(q))).copied().unwrap_or(NONE)
            }
        };
        debug_assert_ne!(id, NONE, "a successor of an expanded node is a node");
        id
    }

    /// Whether node `n` has successors at all: whether its automaton state's literals on
    /// states hold on its state.
    #[inline(always)]
    fn open(&self, n: u32) -> bool {
        let (s, q) = self.nodes[n as usize];
        self.automaton.labels[q as usize]
            .iter()
            .all(|l| l.atom.step || self.values.literal(l, s, STUTTER))
    }

    /// A walk through expanded node `n`'s successors, from the first.
    fn cursor(&self, n: u32) -> Cursor {
        if let Some(kept) = &self.kept {
            let (from, to) = kept.ranges[n as usize];
            return Cursor { k: from, r: to, t: 0, e: 0 };
        }
        if self.open(n) { FIRST } else { DONE }
    }

    /// The successor of expanded node `n` at `at`, with the graph's step to it, and moves `at`
    /// past it.
    #[inline(always)]
    fn next(&self, n: u32, at: &mut Cursor) -> Option<(u32, u32)> {
        if let Some(kept) = &self.kept {
            if at.k == at.r {
                return None;
            }
            at.k += 1;
            return Some(kept.succ[at.k as usize - 1]);
        }
        let (t, r, e) = self.walk(n, at)?;
        Some((self.id(t, r), e))
    }

    /// The successor of node `n` at `at`, as its graph state, its automaton state and the
    /// graph's step to it, and moves `at` past it: the steps of `n`'s state that its automaton
    /// state's literals on steps allow, each to every next automaton state, in order. For a
    /// product that doesn't keep them.
    #[inline]
    fn walk(&self, n: u32, at: &mut Cursor) -> Option<(u32, u32, u32)> {
        let q = self.nodes[n as usize].1;
        if at.r != 0 {
            if let Some(&r) = self.automaton.next[q as usize].get(at.r as usize) {
                at.r += 1;
                return Some((at.t, r, at.e));
            }
            at.k += 1;
            at.r = 0;
        }
        self.next_step(n, at)
    }

    /// [`Product::walk`] from the start of step `at.k`: the first successor of the next step
    /// the literals on steps allow.
    fn next_step(&self, n: u32, at: &mut Cursor) -> Option<(u32, u32, u32)> {
        let (s, q) = self.nodes[n as usize];
        let label = &self.automaton.labels[q as usize];
        let &first = self.automaton.next[q as usize].first()?;
        loop {
            let (t, e) = self.graph.step(s, at.k, at.t)?;
            at.t = t;
            if label.iter().all(|l| !l.atom.step || self.values.literal(l, s, e)) {
                (at.e, at.r) = (e, 1);
                return Some((t, first, e));
            }
            at.k += 1;
        }
    }

    /// Expands node `n`, once: makes each of its successors a node, in order, so the nodes are
    /// numbered the same whether the successors are kept or walked again.
    ///
    /// If this takes the successors kept past the most the product keeps, it stops keeping
    /// them, and returns the range each expanded node's were at: a walk through kept
    /// successors that is under way has to go on as one that isn't ([`Product::rewalk`]).
    #[must_use]
    fn expand(&mut self, n: u32) -> Option<Vec<(u32, u32)>> {
        if self.expanded[n as usize] {
            return None;
        }
        let (s, q) = self.nodes[n as usize];
        let (graph, automaton) = (self.graph, self.automaton);
        let label = &automaton.labels[q as usize];
        let mut dropped = None;
        let from = self.kept.as_ref().map_or(0, |kept| kept.succ.len());
        if self.open(n) {
            for (t, e) in graph.steps(s) {
                if label.iter().all(|l| !l.atom.step || self.values.literal(l, s, e)) {
                    for &r in &automaton.next[q as usize] {
                        let m = self.node(t, r);
                        if let Some(kept) = &mut self.kept {
                            if kept.succ.len() == self.most {
                                // One push past the default limit can grow the buffer from
                                // 1 GiB to 2 GiB just to discard it at the end of this row.
                                // Only walks already in progress need their old ranges.
                                dropped = self.kept.take().map(|kept| kept.ranges);
                            } else {
                                kept.succ.push((m, e));
                            }
                        }
                    }
                }
            }
        }
        self.expanded[n as usize] = true;
        if let Some(kept) = &mut self.kept {
            // Both offsets are at most `most`, which fits a `u32`.
            kept.ranges[n as usize] = (from as u32, kept.succ.len() as u32);
        }
        dropped
    }

    /// The walk through expanded node `n`'s successors that has passed `passed` of them, for
    /// a product that doesn't keep them.
    fn rewalk(&self, n: u32, passed: u32) -> Cursor {
        debug_assert!(self.kept.is_none());
        let mut at = self.cursor(n);
        for _ in 0..passed {
            self.walk(n, &mut at);
        }
        at
    }

    /// The successors of expanded node `n`, each with the graph's step to it.
    #[inline]
    fn successors(&self, n: u32) -> Successors<'_, 'v> {
        debug_assert!(self.expanded[n as usize], "an expanded node");
        match &self.kept {
            Some(kept) => Successors::Kept(kept.of(n).iter()),
            None => Successors::Walked { product: self, n, at: self.cursor(n) },
        }
    }

    /// The successor of expanded node `n` at `at`, and moves `at` past it.
    #[inline(always)]
    fn successor_at(&self, n: u32, at: &mut Cursor) -> Option<u32> {
        self.next(n, at).map(|(m, _)| m)
    }

    /// The nodes of the initial states, with the automaton's initial states.
    fn roots(&mut self, initial: &[u32]) -> Vec<u32> {
        let mut roots = Vec::new();
        let automaton = self.automaton;
        for &s in initial {
            for &q in &automaton.initial {
                roots.push(self.node(s, q));
            }
        }
        roots
    }

    /// The components reachable from `roots` that have a cycle that meets every acceptance
    /// set, each sorted.
    fn candidates(&mut self, roots: &[u32]) -> Vec<Vec<u32>> {
        let mut marks = Marks::dense();
        let mut candidates = Vec::new();
        for &root in roots {
            if marks.get(root).is_none() {
                self.tarjan(root, None, &mut marks, &mut |_, component| {
                    candidates.push(component);
                    false
                });
            }
        }
        candidates
    }

    /// Whether `component`, sorted, has a cycle, and a node in every acceptance set. A
    /// component of two or more nodes has a cycle; one node has one if it steps to itself.
    fn accepting(&self, component: &[u32]) -> bool {
        let cycle = match component {
            [n] => self.loops(*n),
            _ => true,
        };
        let q = |n: &u32| self.nodes[*n as usize].1 as usize;
        cycle && self.automaton.accepting.iter().all(|set| component.iter().any(|n| set[q(n)]))
    }

    /// Whether expanded node `n` is one of its successors. The graph has no steps from a state
    /// to itself but the stutter, so only a stutter to the same automaton state can be.
    fn loops(&self, n: u32) -> bool {
        if let Some(kept) = &self.kept {
            return kept.of(n).iter().any(|(m, _)| *m == n);
        }
        let (s, q) = self.nodes[n as usize];
        self.automaton.stutters(self.values, s, q)
    }

    /// The lasso to the fair component nearest `roots`, if any. Tarjan's algorithm finds the
    /// components farthest from the roots first, so this looks at all.
    fn nearest(&self, roots: &[u32], fair: &[FairCycle]) -> Option<(Vec<u32>, usize)> {
        let of: HashMap<u32, usize> = fair
            .iter()
            .enumerate()
            .flat_map(|(k, cycle)| cycle.component.iter().map(move |n| (*n, k)))
            .collect();
        if of.is_empty() {
            return None;
        }
        // The path to the first fair node is also a shortest path to its
        // component. Keep it instead of running BFS again for that component.
        let prefix = self.path(roots, |n| of.contains_key(&n));
        let nearest = *prefix.last().expect("a node");
        let FairCycle { component } = &fair[of[&nearest]];
        Some(self.lasso(&prefix, component))
    }

    /// Tarjan's algorithm from `root`, within the sorted `within` if given, calling `emit` on
    /// each accepting component, sorted, until it returns true.
    fn tarjan(
        &mut self,
        root: u32,
        within: Option<&[u32]>,
        marks: &mut Marks,
        emit: &mut Emit<'_, Self>,
    ) -> bool {
        let inside = |m: u32| within.is_none_or(|w| w.binary_search(&m).is_ok());
        let mut stack: Vec<u32> = Vec::new();
        let mut calls: Vec<(u32, Cursor)> = Vec::new();
        marks.visit(root);
        // No walk is under way yet.
        let _ = self.expand(root);
        stack.push(root);
        calls.push((root, self.cursor(root)));
        while let Some((n, at)) = calls.last_mut() {
            let n = *n;
            let next = self.successor_at(n, at);
            match next {
                Some(m) if inside(m) => match marks.get(m) {
                    None => {
                        marks.visit(m);
                        if let Some(ranges) = self.expand(m) {
                            // The walks under way were through successors that are kept no
                            // longer: each goes on from as many as it had passed.
                            for (n, at) in &mut calls {
                                *at = self.rewalk(*n, at.k - ranges[*n as usize].0);
                            }
                        }
                        stack.push(m);
                        calls.push((m, self.cursor(m)));
                    }
                    Some(mark) if mark.on_stack => marks.lower(n, mark.index),
                    Some(_) => {}
                },
                Some(_) => {}
                None => {
                    calls.pop();
                    let mark = marks.get(n).expect("marked");
                    if let Some(&(parent, _)) = calls.last() {
                        marks.lower(parent, mark.low);
                    }
                    if mark.low == mark.index {
                        // Acyclic regions yield one singleton per node. Test its
                        // stutter and acceptance before allocating a component.
                        if stack.last() == Some(&n) {
                            stack.pop();
                            marks.leave(n);
                            if self.accepting(&[n]) && emit(self, vec![n]) {
                                return true;
                            }
                            continue;
                        }
                        let mut component = Vec::new();
                        loop {
                            let m = stack.pop().expect("on the stack");
                            marks.leave(m);
                            component.push(m);
                            if m == n {
                                break;
                            }
                        }
                        component.sort_unstable();
                        if self.accepting(&component) && emit(self, component) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// A single fair seed suffices for backward reachability. Each node in
    /// the original SCC can reach every fair subcomponent of it.
    fn fair_component(&mut self, component: Vec<u32>) -> Option<FairCycle> {
        let mut found = None;
        self.visit_fair(component, &mut |cycle| {
            found = Some(cycle);
            true
        });
        found
    }

    /// Visit fair subcomponents of an accepting SCC until the caller stops.
    /// Every recursive SCC must still contain a cycle meeting all acceptance sets.
    fn visit_fair(&mut self, component: Vec<u32>, emit: &mut dyn FnMut(FairCycle) -> bool) -> bool {
        if let [n] = component.as_slice() {
            // Only stutters stay at this node. They take no action, so weak
            // and strong fairness both require every action to be disabled.
            let s = self.state(*n);
            if self.fair.iter().any(|f| self.values.state(f.enabled, s) == f.enabled_positive) {
                return false;
            }
            return emit(FairCycle { component });
        }
        // Scan the component once. An internal step settles every clause
        // it takes. Only clauses still missing a witness need enabledness
        // checks or strong-fairness pruning, in their original order.
        let values = self.values;
        let mut pending: Vec<_> = self.fair.iter().collect();
        if !pending.is_empty() {
            for (n, _, e) in self.inside(&component) {
                if e == STUTTER {
                    continue;
                }
                pending.retain(|f| values.step(f.taken, self.state(n), e) != f.taken_positive);
                if pending.is_empty() {
                    break;
                }
            }
        }
        for instance in pending {
            let enabled = |n: &u32| {
                values.holds(Atom { step: false, pred: instance.enabled }, self.state(*n), STUTTER)
                    == instance.enabled_positive
            };
            if !component.iter().any(enabled) {
                continue;
            }
            if !instance.strong {
                if component.iter().all(enabled) {
                    return false;
                }
                continue;
            }
            // Strong fairness: a fair cycle must avoid every state where the action is enabled.
            let rest: Vec<u32> = component.iter().copied().filter(|n| !enabled(n)).collect();
            let mut marks = Marks::sparse();
            for &root in &rest {
                if marks.get(root).is_none()
                    && self.tarjan(root, Some(&rest), &mut marks, &mut |this, inner| {
                        this.visit_fair(inner, emit)
                    })
                {
                    return true;
                }
            }
            return false;
        }
        emit(FairCycle { component })
    }

    fn state(&self, n: u32) -> u32 {
        self.nodes[n as usize].0
    }

    /// The steps inside `component`, sorted: from a node of it to a node of it, with the
    /// graph's step.
    fn inside<'a>(&'a self, component: &'a [u32]) -> impl Iterator<Item = (u32, u32, u32)> + 'a {
        component
            .iter()
            .flat_map(move |&n| self.successors(n).map(move |(m, e)| (n, m, e)))
            .filter(move |(_, m, _)| component.binary_search(m).is_ok())
    }

    /// A shortest path from a root to `component`, then a cycle in it that meets every
    /// acceptance set and satisfies every fairness clause without forcing witnesses that the
    /// cycle already satisfies, as graph states without stutters, and the index the last steps
    /// back to.
    fn lasso(&self, prefix: &[u32], component: &[u32]) -> (Vec<u32>, usize) {
        let entry = *prefix.last().expect("a path to the component");
        let mut cycle_nodes = vec![entry];
        let mut cycle_edges: Vec<(u32, u32, u32)> = Vec::new();
        let values = self.values;

        let is_enabled = |instance: &FairInstance, n: u32| {
            values.holds(Atom { step: false, pred: instance.enabled }, self.state(n), STUTTER)
                == instance.enabled_positive
        };
        let is_taken = |instance: &FairInstance, n: u32, e: u32| {
            e != STUTTER
                && values.holds(Atom { step: true, pred: instance.taken }, self.state(n), e)
                    == instance.taken_positive
        };

        // 1. Acceptance sets (monotone): only extend if not already visited by the cycle so far.
        for set in &self.automaton.accepting {
            if !cycle_nodes.iter().any(|&n| set[self.nodes[n as usize].1 as usize]) {
                let at = *cycle_nodes.last().expect("a node");
                let (nodes, edges) = self
                    .walk_to_edge(at, component, |_, m, _| set[self.nodes[m as usize].1 as usize]);
                cycle_nodes.extend(nodes);
                cycle_edges.extend(edges);
            }
        }

        // 2. Weak fairness (monotone): satisfied by either a disabled state or a taken step.
        //    Skip if already satisfied; otherwise BFS to whichever witness is closer.
        for instance in self.fair.iter().filter(|f| !f.strong) {
            let satisfied = cycle_nodes.iter().any(|&n| !is_enabled(instance, n))
                || cycle_edges.iter().any(|&(n, _, e)| is_taken(instance, n, e));
            if !satisfied {
                let at = *cycle_nodes.last().expect("a node");
                let (nodes, edges) = self.walk_to_edge(at, component, |n, m, e| {
                    !is_enabled(instance, m) || is_taken(instance, n, e)
                });
                cycle_nodes.extend(nodes);
                cycle_edges.extend(edges);
            }
        }

        // 3. Close back to `entry` by at least one edge.
        let at = *cycle_nodes.last().expect("a node");
        if cycle_edges.is_empty() || at != entry {
            let (nodes, edges) = self.walk_to_edge(at, component, |_, m, _| m == entry);
            cycle_nodes.extend(nodes);
            cycle_edges.extend(edges);
        }

        // 4. Strong fairness (non-monotone: extending the cycle can touch an enabled state of
        //    another clause). Re-check until every strong clause holds; each extension permanently
        //    satisfies one clause by taking it, so this terminates within `|strong|` passes.
        loop {
            let mut extended = false;
            for instance in self.fair.iter().filter(|f| f.strong) {
                let enabled_in_cycle = cycle_nodes.iter().any(|&n| is_enabled(instance, n));
                if !enabled_in_cycle {
                    continue;
                }
                if cycle_edges.iter().any(|&(n, _, e)| is_taken(instance, n, e)) {
                    continue;
                }
                let at = *cycle_nodes.last().expect("a node");
                let (nodes, edges) =
                    self.walk_to_edge(at, component, |n, _, e| is_taken(instance, n, e));
                cycle_nodes.extend(nodes);
                cycle_edges.extend(edges);
                let now = *cycle_nodes.last().expect("a node");
                if now != entry {
                    let (back_nodes, back_edges) =
                        self.walk_to_edge(now, component, |_, m, _| m == entry);
                    cycle_nodes.extend(back_nodes);
                    cycle_edges.extend(back_edges);
                }
                extended = true;
            }
            if !extended {
                break;
            }
        }

        let mut states: Vec<u32> = Vec::new();
        for &n in prefix {
            if states.last() != Some(&self.state(n)) {
                states.push(self.state(n));
            }
        }
        let back_to = states.len() - 1;
        for &n in &cycle_nodes[1..] {
            if states.last() != Some(&self.state(n)) {
                states.push(self.state(n));
            }
        }
        // The cycle's last state steps back to the entry: drop it if it is the entry.
        if states.len() - 1 > back_to && states.last() == Some(&states[back_to]) {
            states.pop();
        }
        shortest(&mut states, back_to)
    }

    /// Shortest non-empty walk inside sorted `component` starting at `from` and ending with
    /// the first edge `(n, m, e)` that `accepts(n, m, e)` accepts.
    /// Returns `(nodes_after_from, edges)`.
    fn walk_to_edge(
        &self,
        from: u32,
        component: &[u32],
        accepts: impl Fn(u32, u32, u32) -> bool,
    ) -> (Vec<u32>, Vec<(u32, u32, u32)>) {
        let mut parent: HashMap<u32, (u32, u32)> = HashMap::new();
        let mut queue = VecDeque::new();
        parent.insert(from, (from, STUTTER));
        queue.push_back(from);
        while let Some(n) = queue.pop_front() {
            if !self.expanded[n as usize] {
                continue;
            }
            for (m, e) in self.successors(n) {
                if component.binary_search(&m).is_err() {
                    continue;
                }
                if accepts(n, m, e) {
                    let (mut nodes, mut edges) = reconstruct_walk(from, n, &parent);
                    nodes.push(m);
                    edges.push((n, m, e));
                    return (nodes, edges);
                }
                if let std::collections::hash_map::Entry::Vacant(slot) = parent.entry(m) {
                    slot.insert((n, e));
                    queue.push_back(m);
                }
            }
        }
        unreachable!("the target edge is in the strongly connected component")
    }

    /// A shortest path of expanded nodes from one of `from` to a node `to` accepts.
    fn path(&self, from: &[u32], to: impl Fn(u32) -> bool) -> Vec<u32> {
        let mut parent: HashMap<u32, u32> = HashMap::new();
        let mut queue = VecDeque::new();
        for &n in from {
            if parent.insert(n, n).is_none() {
                queue.push_back(n);
            }
        }
        while let Some(n) = queue.pop_front() {
            if to(n) {
                let mut path = vec![n];
                let mut at = n;
                while parent[&at] != at {
                    at = parent[&at];
                    path.push(at);
                }
                path.reverse();
                return path;
            }
            if !self.expanded[n as usize] {
                continue;
            }
            for (m, _) in self.successors(n) {
                if let std::collections::hash_map::Entry::Vacant(slot) = parent.entry(m) {
                    slot.insert(n);
                    queue.push_back(m);
                }
            }
        }
        unreachable!("the component is reachable, and strongly connected")
    }
}

/// Tarjan's bookkeeping for a node.
#[derive(Clone, Copy)]
struct Mark {
    index: u32,
    low: u32,
    on_stack: bool,
}

/// Tarjan's bookkeeping for every node, across the searches from each root: by node, or, for
/// the few nodes of a component searched again, in a map.
struct Marks {
    dense: Vec<Option<Mark>>,
    sparse: Option<HashMap<u32, Mark>>,
    counter: u32,
}

impl Marks {
    fn dense() -> Marks {
        Marks { dense: Vec::new(), sparse: None, counter: 0 }
    }

    fn sparse() -> Marks {
        Marks { dense: Vec::new(), sparse: Some(HashMap::new()), counter: 0 }
    }

    fn get(&self, n: u32) -> Option<Mark> {
        match &self.sparse {
            Some(marks) => marks.get(&n).copied(),
            None => self.dense.get(n as usize).copied().flatten(),
        }
    }

    fn mark(&mut self, n: u32) -> &mut Mark {
        match &mut self.sparse {
            Some(marks) => marks.get_mut(&n).expect("marked"),
            None => self.dense[n as usize].as_mut().expect("marked"),
        }
    }

    fn visit(&mut self, n: u32) {
        let index = self.counter;
        let mark = Mark { index, low: index, on_stack: true };
        self.counter += 1;
        match &mut self.sparse {
            Some(marks) => {
                marks.insert(n, mark);
            }
            None => {
                if self.dense.len() <= n as usize {
                    self.dense.resize(n as usize + 1, None);
                }
                self.dense[n as usize] = Some(mark);
            }
        }
    }

    fn lower(&mut self, n: u32, low: u32) {
        let mark = self.mark(n);
        mark.low = mark.low.min(low);
    }

    fn leave(&mut self, n: u32) {
        self.mark(n).on_stack = false;
    }
}

/// The shortest lasso for the same behavior as `states` stepping back to `states[back_to]`:
/// the loop without repeats, and as early as it can start.
pub(crate) fn shortest(states: &mut Vec<u32>, mut back_to: usize) -> (Vec<u32>, usize) {
    let cycle = &states[back_to..];
    let n = cycle.len();
    let period = (1..=n)
        .find(|p| n.is_multiple_of(*p) && (0..n).all(|i| cycle[i] == cycle[i % p]))
        .expect("a cycle is its own period");
    states.truncate(back_to + period);
    // `.. x, [c0 .. x]` is `.., [x, c0 ..]`.
    while back_to > 0 && states[back_to - 1] == *states.last().expect("a state") {
        states.pop();
        back_to -= 1;
    }
    (std::mem::take(states), back_to)
}

/// Reconstructs `(nodes_after_from, edges)` from `from` to `end` via a BFS parent map.
fn reconstruct_walk(
    from: u32,
    end: u32,
    parent: &HashMap<u32, (u32, u32)>,
) -> (Vec<u32>, Vec<(u32, u32, u32)>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut at = end;
    while at != from {
        let (prev, e) = parent[&at];
        nodes.push(at);
        edges.push((prev, at, e));
        at = prev;
    }
    nodes.reverse();
    edges.reverse();
    (nodes, edges)
}

/// What Tarjan's algorithm calls with each component: true stops it.
type Emit<'a, P> = dyn FnMut(&mut P, Vec<u32>) -> bool + 'a;

/// A component with a fair cycle that meets every acceptance set.
struct FairCycle {
    component: Vec<u32>,
}

/// Exported liveness predicate for external backends (e.g. `spock_gpu`): a function `f`
/// together with its decoded constant binder arguments (after the state/next parameters).
/// Unbound quantifier-local slots that the predicate never reads are `None`.
#[derive(Clone, Debug)]
pub struct LivePred {
    /// Used by a property, even if extracted as fairness or simplified away.
    /// Only predicates exclusive to model fairness can wait for candidate cycles.
    pub formula: bool,
    pub f: FnId,
    pub args: Vec<Option<crate::report::Value>>,
    pub label: String,
}

/// Exported automaton literal referencing a predicate in `LivePlan::states` or `LivePlan::steps`.
#[derive(Clone, Copy, Debug)]
pub struct LiveLiteral {
    pub step: bool,
    pub pred: u32,
    pub positive: bool,
    pub stutter: Option<bool>,
}

/// Exported generalized Büchi automaton for the negation of one liveness part.
#[derive(Clone, Debug)]
pub struct LiveAutomaton {
    pub initial: Vec<u32>,
    pub labels: Vec<Vec<LiveLiteral>>,
    pub next: Vec<Vec<u32>>,
    pub accepting: Vec<Vec<bool>>,
}

/// Exported fairness instance (weak or strong) referencing state/step predicates in `LivePlan`.
#[derive(Clone, Copy, Debug)]
pub struct LiveFair {
    pub strong: bool,
    pub enabled: u32,
    pub enabled_positive: bool,
    pub taken: u32,
    pub taken_positive: bool,
}

/// Exported liveness property part (negated GBA + fairness constraints).
#[derive(Clone, Debug)]
pub struct LivePart {
    pub name: String,
    pub automaton: LiveAutomaton,
    pub fair: Vec<LiveFair>,
}

/// Complete exported liveness plan (with decoded binder arguments) for GPU liveness checking.
#[derive(Clone, Debug)]
pub struct LivePlan {
    pub states: Vec<LivePred>,
    pub steps: Vec<LivePred>,
    pub parts: Vec<LivePart>,
}

impl Plan {
    /// Exports this liveness plan with decoded constant arguments for external backends.
    pub(crate) fn export(&self, program: &spock_ir::Program, store: &Store) -> LivePlan {
        let decode_pred =
            |(pred, label): &(Pred, String), state_params: usize, formula| -> LivePred {
                let f = &program.fns[pred.f.index()];
                let args = pred
                    .args
                    .iter()
                    .enumerate()
                    .map(|(i, &w)| {
                        if w == Word::ABSENT {
                            None
                        } else {
                            let ty = f.locals[state_params + i].ty;
                            Some(crate::report::decode(program, store, w, ty))
                        }
                    })
                    .collect();
                LivePred { formula, f: pred.f, args, label: label.clone() }
            };
        let decode = |preds: &[(Pred, String)], formula: &[u32], arity| {
            preds
                .iter()
                .enumerate()
                .map(|(i, p)| decode_pred(p, arity, formula.binary_search(&(i as u32)).is_ok()))
                .collect()
        };
        let states = decode(&self.states, &self.formula_states, 1);
        let steps = decode(&self.steps, &self.formula_steps, 2);
        let parts = self
            .parts
            .iter()
            .map(|part| LivePart {
                name: part.name.clone(),
                automaton: LiveAutomaton {
                    initial: part.automaton.initial.clone(),
                    labels: part
                        .automaton
                        .labels
                        .iter()
                        .map(|lits| {
                            lits.iter()
                                .map(|l| LiveLiteral {
                                    step: l.atom.step,
                                    pred: l.atom.pred,
                                    positive: l.positive,
                                    stutter: l.stutter,
                                })
                                .collect()
                        })
                        .collect(),
                    next: part.automaton.next.clone(),
                    accepting: part.automaton.accepting.clone(),
                },
                fair: part
                    .fair
                    .iter()
                    .map(|f| LiveFair {
                        strong: f.strong,
                        enabled: f.enabled,
                        enabled_positive: f.enabled_positive,
                        taken: f.taken,
                        taken_positive: f.taken_positive,
                    })
                    .collect(),
            })
            .collect();
        LivePlan { states, steps, parts }
    }
}

#[cfg(test)]
mod tests {
    use super::{Atom, Automaton, Budget, Graph, Ltl, Tableau, and, eventually, or};

    #[test]
    fn tableau_work_is_bounded_before_searching_the_graph() {
        use super::{Atom, Automaton, Ltl, and, eventually};

        let formula = and((0..4)
            .map(|pred| {
                eventually(Ltl::Lit {
                    atom: Atom { pred, step: false },
                    positive: true,
                    stutter: None,
                })
            })
            .collect());
        let Err(e) = Automaton::build(&formula, 128) else { panic!("expected a work limit") };
        assert!(e.message.contains("tableau"), "{e}");
        assert_eq!(Automaton::new(&formula).unwrap().accepting.len(), 4);

        // A single wide conjunction does not branch or copy its leaves.
        let wide = and((0..1024)
            .map(|pred| Ltl::Lit {
                atom: Atom { pred, step: false },
                positive: true,
                stutter: None,
            })
            .collect());
        assert!(Automaton::build(&wide, 2048).is_ok());
    }

    #[test]
    fn state_masks_match_individual_labels_across_word_boundaries() {
        use super::{Column, Values};

        for n in [0, 1, 63, 64, 65, 127, 128, 129] {
            let graph = Graph::new(n, &[]);
            let states = [Column::new(n), Column::new(n)];
            for i in 0..n.div_ceil(64) {
                states[1].set_word(i, 0xa507_80fd_912d_f803u64.rotate_left(i as u32));
            }
            let values = Values { read: None, graph: &graph, states: &states, steps: &[] };
            for pred in [0, 1] {
                let expected: Vec<_> = (0..n as u32).map(|s| values.state(pred, s)).collect();
                assert_eq!(values.state_mask(pred), expected);
            }
        }
    }

    #[test]
    fn direct_step_labels_read_only_the_requested_endpoint_and_skip_stutters() {
        use super::{Atom, Column, Literal, STUTTER, Values, Word};
        use std::cell::Cell;
        let graph = Graph::new(2, &[(1, 0)]);
        let steps = [true, false].map(|next| Column::Compare {
            slot: 3,
            next,
            value: Word::TRUE,
            equal: true,
        });
        let reads = Cell::new(0);
        let read = |s, slot| {
            assert_eq!(slot, 3);
            reads.set(reads.get() + 1);
            Word::bool(s == 1)
        };
        let values = Values { read: Some(&read), graph: &graph, states: &[], steps: &steps };
        let mut label =
            Literal { atom: Atom { step: true, pred: 0 }, positive: true, stutter: Some(true) };
        assert!(values.literal(&label, 1, STUTTER));
        assert_eq!(reads.get(), 0);
        assert!(!values.literal(&label, 1, 0));
        assert_eq!(reads.get(), 1);
        label.atom.pred = 1;
        assert!(values.literal(&label, 1, 0));
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn initial_stutter_agrees_with_search_and_requires_an_accepting_first_root() {
        use super::{
            Atom, Automaton, Column, FairInstance, Literal, Part, PartSearch, Planner, Values,
        };

        let graph = Graph::new(2, &[(0, 1), (1, 0)]);
        let states = [Column::new(2)];
        states[0].set_word(0, 2);
        let steps = [Column::new(2)];
        let values = Values { read: None, graph: &graph, states: &states, steps: &steps };
        let state = Literal { atom: Atom { step: false, pred: 0 }, positive: true, stutter: None };
        let step =
            Literal { atom: Atom { step: true, pred: 0 }, positive: false, stutter: Some(true) };
        let automaton = Automaton {
            initial: vec![0],
            labels: vec![vec![state, step]],
            next: vec![vec![0]],
            accepting: vec![vec![true], vec![true]],
        };
        let part =
            Part { name: "live".into(), owner: 0, automaton, model_clauses: 0, fair: vec![] };
        let mut plan = Planner::default().finish(vec![part]);
        let witness = plan.initial_stutter(0, &values, &[1, 0]).unwrap();
        let full = PartSearch::new(&plan, 0, &values, &[1, 0]).finish().unwrap();
        assert_eq!((witness.states, witness.back_to), (full.states, full.back_to));

        // A later root also has a zero-length prefix. Let BFS break ties.
        assert!(plan.initial_stutter(0, &values, &[0, 1]).is_none());
        let initial = &[1];
        plan.parts[0].automaton.labels[0][1].stutter = Some(false);
        assert!(plan.initial_stutter(0, &values, initial).is_none());
        plan.parts[0].automaton.labels[0][1].stutter = Some(true);
        plan.parts[0].automaton.accepting[1][0] = false;
        assert!(plan.initial_stutter(0, &values, initial).is_none());
        plan.parts[0].automaton.accepting[1][0] = true;
        plan.parts[0].automaton.next[0].clear();
        assert!(plan.initial_stutter(0, &values, initial).is_none());
        plan.parts[0].automaton.next[0].push(0);
        plan.parts[0].fair.push(FairInstance {
            strong: false,
            enabled: 0,
            enabled_positive: true,
            taken: 0,
            taken_positive: true,
        });
        assert!(plan.initial_stutter(0, &values, initial).is_none());
        assert!(PartSearch::new(&plan, 0, &values, initial).finish().is_none());
    }

    #[test]
    fn rewalking_filtered_steps_resumes_on_either_side_of_stutter() {
        use super::{Atom, Automaton, Column, Literal, Product, STUTTER, Values};

        let edges: Vec<_> = (0..4).flat_map(|s| (0..4).map(move |t| (s, t))).collect();
        let graph = Graph::new(5, &edges);
        for stutter in [false, true] {
            let step = Literal {
                atom: Atom { step: true, pred: 0 },
                positive: true,
                stutter: Some(stutter),
            };
            let automaton = Automaton {
                initial: vec![0],
                labels: vec![vec![step], vec![]],
                next: vec![vec![1, 0], vec![1]],
                accepting: vec![],
            };
            for mask in [0, 0x5a5, 0xfff] {
                let steps = [Column::new(graph.succ.len())];
                steps[0].set_word(0, mask);
                let values = Values { read: None, graph: &graph, states: &[], steps: &steps };
                let mut product = Product::new(&values, &automaton, &[]);
                product.kept = None;
                for s in 0..5 {
                    let n = product.node(s, 0);
                    let _ = product.expand(n);
                    let expected: Vec<_> = graph
                        .steps(s)
                        .filter(|&(_, e)| if e == STUTTER { stutter } else { values.step(0, s, e) })
                        .flat_map(|(t, e)| [(t, 1, e), (t, 0, e)])
                        .collect();
                    for passed in 0..=expected.len() {
                        let mut at = product.rewalk(n, passed as u32);
                        let remaining: Vec<_> =
                            std::iter::from_fn(|| product.walk(n, &mut at)).collect();
                        assert_eq!(remaining, &expected[passed..]);
                    }
                }
            }
        }
    }

    #[test]
    fn crossing_the_edge_limit_drops_storage_before_finishing_the_row() {
        use super::{Automaton, Kept, Product, Values};

        let graph = Graph::new(8, &[(0, 1), (0, 2), (0, 3), (1, 4), (1, 5), (1, 6), (1, 7)]);
        let values = Values { read: None, graph: &graph, states: &[], steps: &[] };
        let automaton = Automaton {
            initial: vec![0],
            labels: vec![vec![]],
            next: vec![vec![0]],
            accepting: vec![],
        };
        let mut product = Product::new(&values, &automaton, &[]);
        product.most = 4;
        product.kept = Some(Kept::default());
        let root = product.node(0, 0);
        assert!(product.expand(root).is_none());
        assert_eq!(product.kept.as_ref().unwrap().succ.len(), 4);

        // The stutter crosses the limit. New nodes from the rest of this row
        // must still be numbered, but must not need entries in the old ranges.
        let one = product.id(1, 0);
        let old = product.expand(one).unwrap();
        assert!(product.kept.is_none());
        assert_eq!(old.len(), 4);
        assert_eq!(old[root as usize], (0, 4));
        assert_eq!(product.successors(one).collect::<Vec<_>>(), graph.steps(1).collect::<Vec<_>>());
    }

    /// The graph `Graph::new` should build: every state's successors sorted and unique,
    /// without the state itself.
    fn obvious(states: usize, steps: &[(u32, u32)]) -> (Vec<u32>, Vec<u32>) {
        let mut start = vec![0];
        let mut succ = Vec::new();
        for s in 0..states as u32 {
            let mut next: Vec<u32> =
                steps.iter().filter(|(a, b)| *a == s && *b != s).map(|(_, b)| *b).collect();
            next.sort_unstable();
            next.dedup();
            succ.extend(next);
            start.push(succ.len() as u32);
        }
        (start, succ)
    }

    fn holds(pred: u32) -> Ltl {
        Ltl::Lit { atom: Atom { step: false, pred }, positive: true, stutter: None }
    }

    fn within(formula: &Ltl, t: &mut Tableau, budget: &mut Budget) -> Option<String> {
        Automaton::within(formula, t, budget).err().map(|error| error.message)
    }

    #[test]
    fn the_tableau_stops_at_its_limit_of_work() {
        // `eventually(p_i)` for seven cases that must all hold at independent instants (unlike
        // `eventually(always(p_i))`, which `junction` collapses to a single cutoff): ~24k units.
        let case = |pred| eventually(holds(pred));
        let formula = and((0..7).map(case).collect());
        let error = within(&formula, &mut Tableau::default(), &mut Budget::new(10_000));
        let error = error.expect("over the limit");
        assert!(error.contains("too large to build (more than 10000 units"), "{error}");
        assert!(Automaton::new(&formula).is_ok());
    }

    #[test]
    fn nodes_waiting_to_be_expanded_count_toward_the_limit() {
        // `all i in 0..10 { exists j in 0..100 { p(i, j) } }`: each disjunction leaves 99 copies
        // waiting while the next is expanded, far more than has been expanded by then.
        let cases = |i: u32| or((0..100).map(|j| holds(100 * i + j)).collect());
        let formula = and((0..10).map(cases).collect());
        let mut budget = Budget::new(5_000);
        assert!(within(&formula, &mut Tableau::default(), &mut budget).is_some());
        let Budget { spent, waiting, .. } = budget;
        assert!(spent + waiting <= 5_000, "{spent} expanded and {waiting} waiting");
    }

    #[test]
    fn a_junction_too_wide_for_the_limit_is_not_taken_in() {
        let operands = || (0..1_000).map(holds).collect();
        // The formula itself, and for a conjunction the operands that had room.
        for (formula, most) in [(or(operands()), 1), (and(operands()), 50)] {
            let mut t = Tableau::default();
            assert!(within(&formula, &mut t, &mut Budget::new(50)).is_some());
            assert!(t.forms.len() <= most, "{} formulas taken in", t.forms.len());
        }
    }

    #[test]
    fn the_acceptance_flags_have_the_same_limit() {
        // `eventually(exists i in 0..100 { eventually(p_i) })`: little work, but 101
        // `eventually`s by hundreds of states.
        let formula = eventually(or((0..100).map(|i| eventually(holds(i))).collect()));
        let mut budget = Budget::new(20_000);
        let error = within(&formula, &mut Tableau::default(), &mut budget).expect("too many");
        assert!(error.contains("acceptance flags: 402 states by 101"), "{error}");
        assert!(Automaton::new(&formula).is_ok());
    }

    #[test]
    fn a_graph_has_each_states_successors_sorted_once_without_stutters() {
        // A small generator, so the steps come in every order, with repeats and stutters,
        // and some states have none.
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as u32
        };
        for states in [1, 2, 5, 40] {
            for _ in 0..50 {
                let count = next(4 * states as u64 + 1) as usize;
                let steps: Vec<(u32, u32)> =
                    (0..count).map(|_| (next(states as u64), next(states as u64))).collect();
                let graph = Graph::new(states, &steps);
                assert_eq!((graph.start, graph.succ), obvious(states, &steps), "{steps:?}");
            }
        }
    }
}
