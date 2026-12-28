//! Regression tests for fairness and temporal quantifier scoping (#85, #86).

use spock_ir::{ExprKind, LocalId, Program, Step, Temporal};
use spock_types::load;

const BASE: &str = "
struct State { done: Bool }
impl State {
    action init() -> State { State { done: false } }
    action stay(self) -> State { self }
    action set(self, b: Bool) -> State { State { done: b } }
    action next(self) -> State {
        any {
            self.stay(),
            self.set(true),
        }
    }
}
";

fn load_model(extra: &str, model: &str) -> Result<Program, String> {
    let source = format!(
        "{BASE}\n{extra}\nmodel m {{\n    init = State::init;\n    next = State::next;\n    {model}\n}}"
    );
    load("fairness_scope.spock", &source, None).map_err(|e| e.message)
}

fn bind_call(step: &Step) -> (spock_ir::ActionId, Vec<LocalId>) {
    match step {
        Step::Bind { action, args, .. } => {
            let locals = args
                .iter()
                .map(|a| match a.kind {
                    ExprKind::Local(id) => id,
                    ref other => panic!("expected local arg in bind, got {other:?}"),
                })
                .collect();
            (*action, locals)
        }
        other => panic!("expected Step::Bind, got {other:?}"),
    }
}

#[test]
fn fairness_action_param_shadows_outer_quantifier_binder() {
    let shadowed = load_model(
        "",
        "fairness = [all s in { State { done: true } } { weakly_fair(fn(s: State) { s.stay() }) }];",
    )
    .unwrap();
    let renamed = load_model(
        "",
        "fairness = [all s in { State { done: true } } { weakly_fair(fn(t: State) { t.stay() }) }];",
    )
    .unwrap();

    assert_eq!(shadowed.model.fairness.len(), 1);
    assert_eq!(renamed.model.fairness.len(), 1);

    let f_shadowed = &shadowed.model.fairness[0];
    let f_renamed = &renamed.model.fairness[0];
    assert!(f_shadowed.args.is_empty(), "shadowed state param must not capture outer `s`");
    assert!(f_renamed.args.is_empty());

    let a_shadowed = &shadowed.actions[f_shadowed.action.index()];
    let a_renamed = &renamed.actions[f_renamed.action.index()];
    assert_eq!(a_shadowed.params, 1);
    assert_eq!(a_renamed.params, 1);
    assert_eq!(bind_call(&a_shadowed.body), bind_call(&a_renamed.body));
    assert_eq!(bind_call(&a_shadowed.body).1, vec![LocalId(0)]);
}

#[test]
fn strongly_fair_and_different_outer_type_shadow_cleanly() {
    let prog = load_model(
        "",
        "fairness = [all s in { true } { strongly_fair(fn(s: State) { s.stay() }) }];",
    )
    .unwrap();
    let f = &prog.model.fairness[0];
    assert!(f.strong);
    assert!(f.args.is_empty());
    let action = &prog.actions[f.action.index()];
    assert_eq!(action.params, 1);
    assert_eq!(bind_call(&action.body).1, vec![LocalId(0)]);
}

#[test]
fn fairness_action_shadows_state_param_while_capturing_other_binders() {
    let prog = load_model(
        "",
        "fairness = [all s in { State { done: true } }, b in { true, false } { \
            weakly_fair(fn(s: State) { s.set(b) }) \
        }];",
    )
    .unwrap();
    let f = &prog.model.fairness[0];
    assert_eq!(f.binders.len(), 2);
    assert_eq!(f.args.len(), 1, "only `b` should be captured, not shadowed `s`");
    let captured_b = match f.args[0].kind {
        ExprKind::Local(id) => id,
        ref other => panic!("expected Local for captured `b`, got {other:?}"),
    };
    assert_eq!(captured_b, f.binders[1].0);

    let action = &prog.actions[f.action.index()];
    assert_eq!(action.params, 2);
    // Receiver `s` is LocalId(0) (state param); argument `b` is LocalId(1) (capture).
    assert_eq!(bind_call(&action.body).1, vec![LocalId(0), LocalId(1)]);
}

#[test]
fn fairness_changes_closure_param_shadows_outer_quantifier_binder() {
    let shadowed = load_model(
        "",
        "fairness = [all s in { State { done: true } } { \
            weakly_fair(fn(s: State) { s.stay() }, changes: fn(s: State) { s.done }) \
        }];",
    )
    .unwrap();
    let renamed = load_model(
        "",
        "fairness = [all s in { State { done: true } } { \
            weakly_fair(fn(t: State) { t.stay() }, changes: fn(t: State) { t.done }) \
        }];",
    )
    .unwrap();

    let view_shadowed = &shadowed.fns[shadowed.model.fairness[0].changes.unwrap().index()];
    let view_renamed = &renamed.fns[renamed.model.fairness[0].changes.unwrap().index()];
    assert_eq!(view_shadowed.params, 1);
    assert_eq!(view_renamed.params, 1);
    match (&view_shadowed.body.kind, &view_renamed.body.kind) {
        (ExprKind::Field(a, fa), ExprKind::Field(b, fb)) => {
            assert_eq!(fa, fb);
            assert!(matches!(a.kind, ExprKind::Local(LocalId(0))));
            assert!(matches!(b.kind, ExprKind::Local(LocalId(0))));
        }
        other => panic!("expected field access on state param, got {other:?}"),
    }
}

