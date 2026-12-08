//! What a system owes when a test gives it no input (F0010, quiescence).
//!
//! A model with `driven` says which actions a test gives the system; the others it doesn't
//! hide are steps the system takes by itself. Its fairness then says which of those it must
//! take: a fairness of the system's own actions is its obligation, whatever the test does,
//! as in I/O automata, while a fairness of driven actions or of the environment's hidden
//! steps assumes the test or the network keeps going, which a test that waits doesn't.
//!
//! A system that certifies it is idle stays in one state forever unless the environment's
//! hidden steps move it. If some fairness of the system's own actions is enabled in every
//! state the run could be in, closed under hidden steps, every such future keeps that action
//! enabled and never takes it, which no fair behavior of the model does: the system owes a
//! step. A fairness that mixes the system's actions with driven or environment ones can't be
//! split without changing what it means, so a model with one can't be asked.

use rustc_hash::FxHashSet;
use spock_ir::{ActionId, Program};

use crate::{
    code::{Compiled, Param},
    live::{Env, combinations},
    properties::{Fair, fair},
    report::{Value, decode},
    rt::Heap,
    store::Store,
    vm::Vm,
    word::Word,
};

/// The system's fairness, lowered before the model is compiled: each with its fair action's
/// name and binders' types, for the obligations it gives.
pub(super) struct Lowered {
    fair: Vec<(Fair, String, Vec<spock_ir::Ty>)>,
}

/// Why a model can't say what a system owes, or the system's fairness lowered into
/// `program`, adding the functions to compile to `fns`.
pub(super) fn lower(
    program: &mut Program,
    fns: &mut Vec<(spock_ir::FnId, usize, usize)>,
) -> Result<Lowered, String> {
    let model = &program.model;
    let Some(driven) = &model.driven else {
        return Err("the model says no `driven`, so every step is an input and the system \
                    owes none: list the inputs a test gives, `driven = [State::submit]`"
            .to_owned());
    };
    let environment = environment(model);
    // Every action a step of a driven or environment action may be: a test's or the
    // environment's step even where the system's own actions call it too.
    let theirs: FxHashSet<ActionId> =
        driven.iter().chain(environment).flat_map(|&a| reached(program, a)).collect();
    let mut system = Vec::new();
    for fairness in &model.fairness {
        let name = named(program, fairness.action);
        let reached = reached(program, fairness.action);
        let others = reached.iter().any(|a| theirs.contains(a));
        // An action that takes steps of others (a closure, `work`, `next`) is whose they are;
        // one that takes none, and that no driven or environment action takes a step of, is
        // the system's.
        let own = reached
            .iter()
            .any(|a| !theirs.contains(a) && calls(program, *a).is_empty());
        match (own, others) {
            // The test's or the environment's: assumed, not owed.
            (false, _) => {}
            (true, false) => system.push(fairness.clone()),
            (true, true) => {
                return Err(format!(
                    "the fairness of {name} takes steps of the system's own actions and of \
                     driven or environment ones, so what the system owes can't be told: \
                     split it into a fairness of the system's actions and one of the others"
                ));
            }
        }
    }
    let fair = system
        .iter()
        .map(|f| {
            let name = named(program, f.action);
            let tys = f.locals.iter().map(|l| l.ty).collect();
            (fair(program, f, fns), name, tys)
        })
        .collect();
    Ok(Lowered { fair })
}

/// How an obligation names a fairness's action: its name, or for a closure (`|s| s.work()`,
/// which has none of its own) the actions it takes steps of, as `Jobs::work`.
fn named(program: &Program, action: ActionId) -> String {
    let own = &program.actions[action.index()];
    if !own.name.starts_with("action ") {
        return own.name.clone();
    }
    let mut called = Vec::new();
    own.body.visit(&mut |_| {}, &mut |a| {
        let name = &program.actions[a.index()].name;
        if !called.contains(name) {
            called.push(name.clone());
        }
    });
    if called.is_empty() { own.name.clone() } else { called.join(" or ") }
}

/// The model's hidden actions that are the environment's: all of them unless it says.
pub(super) fn environment(model: &spock_ir::Model) -> &[ActionId] {
    model.environment.as_deref().unwrap_or(&model.hidden)
}

/// The actions `action` calls.
fn calls(program: &Program, action: ActionId) -> Vec<ActionId> {
    let mut called = Vec::new();
    program.actions[action.index()].body.visit(&mut |_| {}, &mut |a| called.push(a));
    called
}

/// Every action a step of `action` may be, through the actions it calls: itself and those.
fn reached(program: &Program, action: ActionId) -> FxHashSet<ActionId> {
    let mut seen = FxHashSet::default();
    let mut todo = vec![action];
    while let Some(id) = todo.pop() {
        if seen.insert(id) {
            todo.extend(calls(program, id));
        }
    }
    seen
}

/// One fairness of the system's own actions, for one combination of its binders.
pub(super) struct Obligation {
    pub action: String,
    pub args: Vec<Value>,
    strong: bool,
    /// `fn(self, binders..) -> Bool`: whether the action has a step that changes the state.
    enabled: Param,
    /// `fn(self, next, binders..) -> Bool`: whether the step to `next` is such a step.
    taken: Param,
    words: Vec<Word>,
}

