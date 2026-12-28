use spock_ir::{Domain, ExprKind, LocalId, Temporal, Type};
use spock_types::load;

fn spec(property: &str) -> String {
    format!(
        r#"
        type Val;
        struct State {{ req: Bool, ack: Bool, out: Option<Val> }}
        impl State {{
            action init() -> State {{ State {{ req: false, ack: false, out: None }} }}
            action next(self) -> State {{ Self {{ ..self, req: !self.req }} }}
            fn ready(self) -> Bool {{ self.req }}
            fn step_ok(self, next: State) -> Bool {{ !self.ack ==> next.req == self.req }}
        }}
        fn env_contract() -> Temporal {{
            (fn(s: State) {{ !s.req }}) && always(State::step_ok)
        }}
        fn sys_contract() -> Temporal {{
            (fn(s: State) {{ !s.ack }}) && always(fn(s: State, next: State) {{ next.ack ==> s.req }})
        }}
        fn p() -> Temporal {{ {property} }}
        model m {{
            type Val = {{v1, v2}};
            init = State::init;
            next = State::next;
            properties = [p];
        }}
        "#
    )
}

fn lowered(property: &str) -> spock_ir::Program {
    let program = load("m.spock", &spec(property), None)
        .unwrap_or_else(|e| panic!("unexpected error for `{property}`: {e}"));
    program.validate().expect("lowered program must validate");
    program
}

#[test]
fn guarantees_lowers_and_expands_temporal_helpers() {
    let program = lowered("guarantees(env_contract(), sys_contract())");
    let Temporal::Guarantees(lhs, rhs) = &program.model.properties[0].formula else {
        panic!("expected Guarantees, got {:?}", program.model.properties[0].formula);
    };
    assert!(matches!(lhs.as_ref(), Temporal::And(parts) if parts.len() == 2));
    assert!(matches!(rhs.as_ref(), Temporal::And(parts) if parts.len() == 2));
}

#[test]
fn exists_var_and_forall_var_lower_with_pre_and_post_locals() {
    let program = lowered(
        r#"
        exists_var guess: Val {
            (fn(s: State) { s.out == None || s.out == Some(guess) })
                && always(fn(s: State, next: State) {
                    (s.out == None && next.out == Some(guess) && after(guess) == guess)
                        || (next.out == s.out && after(guess) == guess)
                })
        }
        "#,
    );
    let prop = &program.model.properties[0];
    let Temporal::ExistsVar { pre, post, domain, body } = &prop.formula else {
        panic!("expected ExistsVar, got {:?}", prop.formula);
    };
    assert_ne!(pre, post);
    assert_eq!(prop.locals[pre.index()].ty, prop.locals[post.index()].ty);
    assert!(matches!(domain, Domain::Type(_)));
    let Temporal::And(parts) = body.as_ref() else { panic!("{body:?}") };
    let Temporal::State(_, state_args) = &parts[0] else { panic!("{:?}", parts[0]) };
    assert_eq!(state_args.len(), 1);
    assert_eq!(state_args[0].kind, ExprKind::Local(*pre));

    let Temporal::Always(step_box) = &parts[1] else { panic!("{:?}", parts[1]) };
    let Temporal::Step(_, step_args) = step_box.as_ref() else { panic!("{step_box:?}") };
    assert_eq!(step_args.len(), 2);
    assert_eq!(step_args[0].kind, ExprKind::Local(*pre));
    assert_eq!(step_args[1].kind, ExprKind::Local(*post));

    // `after(x)`-only step predicate captures only `post` (no unused `pre` parameter).
    let after_only = lowered(
        "forall_var b: Bool { always(fn(s: State, next: State) { after(b) == next.req }) }",
    );
    let Temporal::ForallVar { post, body, .. } = &after_only.model.properties[0].formula else {
        panic!()
    };
    let Temporal::Always(step_box) = body.as_ref() else { panic!() };
    let Temporal::Step(fid, step_args) = step_box.as_ref() else { panic!() };
    assert_eq!(step_args.len(), 1);
    assert_eq!(step_args[0].kind, ExprKind::Local(*post));
    assert_eq!(after_only.fns[fid.index()].params, 3); // self, next, b'
}