#[test]
fn temporal_predicate_closure_param_shadows_outer_quantifier_binder() {
    let shadowed = load_model(
        "",
        "properties = [all s in { State { done: true } } { always(fn(s: State) { s.done }) }];",
    )
    .unwrap();
    let renamed = load_model(
        "",
        "properties = [all s in { State { done: true } } { always(fn(t: State) { t.done }) }];",
    )
    .unwrap();

    let extract = |p: &Program| match &p.model.properties[0].formula {
        Temporal::All(_, _, inner) => match inner.as_ref() {
            Temporal::Always(pred) => match pred.as_ref() {
                Temporal::State(fn_id, args) => (*fn_id, args.clone()),
                other => panic!("expected Temporal::State, got {other:?}"),
            },
            other => panic!("expected Temporal::Always, got {other:?}"),
        },
        other => panic!("expected Temporal::All, got {other:?}"),
    };

    let (fn_s, args_s) = extract(&shadowed);
    let (fn_t, args_t) = extract(&renamed);
    assert!(args_s.is_empty(), "shadowed predicate param must not capture outer `s`");
    assert!(args_t.is_empty());

    let f_s = &shadowed.fns[fn_s.index()];
    let f_t = &renamed.fns[fn_t.index()];
    assert_eq!(f_s.params, 1);
    assert_eq!(f_t.params, 1);
    assert!(matches!(
        &f_s.body.kind,
        ExprKind::Field(base, 0) if matches!(base.kind, ExprKind::Local(LocalId(0)))
    ));

    // Destructured state pattern param must also shadow outer binders and keep params == 1.
    let destructured = load_model(
        "",
        "properties = [all done in { true } { always(fn(State { done }: State) { done }) }];",
    )
    .unwrap();
    let (fn_d, args_d) = extract(&destructured);
    assert!(args_d.is_empty());
    assert_eq!(destructured.fns[fn_d.index()].params, 1);
}

#[test]
fn fairness_quantifier_binder_does_not_leak_to_sibling_clause() {
    let err = load_model(
        "fn fair() -> Fairness {
            [
                all outer in { State { done: true } } {
                    weakly_fair(fn(t: State) { outer.stay() })
                },
                weakly_fair(fn(t: State) { outer.stay() }),
            ]
        }",
        "fairness = [fair];",
    )
    .unwrap_err();
    assert!(
        err.contains("there's no outer"),
        "expected unknown-name error for leaked `outer`, got: {err}"
    );

    let err_in_prop = load_model(
        "fn fair() -> Fairness {
            [
                all outer in { State { done: true } } {
                    weakly_fair(fn(t: State) { outer.stay() })
                },
                weakly_fair(fn(t: State) { outer.stay() }),
            ]
        }",
        "properties = [fair];",
    )
    .unwrap_err();
    assert!(
        err_in_prop.contains("there's no outer"),
        "expected unknown-name error in property fairness, got: {err_in_prop}"
    );
}

#[test]
fn nested_fairness_quantifier_restores_outer_binding() {
    let prog = load_model(
        "",
        "fairness = [
            all outer in { State { done: true } } {
                [
                    all outer in { true } {
                        weakly_fair(fn(t: State) { t.stay() })
                    },
                    weakly_fair(fn(t: State) { outer.stay() }),
                ]
            }
        ];",
    )
    .unwrap();

    assert_eq!(prog.model.fairness.len(), 2);

    // Second clause must see the outer `State` binding, not the inner `Bool` binding.
    let second = &prog.model.fairness[1];
    assert_eq!(second.binders.len(), 1);
    assert_eq!(second.args.len(), 1);
    let captured_outer = match second.args[0].kind {
        ExprKind::Local(id) => id,
        ref other => panic!("expected Local for outer binder, got {other:?}"),
    };
    assert_eq!(captured_outer, second.binders[0].0);
    assert_eq!(prog.show(second.locals[captured_outer.index()].ty), "State");

    let action = &prog.actions[second.action.index()];
    assert_eq!(action.params, 2);
    // `outer.stay()` uses the captured outer `State` (LocalId(1)), not `t` (LocalId(0)).
    assert_eq!(bind_call(&action.body).1, vec![LocalId(1)]);

    // Also verify when used via a Fairness formula in `properties`.
    load_model(
        "fn fair() -> Fairness {
            all outer in { State { done: true } } {
                [
                    all outer in { true } {
                        weakly_fair(fn(t: State) { t.stay() })
                    },
                    weakly_fair(fn(t: State) { outer.stay() }),
                ]
            }
        }",
        "properties = [fair];",
    )
    .unwrap();
}

#[test]
fn fairness_in_a_formula_takes_changes() {
    let program = load_model(
        "impl State { fn live() -> Temporal { \
            weakly_fair(State::stay, changes: fn(s: State) { s.done }) ==> always(State::done) \
        } fn done(self) -> Bool { self.done } }",
        "properties = [State::live];",
    );
    assert!(program.is_ok(), "{:?}", program.err());
}

#[test]
fn temporal_fairness_accepts_only_the_changes_view() {
    for kind in ["weakly_fair", "strongly_fair"] {
        let call = format!("{kind}(State::next, changes: fn(s: State) {{ s.done }})");
        let property = format!("properties = [{call} ==> eventually(fn(s: State) {{ s.done }})];");
        let program = load_model("", &property).unwrap();
        program.validate().unwrap();
        let err = load_model("", &property.replace("changes:", "view:")).unwrap_err();
        assert!(err.contains("changes:"), "{err}");
    }
}