/// Each fairness of `lowered` for every combination of its binders, once the model is
/// compiled.
pub(super) fn obligations<'s>(
    lowered: Lowered,
    program: &Program,
    compiled: &Compiled,
    store: &'s Store,
    heap: &mut Heap<'s>,
) -> Result<Vec<Obligation>, String> {
    let mut vm = Vm::new(&compiled.code, compiled.vars);
    let any = vec![Word::FALSE; compiled.vars];
    let mut env = Env { params: &compiled.params, store, heap, vm: &mut vm, any: &any };
    let mut out = Vec::new();
    for (f, action, tys) in lowered.fair {
        let mut all = Vec::new();
        combinations(&f.binders, &mut vec![Word::FALSE; f.locals], &mut env, &mut all)
            .map_err(|e| e.message)?;
        let param = |id| compiled.params.get(id).expect("a fairness is compiled").clone();
        let (enabled, taken) = (param(&f.enabled), param(&f.taken));
        for words in all {
            let args = words.iter().zip(&tys).map(|(w, ty)| decode(program, store, *w, *ty));
            out.push(Obligation {
                action: action.clone(),
                args: args.collect(),
                strong: f.strong,
                enabled: enabled.clone(),
                taken: taken.clone(),
                words,
            });
        }
    }
    Ok(out)
}

/// Which of `obligations` are taken by the step from `cur` to `next`, by index.
pub(super) fn taken<'s>(
    obligations: &[Obligation],
    vm: &mut Vm<'_, 's>,
    heap: &mut Heap<'s>,
    cur: &[Word],
    next: &[Word],
) -> Result<Vec<bool>, crate::rt::Error> {
    obligations
        .iter()
        .map(|o| {
            let value = vm.value_with(heap, &o.taken, &o.words, cur, Some(next))?;
            Ok(heap.as_bool(value))
        })
        .collect()
}

/// The environment's steps from one state, as the fair-component search sees them: each
/// state's enabled obligations, and each step's taken ones.
pub(super) struct Graph {
    pub enabled: Vec<Vec<bool>>,
    /// From each state: the states it steps to, and which obligations each step takes.
    pub steps: Vec<Vec<(usize, Vec<bool>)>>,
}

impl Graph {
    /// Whether some behavior that stays in the graph forever, stuttering or stepping, meets
    /// every obligation: weak fairness by a state where it isn't enabled or a step of it in a
    /// component it stays in, strong by a step of it there or no state where it's enabled,
    /// else the component is searched again without the states where it is (Emerson and Lei,
    /// RFD0006's rule). Every state may stutter, so each is a component of its own too.
    pub fn fair_exists(&self, strong: &[bool]) -> bool {
        let mut todo = self.components(&vec![true; self.enabled.len()]);
        while let Some(comp) = todo.pop() {
            let inside = {
                let mut inside = vec![false; self.enabled.len()];
                comp.iter().for_each(|&s| inside[s] = true);
                inside
            };
            let taken = |k: usize| {
                comp.iter().any(|&s| self.steps[s].iter().any(|(t, by)| inside[*t] && by[k]))
            };
            let on = |k: usize| comp.iter().any(|&s| self.enabled[s][k]);
            let off = |k: usize| comp.iter().any(|&s| !self.enabled[s][k]);
            let weak_met = (0..strong.len()).filter(|&k| !strong[k]).all(|k| off(k) || taken(k));
            if !weak_met {
                continue;
            }
            match (0..strong.len()).find(|&k| strong[k] && !taken(k) && on(k)) {
                None => return true,
                Some(k) => {
                    let mut rest = inside;
                    comp.iter().filter(|&&s| self.enabled[s][k]).for_each(|&s| rest[s] = false);
                    todo.extend(self.components(&rest));
                }
            }
        }
        false
    }

    /// The strongly connected components of the states `within` (Tarjan, iterative).
    fn components(&self, within: &[bool]) -> Vec<Vec<usize>> {
        let n = self.enabled.len();
        let (mut index, mut low) = (vec![usize::MAX; n], vec![0; n]);
        let (mut on, mut stack, mut out, mut next) = (vec![false; n], Vec::new(), Vec::new(), 0);
        for root in (0..n).filter(|&v| within[v]) {
            if index[root] != usize::MAX {
                continue;
            }
            let mut calls = vec![(root, 0)];
            index[root] = next;
            low[root] = next;
            next += 1;
            stack.push(root);
            on[root] = true;
            while let Some(&(v, i)) = calls.last() {
                if let Some(&(w, _)) = self.steps[v].get(i) {
                    calls.last_mut().expect("a call").1 += 1;
                    if !within[w] {
                        continue;
                    }
                    if index[w] == usize::MAX {
                        index[w] = next;
                        low[w] = next;
                        next += 1;
                        stack.push(w);
                        on[w] = true;
                        calls.push((w, 0));
                    } else if on[w] {
                        low[v] = low[v].min(index[w]);
                    }
                    continue;
                }
                calls.pop();
                if let Some(&(parent, _)) = calls.last() {
                    low[parent] = low[parent].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut comp = Vec::new();
                    while let Some(w) = stack.pop() {
                        on[w] = false;
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    out.push(comp);
                }
            }
        }
        out
    }
}

/// Whether each of `obligations` is strong.
pub(super) fn strong(obligations: &[Obligation]) -> Vec<bool> {
    obligations.iter().map(|o| o.strong).collect()
}

/// Which of `obligations` are enabled in the state `slots`, by index.
pub(super) fn enabled<'s>(
    obligations: &[Obligation],
    vm: &mut Vm<'_, 's>,
    heap: &mut Heap<'s>,
    slots: &[Word],
) -> Result<Vec<bool>, crate::rt::Error> {
    obligations
        .iter()
        .map(|o| {
            let value = vm.value_with(heap, &o.enabled, &o.words, slots, None)?;
            Ok(heap.as_bool(value))
        })
        .collect()
}