#[test]
fn multi_binder_temporal_quantifier_nests_binders_in_order() {
    let program = lowered(
        "exists_var a: Bool, b in {0, 1} { always(fn(s: State, next: State) { after(a) == a && after(b) == b }) }",
    );
    let prop = &program.model.properties[0];
    let Temporal::ExistsVar { pre: pre_a, post: post_a, domain: dom_a, body } = &prop.formula
    else {
        panic!("{:?}", prop.formula);
    };
    assert!(matches!(dom_a, Domain::Type(ty) if program.ty(*ty) == &Type::Bool));
    let Temporal::ExistsVar { pre: pre_b, post: post_b, domain: dom_b, .. } = body.as_ref() else {
        panic!("{body:?}");
    };
    assert!(matches!(dom_b, Domain::Set(_)));
    let ids = [*pre_a, *post_a, *pre_b, *post_b];
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            assert_ne!(ids[i], ids[j]);
        }
    }
}

#[test]
fn refines_hiding_single_and_multiple_vars_lowers_to_exists_var() {
    let src = r#"
        type Val;
        struct AbsState { out: Option<Val>, prophecy: Val }
        impl AbsState {
            action init() -> AbsState {
                any g: Val { AbsState { out: None, prophecy: g } }
            }
            action next(self) -> AbsState {
                AbsState { out: Some(self.prophecy), prophecy: self.prophecy }
            }
        }
        spec abs_main {
            init = AbsState::init;
            next = AbsState::next;
        }

        struct Abs2 { out: Option<Val>, flag: Bool, step: 0..=1 }
        impl Abs2 {
            action init() -> Abs2 {
                Abs2 { out: None, flag: false, step: 0 }
            }
            action next(self) -> Abs2 {
                Abs2 { out: self.out, flag: !self.flag, step: 1 }
            }
        }
        spec abs2_main {
            init = Abs2::init;
            next = Abs2::next;
            fairness = [weakly_fair(Abs2::next)];
        }

        struct State { out: Option<Val> }
        impl State {
            action init() -> State { State { out: None } }
            action next(self) -> State { any v: Val { State { out: Some(v) } } }
            fn as_abs(self, guess: Val) -> AbsState {
                AbsState { out: self.out, prophecy: guess }
            }
            fn as_abs2(self, f: Bool, n: 0..=1) -> Abs2 {
                Abs2 { out: self.out, flag: f, step: n }
            }
        }

        model m {
            type Val = {v1, v2};
            init = State::init;
            next = State::next;
            refines = [
                abs_main via State::as_abs hiding guess: Val,
                abs2_main via State::as_abs2 hiding (f: Bool, n: 0..=1),
            ];
        }
    "#;
    let program = load("refine_hiding.spock", src, None).unwrap_or_else(|e| panic!("{e}"));
    program.validate().expect("refinement hiding IR must validate");
    assert!(program.model.step_properties.is_empty());
    assert_eq!(program.model.properties.len(), 2);

    // First refinement: single hidden variable, pure safety (init && always(step)).
    let p0 = &program.model.properties[0];
    assert!(p0.name.contains("hiding guess"));
    let Temporal::ExistsVar { pre, post, body, .. } = &p0.formula else {
        panic!("expected ExistsVar, got {:?}", p0.formula);
    };
    assert_ne!(pre, post);
    let Temporal::And(conjuncts) = body.as_ref() else { panic!("{body:?}") };
    assert_eq!(conjuncts.len(), 2);
    assert!(matches!(&conjuncts[0], Temporal::State(_, args) if args.len() == 1));
    assert!(matches!(
        &conjuncts[1],
        Temporal::Always(inner) if matches!(inner.as_ref(), Temporal::Step(_, args) if args.len() == 2)
    ));

    // Second refinement: two hidden variables + abstract fairness conjunct inside nested ExistsVar.
    let p1 = &program.model.properties[1];
    assert!(p1.name.contains("hiding (f, n)"));
    let Temporal::ExistsVar { body: inner1, .. } = &p1.formula else { panic!() };
    let Temporal::ExistsVar { body: inner2, .. } = inner1.as_ref() else { panic!() };
    let Temporal::And(conjuncts) = inner2.as_ref() else { panic!() };
    assert_eq!(conjuncts.len(), 3); // init + step + weakly_fair
    let Temporal::State(_, init_args) = &conjuncts[0] else { panic!() };
    assert_eq!(init_args.len(), 2); // pre_f, pre_n
    let Temporal::Always(step_box) = &conjuncts[1] else { panic!() };
    let Temporal::Step(_, step_args) = step_box.as_ref() else { panic!() };
    assert_eq!(step_args.len(), 4); // pre_f, pre_n, post_f, post_n
    assert!(matches!(&conjuncts[2], Temporal::Or(_)));
}

