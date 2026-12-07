//! What a system owes when a test gives it no input (F0009, quiescence).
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
    /// `fn(self, binders..) -> Bool`: whether the action has a step that changes the state.
    enabled: Param,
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
        let enabled = compiled.params.get(&f.enabled).expect("a fairness is compiled").clone();
        for words in all {
            let args = words.iter().zip(&tys).map(|(w, ty)| decode(program, store, *w, *ty));
            let args = args.collect();
            out.push(Obligation { action: action.clone(), args, enabled: enabled.clone(), words });
        }
    }
    Ok(out)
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