#[test]
fn contextual_names_lower_as_ordinary_functions_and_locals() {
    let src = r#"
        struct State { x: Int }
        fn guarantees(exists_var: Int, forall_var: Int) -> Int {
            let hiding = exists_var + forall_var;
            hiding
        }
        fn after(n: Int) -> Int { n + 1 }
        impl State {
            action init() -> State { State { x: guarantees(1, after(2)) } }
            action next(self) -> State { State { x: self.x } }
            fn ok(self) -> Bool { self.x == 4 }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    let program = load("contextual.spock", src, None).unwrap_or_else(|e| panic!("{e}"));
    program.validate().expect("contextual program validates");
}

#[test]
fn rejects_invalid_after_domains_levels_and_combinations() {
    let cases = [
        // `after(x)` in a state predicate.
        (
            "exists_var x: Bool { fn(s: State) { after(x) } }",
            "only be used inside a step predicate",
        ),
        // `after(c)` on a rigid quantifier variable.
        (
            "all c: Bool { always(fn(s: State, next: State) { after(c) }) }",
            "to be bound by `exists_var` or `forall_var`",
        ),
        // `after(x)` shadowed by `let x = ...` inside the closure.
        (
            "exists_var x: Bool { always(fn(s: State, next: State) { let x = true; after(x) }) }",
            "to be bound by `exists_var` or `forall_var`",
        ),
        // `after(x)` shadowed by closure parameter.
        (
            "exists_var x: Bool { always(fn(x: State, next: State) { after(x) }) }",
            "to be bound by `exists_var` or `forall_var`",
        ),
        // `after` with non-identifier argument.
        (
            "exists_var x: Bool { always(fn(s: State, next: State) { after(true) }) }",
            "takes a variable name",
        ),
        // Infinite domain in `exists_var`.
        ("exists_var x: Int { always(State::ready) }", "infinitely many values"),
        // Unenumerable BitVec domain in `forall_var`.
        ("forall_var x: u8 { always(State::ready) }", "cannot enumerate"),
        // Nested temporal quantifier domain depending on outer temporal variable.
        (
            "exists_var x: Bool { exists_var y in {x} { always(State::ready) } }",
            "cannot depend on a temporal variable",
        ),
        // Rigid quantifier domain depending on outer temporal variable.
        (
            "exists_var x: Bool { all y in {x} { always(State::ready) } }",
            "cannot depend on a temporal variable",
        ),
        // Untimed step predicate inside `guarantees`.
        ("guarantees(State::step_ok, always(State::ready))", "needs `always` or `eventually`"),
        // Untimed step predicate inside `exists_var`.
        (
            "exists_var x: Bool { fn(s: State, next: State) { after(x) == x } }",
            "needs `always` or `eventually`",
        ),
        // `guarantees` inside `within(k)`.
        (
            "within(2) { guarantees(always(State::ready), always(State::ready)) }",
            "within(k) does not bound guarantees",
        ),
        // `exists_var` inside `within(k)`.
        (
            "within(2) { exists_var x: Bool { always(State::ready) } }",
            "within(k) does not bound temporal variable quantifiers",
        ),
        // Branching formula inside `guarantees`.
        ("guarantees(possibly(State::ready), always(State::ready))", "linear-time formulas"),
        // Past formula inside `exists_var`.
        (
            "exists_var x: Bool { always(once(State::ready)) }",
            "past-time predicates need a whole property",
        ),
        // Wrong arity for `guarantees`.
        ("guarantees(always(State::ready))", "guarantees takes two formulas"),
    ];
    for (formula, expected) in cases {
        let err = load("m.spock", &spec(formula), None).unwrap_err();
        assert!(
            err.message.contains(expected),
            "formula `{formula}`:\n  expected substring: `{expected}`\n  actual error: `{}`",
            err.message
        );
    }
}

#[test]
fn rejects_symmetry_view_and_misplaced_temporal_constructs() {
    // Symmetry refused with guarantees.
    let sym_src = r#"
        type Proc;
        struct State { ok: Bool }
        impl State {
            action init() -> State { State { ok: true } }
            action next(self) -> State { self }
            fn good(self) -> Bool { self.ok }
        }
        fn p() -> Temporal { guarantees(always(State::good), always(State::good)) }
        model m {
            type Proc = {p1, p2};
            init = State::init;
            next = State::next;
            symmetry = [Proc];
            properties = [p];
        }
    "#;
    assert!(load("sym.spock", sym_src, None).unwrap_err().message.contains("symmetry"));

    // View refused with exists_var.
    let view_src = r#"
        struct State { ok: Bool }
        impl State {
            action init() -> State { State { ok: true } }
            action next(self) -> State { self }
            fn v(self) -> Bool { self.ok }
        }
        fn p() -> Temporal { exists_var x: Bool { always(fn(s: State) { s.ok == x }) } }
        model m {
            init = State::init;
            next = State::next;
            view = State::v;
            properties = [p];
        }
    "#;
    assert!(load("view.spock", view_src, None).unwrap_err().message.contains("state views"));

    // `exists_var` in a non-temporal `fn`.
    let non_temp_fn = r#"
        struct State { ok: Bool }
        impl State {
            action init() -> State { State { ok: true } }
            action next(self) -> State { self }
            fn bad(self) -> Bool { exists_var x: Bool { x } }
        }
        model m { init = State::init; next = State::next; invariants = [State::bad]; }
    "#;
    assert!(
        load("bad_fn.spock", non_temp_fn, None).unwrap_err().message.contains("temporal formula")
    );

    // `after(x)` in an ordinary function.
    let bad_after = r#"
        struct State { ok: Bool }
        impl State {
            action init() -> State { State { ok: true } }
            action next(self) -> State { self }
            fn bad(self) -> Bool { let x = true; after(x) }
        }
        model m { init = State::init; next = State::next; invariants = [State::bad]; }
    "#;
    assert!(
        load("bad_after.spock", bad_after, None).unwrap_err().message.contains("step predicate")
    );

    // Refinement hiding with wrong mapping signature.
    let bad_refine_sig = r#"
        struct AbsState { x: Bool }
        impl AbsState {
            action init() -> AbsState { AbsState { x: true } }
            action next(self) -> AbsState { self }
        }
        spec abs { init = AbsState::init; next = AbsState::next; }
        struct State { x: Bool }
        impl State {
            action init() -> State { State { x: true } }
            action next(self) -> State { self }
            fn as_abs(self) -> AbsState { AbsState { x: self.x } }
        }
        model m {
            init = State::init;
            next = State::next;
            refines = [abs via State::as_abs hiding h: Bool];
        }
    "#;
    let bad_sig_err = load("bad_sig.spock", bad_refine_sig, None).unwrap_err();
    assert!(
        bad_sig_err.message.contains("fn(self, h: `Bool`) -> `AbsState`"),
        "actual error: {}",
        bad_sig_err.message
    );

    // Refinement hiding with duplicate variable name.
    let dup_hiding = r#"
        struct AbsState { x: Bool }
        impl AbsState {
            action init() -> AbsState { AbsState { x: true } }
            action next(self) -> AbsState { self }
        }
        spec abs { init = AbsState::init; next = AbsState::next; }
        struct State { x: Bool }
        impl State {
            action init() -> State { State { x: true } }
            action next(self) -> State { self }
            fn as_abs(self, h: Bool, h2: Bool) -> AbsState { AbsState { x: h && h2 } }
        }
        model m {
            init = State::init;
            next = State::next;
            refines = [abs via State::as_abs hiding (h: Bool, h: Bool)];
        }
    "#;
    assert!(
        load("dup.spock", dup_hiding, None)
            .unwrap_err()
            .message
            .contains("duplicate hidden variable")
    );

    // Sanity check unused LocalId import isn't needed (used below via pattern check).
    let _ = LocalId(0);
}
