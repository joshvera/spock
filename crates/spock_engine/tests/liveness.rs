//! Liveness under fairness (RFD0006): a property is violated when some behavior, a path
//! through the states found where every state may also stutter, satisfies the fairness and
//! not the property. The report is the shortest way to a loop that does, as a trace whose
//! last state stutters, or steps back to an earlier one, forever. Every verdict and lasso here
//! is by hand.

mod common;

use spock_engine::{Ending, Outcome, Report, Value};
use spock_ir::{ActionId, Program, Temporal};

use common::{check_both, check_unvalidated, load};

/// A clock of three hours, from 1, checking `model`.
fn clock(model: &str) -> Report {
    check_both(&clock_program(model))
}

fn clock_program(model: &str) -> Program {
    let source = format!(
        "struct State {{ hr: Int }}
        impl State {{
            action init() -> State {{ State {{ hr: 1 }} }}
            action next(self) -> State {{
                State {{ hr: if self.hr != 3 {{ self.hr + 1 }} else {{ 1 }} }}
            }}
            fn ticks() -> Temporal {{
                always(eventually(fn(s: State, next: State) {{ next.hr != s.hr }}))
            }}
            fn sees_three() -> Temporal {{ eventually(fn(s: State) {{ s.hr == 3 }}) }}
            fn every_hour() -> Temporal {{ all h in 1..=3 {{ always(eventually(fn(s: State) {{ s.hr == h }})) }} }}
            fn two_then_one() -> Temporal {{ leads_to(fn(s: State) {{ s.hr == 2 }}, fn(s: State) {{ s.hr == 1 }}) }}
            fn stops_at_three() -> Temporal {{ eventually(always(fn(s: State) {{ s.hr == 3 }})) }}
            fn stops_somewhere() -> Temporal {{
                exists h in 1..=3 {{ eventually(always(fn(s: State) {{ s.hr == h }})) }}
            }}
            fn divides() -> Temporal {{ eventually(fn(s: State) {{ 6 / (s.hr - 2) == 6 }}) }}
            fn stays() -> Temporal {{ eventually(fn(s: State, next: State) {{ next.hr == s.hr }}) }}
            fn moves(self, next: State) -> Bool {{ next.hr != self.hr }}
            fn always_moves() -> Temporal {{ always(State::moves) }}
            fn only_stutters() -> Temporal {{
                !(always(State::moves) && !eventually(State::moves))
            }}
            fn never_stops_at_three() -> Temporal {{ !eventually(always(fn(s: State) {{ s.hr == 3 }})) }}
            fn three_or_stuck() -> Temporal {{
                eventually(fn(s: State) {{ s.hr == 3 }}) || always(fn(s: State) {{ s.hr == 1 }})
            }}
            fn sees_some() -> Temporal {{ exists h in 1..=3 {{ eventually(fn(s: State) {{ s.hr == h }}) }} }}
            fn two_then_never_one() -> Temporal {{
                leads_to(fn(s: State) {{ s.hr == 2 }}, always(fn(s: State) {{ s.hr != 1 }}))
            }}
            fn keeps_moving() -> Temporal {{
                eventually(always(fn(s: State, next: State) {{ next.hr != s.hr }}))
            }}
        }}
        model m {{ init = State::init; next = State::next; {model} }}"
    );
    load(&source, "m")
}

/// The hours of a report's trace, and the index the last steps back to.
fn lasso(report: &Report) -> (Vec<i64>, usize) {
    let Outcome::TemporalViolated { trace, ending, .. } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome);
    };
    let back_to = ending.back_to(trace.len()).expect("a lasso");
    let hour = |fields: &[Value]| match fields {
        [Value::Int(x)] => *x,
        fields => panic!("not a clock: {fields:?}"),
    };
    (trace.iter().map(|s| hour(&s.fields)).collect(), back_to)
}

const FAIR: &str = "fairness = [weakly_fair(State::next)];";

#[test]
fn contradictory_branches_can_prune_an_unexpanded_eventuality() {
    let src = r#"
        struct State { x: Int }
        impl State {
          action init() -> State { Self { x: 0 } }
          action next(self) -> State { self }
          fn p(self) -> Bool { self.x == 0 }
          fn q(self) -> Bool { self.x == 1 }
        }
        fn clash() -> Temporal {
            !(always(State::p) && !eventually(State::p) && eventually(eventually(State::q)))
        }
        fn bad() -> Temporal {
            !((always(State::p) && !eventually(State::p) && eventually(eventually(State::q))) || always(State::p))
        }
        model ok { init = State::init; next = State::next; properties = [clash]; }
        model bad_model { ..ok; properties = [bad]; }
    "#;
    assert_eq!(check_both(&load(src, "ok")).outcome, Outcome::Ok);
    // The surviving disjunct still witnesses a violation.
    assert_eq!(lasso(&check_both(&load(src, "bad_model"))), (vec![0], 0));
}

#[test]
fn without_fairness_a_behavior_may_stop() {
    for property in ["ticks", "sees_three"] {
        let report = clock(&format!("properties = [State::{property}];"));
        assert_eq!(lasso(&report), (vec![1], 0), "{property}");
    }
    // It may stop at 2, which never leads to 1, nor comes back to it.
    for property in ["two_then_one", "every_hour"] {
        let report = clock(&format!("properties = [State::{property}];"));
        assert_eq!(lasso(&report), (vec![1, 2], 1), "{property}");
    }
}

#[test]
fn with_weak_fairness_the_clock_goes_round() {
    let properties = "properties = [State::ticks, State::sees_three, State::every_hour, \
                      State::two_then_one];";
    let report = clock(&format!("{FAIR} {properties}"));
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!((report.distinct, report.generated, report.depth), (3, 4, 3));
    assert!(report.unchecked.is_empty());
}

#[test]
fn some_hour_recurs_without_a_tableau_state_for_every_subset() {
    // #97. A fair clock moves forever and visits every hour. Without
    // fairness, a stutter still shows an hour but does not tick.
    let source = r#"
        struct State { hr: 1..=12 }
        impl State {
            action init() -> State { any hr in 1..=12 { State { hr } } }
            action next(self) -> State {
                State { hr: if self.hr != 12 { self.hr + 1 } else { 1 } }
            }
            fn some_hour() -> Temporal {
                exists n in 1..=12 { always(eventually(fn(s: State) { s.hr == n })) }
            }
            fn some_tick() -> Temporal {
                exists n in 1..=12 { always(eventually(fn(s: State, t: State) { t.hr == n })) }
            }
            fn partial() -> Temporal {
                exists n in 1..=12 { always(eventually(fn(s: State) { s.hr / (12 - n) == 1 })) }
            }
        }
        model hour { init = State::init; next = State::next; properties = [State::some_hour]; }
        model tick { ..hour; properties = [State::some_tick]; }
        model fair { ..tick; fairness = [weakly_fair(State::next)]; }
        model bad { ..hour; properties = [State::partial]; }
    "#;
    for model in ["hour", "fair"] {
        let report = check_both(&load(source, model));
        assert_eq!(report.outcome, Outcome::Ok);
        assert_eq!(report.distinct, 12);
        assert!(report.unchecked.is_empty());
    }
    assert_eq!(lasso(&check_both(&load(source, "tick"))), (vec![1], 0));
    // A match at another binding must not mask the late atom's error.
    let report = check_both(&load(source, "bad"));
    let Outcome::Error { message, .. } = report.outcome else { panic!("{:?}", report.outcome) };
    assert!(message.contains("division by zero"), "{message}");
}

#[test]
fn a_loop_that_goes_round_violates_eventually_always() {
    let report = clock(&format!("{FAIR} properties = [State::stops_at_three];"));
    assert_eq!(lasso(&report), (vec![1, 2, 3], 0));
    // The steps of the loop are the clock's, the step back from 3 to 1 too.
    let Outcome::TemporalViolated { trace, ending: Ending::Back { to: 0, step }, .. } =
        &report.outcome
    else {
        panic!("not a loop back to the first state: {:?}", report.outcome);
    };
    assert_eq!(trace[0].action, None);
    assert!(trace[1..].iter().all(|s| s.action == Some(ActionId(1))), "{trace:?}");
    assert_eq!((step.action, &step.fields), (Some(ActionId(1)), &vec![Value::Int(1)]));
    // A behavior that stops ends stuttering, with no step back.
    let report = clock("properties = [State::sees_three];");
    assert!(matches!(report.outcome, Outcome::TemporalViolated { ending: Ending::Stutters, .. }));
    // Going round never stops at any hour, with fairness or without.
    let report = clock(&format!("{FAIR} properties = [State::stops_somewhere];"));
    assert_eq!(lasso(&report), (vec![1, 2, 3], 0));
    assert_eq!(lasso(&clock("properties = [State::stops_somewhere];")), (vec![1, 2, 3], 0));
}

#[test]
fn a_stutter_is_no_step_under_eventually_and_any_step_under_always() {
    // TLA's `<>(<<P>>_hr)`: every step of the clock changes the hour, and a stutter doesn't
    // count, so no behavior has such a step, and the shortest stops at once.
    assert_eq!(lasso(&clock("properties = [State::stays];")), (vec![1], 0));
    // TLA's `<>[][P]_hr`: a stutter satisfies `[P]_hr`, so whether the clock goes round or
    // stops, it holds.
    assert_eq!(clock("properties = [State::keeps_moving];").outcome, Outcome::Ok);
}

#[test]
fn negation_disjunction_and_any_work_on_behaviors() {
    assert_eq!(
        clock(&format!("{FAIR} properties = [State::never_stops_at_three];")).outcome,
        Outcome::Ok
    );
    assert_eq!(lasso(&clock("properties = [State::never_stops_at_three];")), (vec![1, 2, 3], 2));
    // Stopping at 2 neither reaches 3 nor stays at 1.
    assert_eq!(lasso(&clock("properties = [State::three_or_stuck];")), (vec![1, 2], 1));
    // Every behavior starts at 1.
    assert_eq!(clock("properties = [State::sees_some];").outcome, Outcome::Ok);
    // `always(moves) && !eventually(moves)`, TLA's `[][M]_hr /\ ~<><<M>>_hr`, holds only of a
    // behavior that never changes the hour.
    assert_eq!(lasso(&clock("properties = [State::only_stutters];")), (vec![1], 0));
}

#[test]
fn a_loop_may_start_in_the_way_to_it() {
    // The loop is where 2 has been seen, but it starts at 1, which the way to 2 goes through.
    let report = clock(&format!("{FAIR} properties = [State::two_then_never_one];"));
    assert_eq!(lasso(&report), (vec![1, 2, 3], 0));
}

#[test]
fn a_step_to_the_same_state_is_a_stutter() {
    // `<>[][P]_x`, and every step that changes `x` changes it.
    let source = "struct State { x: Int }
        impl State {
            action init() -> State { State { x: 0 } }
            action tick(self) -> State {
                require self.x < 2;
                Self { ..self, x: self.x + 1 }
            }
            action next(self) -> State { any { self.tick(), self } }
            fn keeps_changing() -> Temporal {
                eventually(always(fn(s: State, next: State) { next.x != s.x }))
            }
        }
        model m { init = State::init; next = State::next; properties = [State::keeps_changing]; }";
    let report = check_both(&load(source, "m"));
    assert_eq!((report.distinct, report.generated), (3, 6));
    assert_eq!(report.outcome, Outcome::Ok);
}

#[test]
fn a_failed_quantified_property_leaves_only_later_properties_unchecked() {
    let report = clock(
        "properties = [State::sees_some, State::every_hour, State::ticks, State::two_then_one];",
    );
    assert!(
        matches!(&report.outcome, Outcome::TemporalViolated { name, .. } if name == "State::every_hour")
    );
    assert_eq!(report.unchecked, ["State::ticks", "State::two_then_one"]);
}

#[test]
fn a_failed_ltl_conjunct_decides_the_whole_mixed_property() {
    let src = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { Self { x: 0 } }
            action next(self) -> State { self }
        }
        fn prior() -> Temporal { eventually(fn(s: State) { s.x == 0 }) }
        fn mixed() -> Temporal {
            eventually(fn(s: State) { s.x == 1 }) &&
            guarantees(fn(s: State) { true }, always(fn(s: State) { s.x != 1 }))
        }
        fn later() -> Temporal { eventually(fn(s: State) { s.x == 2 }) }
        model m { init = State::init; next = State::next; properties = [prior, mixed, later]; deadlock = false; }
    "#;
    let report = check_both(&load(src, "m"));
    assert!(matches!(&report.outcome, Outcome::TemporalViolated { name, .. } if name == "mixed"));
    assert_eq!(report.unchecked, ["later"]);
}

#[test]
fn an_error_in_a_liveness_formula_is_the_report() {
    let report = clock(&format!("{FAIR} properties = [State::ticks, State::divides];"));
    // Predicates are evaluated in a single batch before searching the first product.
    assert_eq!(report.unchecked, ["State::ticks", "State::divides"]);
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome);
    };
    assert!(message.starts_with("evaluating State::divides: "), "{message}");
}

#[test]
fn a_step_predicate_outside_always_and_eventually_is_an_error() {
    // Whether the first step moves depends on whether it stutters, which a TLA formula can't
    // tell. `Program::validate` rejects it, so the program is edited after it's lowered:
    // `always(moves)` becomes `moves ==> always(moves)`.
    let mut program = clock_program("properties = [State::always_moves];");
    let always = program.model.properties[0].formula.clone();
    let Temporal::Always(moves) = always.clone() else { panic!("not always: {always:?}") };
    program.model.properties[0].formula = Temporal::Implies(moves, Box::new(always));
    assert!(program.validate().is_err(), "validate rejects it too");
    let report = check_unvalidated(&program, 1_000);
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome);
    };
    assert!(message.contains("needs `always` or `eventually` around it"), "{message}");
}

/// A switch that flips between 0 and 1 until it is done, which it can be only at 1.
fn switch(fairness: &str) -> Report {
    let source = format!(
        "struct State {{ x: Int, done: Bool }}
        impl State {{
            action init() -> State {{ State {{ x: 0, done: false }} }}
            action flip(self) -> State {{
                require !self.done;
                Self {{ ..self, x: 1 - self.x }}
            }}
            action finish(self) -> State {{
                require self.x == 1 && !self.done;
                Self {{ ..self, done: true }}
            }}
            action next(self) -> State {{ any {{ self.flip(), self.finish() }} }}
            fn finishes() -> Temporal {{ eventually(fn(s: State) {{ s.done }}) }}
        }}
        model m {{
            init = State::init;
            next = State::next;
            deadlock = false;
            fairness = [{fairness}];
            properties = [State::finishes];
        }}"
    );
    check_both(&load(&source, "m"))
}

fn xs(report: &Report) -> (Vec<(i64, bool)>, Option<usize>) {
    let Outcome::TemporalViolated { trace, ending, .. } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome);
    };
    let state = |fields: &[Value]| match fields {
        [Value::Int(x), Value::Bool(done)] => (*x, *done),
        fields => panic!("not a switch: {fields:?}"),
    };
    (trace.iter().map(|s| state(&s.fields)).collect(), ending.back_to(trace.len()))
}

#[test]
fn weak_fairness_allows_an_action_enabled_only_now_and_then_to_wait_forever() {
    // Flipping forever is fair to `finish`, which isn't enabled at 0.
    let report = switch("weakly_fair(State::flip), weakly_fair(State::finish)");
    assert_eq!((report.distinct, report.depth), (3, 3));
    assert_eq!(xs(&report), (vec![(0, false), (1, false)], Some(0)));
}

#[test]
fn strong_fairness_takes_an_action_enabled_infinitely_often() {
    let report = switch("weakly_fair(State::flip), strongly_fair(State::finish)");
    assert_eq!(report.outcome, Outcome::Ok);
    // Stopping at 1, where only `finish` is enabled, isn't fair to it, but without fairness for
    // `flip` the switch may stop at 0.
    let report = switch("strongly_fair(State::finish)");
    assert_eq!(xs(&report), (vec![(0, false)], Some(0)));
    let report = switch("weakly_fair(State::finish)");
    assert_eq!(xs(&report), (vec![(0, false)], Some(0)));
}

#[test]
fn fairness_of_next_is_fair_to_any_of_its_steps() {
    // Flipping forever takes `next`, so it is fair to `next`.
    let report = switch("weakly_fair(State::next)");
    assert_eq!(xs(&report), (vec![(0, false), (1, false)], Some(0)));
}

/// Two processes that may each finish, and a tick that may go on forever.
fn procs(fairness: &str) -> Report {
    let source = format!(
        "type Proc;
        struct State {{ t: Int, done: Map<Proc, Bool> }}
        impl State {{
            action init() -> State {{ State {{ t: 0, done: {{ p -> false for p: Proc }} }} }}
            action tick(self) -> State {{ Self {{ ..self, t: 1 - self.t }} }}
            action finish(self, p: Proc) -> State {{
                require !self.done[p];
                Self {{ ..self, done: self.done.update(p, true) }}
            }}
            action next(self) -> State {{ any {{ self.tick(), any p: Proc {{ self.finish(p) }} }} }}
            fn all_finish() -> Temporal {{ all p: Proc {{ eventually(fn(s: State) {{ s.done[p] }}) }} }}
        }}
        model m {{
            type Proc = {{a, b}};
            init = State::init;
            next = State::next;
            fairness = [{fairness}];
            properties = [State::all_finish];
        }}"
    );
    check_both(&load(&source, "m"))
}

#[test]
fn fairness_for_each_process_makes_each_finish() {
    let report = procs(
        "weakly_fair(State::tick), all p: Proc { weakly_fair(fn(s: State) { s.finish(p) }) }",
    );
    assert_eq!((report.distinct, report.depth), (8, 4));
    assert_eq!(report.outcome, Outcome::Ok);
    // Ticking forever is fair to `next`.
    let report = procs("weakly_fair(State::next)");
    let Outcome::TemporalViolated { trace, ending: Ending::Back { to: 0, step }, .. } =
        &report.outcome
    else {
        panic!("not a loop back to the first state: {:?}", report.outcome);
    };
    assert_eq!(trace.len(), 2);
    // The tick back to 0, with neither done.
    assert_eq!(step.fields, trace[0].fields);
    assert_eq!(step.action, trace[1].action);
}

/// A token that moves from 0 to 1 or 2 and back, unless it's taken at 1, `detour` with the way
/// to 2.
fn token(detour: bool, fairness: &str) -> Report {
    let source = format!(
        "struct State {{ at: Int, taken: Bool }}
        impl State {{
            action init() -> State {{ State {{ at: 0, taken: false }} }}
            action out(self) -> State {{
                require !self.taken && self.at == 0;
                let to = one_of(if {detour} {{ {{1, 2}} }} else {{ {{1}} }});
                Self {{ ..self, at: to }}
            }}
            action back(self) -> State {{
                require !self.taken && self.at != 0;
                Self {{ ..self, at: 0 }}
            }}
            action take(self) -> State {{
                require !self.taken && self.at == 1;
                Self {{ ..self, taken: true }}
            }}
            action moves(self) -> State {{ any {{ self.out(), self.back() }} }}
            action next(self) -> State {{ any {{ self.moves(), self.take() }} }}
            fn is_taken() -> Temporal {{ eventually(fn(s: State) {{ s.taken }}) }}
        }}
        model m {{
            init = State::init;
            next = State::next;
            deadlock = false;
            fairness = [{fairness}];
            properties = [State::is_taken];
        }}"
    );
    check_both(&load(&source, "m"))
}

fn ats(report: &Report) -> (Vec<i64>, Option<usize>) {
    let Outcome::TemporalViolated { trace, ending, .. } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome);
    };
    let at = |fields: &[Value]| match fields {
        [Value::Int(at), Value::Bool(false)] => *at,
        fields => panic!("not a token: {fields:?}"),
    };
    (trace.iter().map(|s| at(&s.fields)).collect(), ending.back_to(trace.len()))
}

#[test]
fn a_strongly_fair_action_may_wait_on_a_loop_where_it_is_never_enabled() {
    let fairness = "weakly_fair(State::moves), strongly_fair(State::take)";
    // Going between 0 and 1 forever passes 1, where `take` is enabled, infinitely often.
    let report = token(false, fairness);
    assert_eq!((report.distinct, report.depth), (3, 3));
    assert_eq!(report.outcome, Outcome::Ok);
    // The loop through 0, 1 and 2 isn't fair to `take`, but the loop through 0 and 2 is.
    let report = token(true, fairness);
    assert_eq!((report.distinct, report.depth), (4, 3));
    assert_eq!(ats(&report), (vec![0, 2], Some(0)));
    // Weak fairness allows going between 0 and 1 forever.
    assert_eq!(
        ats(&token(false, "weakly_fair(State::moves), weakly_fair(State::take)")),
        (vec![0, 1], Some(0))
    );
}

/// The tableau construction is exponential in the `eventually`s that have to hold together, and
/// ran for hours on `exists n in 1..=12`, which no limit on states stops, so it has a limit of
/// its own. This property is true; ten cases are over the limit, and few enough that the check
/// ends without one.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "builds the automaton up to the limit: slow in a debug build"
)]
fn a_property_whose_automaton_is_too_large_is_an_error() {
    let source = "struct State { hr: Int }
        impl State {
            action init() -> State { State { hr: 1 } }
            action next(self) -> State { State { hr: self.hr % 3 + 1 } }
            fn some_hour() -> Temporal {
                exists h in 1..=10 { always(eventually(fn(s: State) { s.hr == h })) }
            }
        }
        model m { init = State::init; next = State::next; properties = [State::some_hour]; }";
    let report = check_both(&load(source, "m"));
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome);
    };
    assert!(
        message.starts_with(
            "evaluating State::some_hour: the automaton of this temporal property is too large"
        ),
        "{message}"
    );
}

#[test]
fn many_fairness_conjuncts_inside_a_property_avoid_tableau_blowup() {
    let spec = r#"
struct State {
    x: Int,
}

impl State {
    action init() -> State {
        State { x: 0 }
    }

    action a0(self) -> State {
        require self.x == 0;
        Self { x: 1 }
    }

    action a1(self) -> State {
        require self.x == 1;
        Self { x: 2 }
    }

    action a2(self) -> State {
        require self.x == 2;
        Self { x: 0 }
    }

    action a3(self) -> State {
        require self.x == 0;
        Self { x: 1 }
    }

    action a4(self) -> State {
        require self.x == 1;
        Self { x: 2 }
    }

    action a5(self) -> State {
        require self.x == 2;
        Self { x: 0 }
    }

    action a6(self) -> State {
        require self.x == 0;
        Self { x: 1 }
    }

    action next(self) -> State {
        any { self.a0(), self.a1(), self.a2(), self.a3(), self.a4(), self.a5(), self.a6() }
    }

    fn p() -> Temporal {
        (
            weakly_fair(State::a0)
            && weakly_fair(State::a1)
            && weakly_fair(State::a2)
            && weakly_fair(State::a3)
            && weakly_fair(State::a4)
            && weakly_fair(State::a5)
            && strongly_fair(State::a6)
        )
        ==> eventually(always(fn(s: State) { s.x == 0 }))
    }
}

model m {
    init = State::init;
    next = State::next;
    deadlock = false;
    properties = [State::p];
}
"#;
    let report = check_both(&load(spec, "m"));
    assert!(matches!(report.outcome, Outcome::TemporalViolated { .. }));
    assert_eq!(report.distinct, 3);
}

#[test]
fn fairness_cannot_use_an_edge_between_accepting_components() {
    // Both {0,1} and {2,3} accept. Leave only crosses between them: a
    // fair loop has to be in the second component and keep flipping.
    let src = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { Self { x: 0 } }
            action flip(self) -> State {
                if self.x < 2 { Self { x: 1 - self.x } } else { Self { x: 5 - self.x } }
            }
            action leave(self) -> State { require self.x < 2; Self { x: 2 } }
            action next(self) -> State { any { self.flip(), self.leave() } }
            fn impossible() -> Temporal { eventually(fn(s: State) { s.x == 4 }) }
        }
        model m {
            init = State::init;
            next = State::next;
            properties = [State::impossible];
            fairness = [strongly_fair(State::flip), weakly_fair(State::leave)];
        }
    "#;
    assert_eq!(lasso(&check_both(&load(src, "m"))), (vec![0, 2, 3], 1));
}

#[test]
fn strong_fairness_selects_the_nearest_remaining_component() {
    // All six states form one SCC. Ack is enabled in 0..4, yet Next
    // never takes it. Pruning leaves two stuttering SCCs. DFS reaches
    // state 4 first, but state 5 has the shorter fair prefix.
    let src = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { Self { x: 0 } }
            action goto(self, x: Int) -> State { Self { x: x } }
            action next(self) -> State {
                if self.x == 0 { any { self.goto(1), self.goto(2) } }
                else if self.x == 1 { self.goto(3) }
                else if self.x == 3 { self.goto(4) }
                else if self.x == 2 { self.goto(5) }
                else { self.goto(0) }
            }
            action ack(self) -> State { require self.x < 4; self.goto(99) }
            fn progress() -> Temporal { eventually(fn(s: State) { s.x == 99 }) }
        }
        model m {
            init = State::init;
            next = State::next;
            fairness = [strongly_fair(State::ack)];
            properties = [State::progress];
        }
    "#;
    assert_eq!(lasso(&check_both(&load(src, "m"))), (vec![0, 2, 5], 2));
}

#[test]
fn weak_fairness_lasso_skips_already_satisfied_witnesses() {
    // Reproducer from #59: three processes and one lock with weak fairness on acquire & release.
    // A minimal 4-state lasso exists: init -> request(a) -> request(b) -> acquire(b),
    // looping back to state 2 (index 1) via release(b).
    let spec = r#"
type Proc;

type Pc = | Idle | Waiting | Critical

struct State {
    pc: Map<Proc, Pc>,
    lock: Option<Proc>,
}

impl State {
    action init() -> State {
        State { pc: { p -> Idle for p: Proc }, lock: None }
    }

    action request(self, p: Proc) -> State {
        require self.pc[p] == Idle;
        Self { ..self, pc: self.pc.update(p, Waiting) }
    }

    action acquire(self, p: Proc) -> State {
        require self.pc[p] == Waiting;
        require self.lock == None;
        Self { ..self, pc: self.pc.update(p, Critical), lock: Some(p) }
    }

    action release(self, p: Proc) -> State {
        require self.pc[p] == Critical;
        Self { ..self, pc: self.pc.update(p, Idle), lock: None }
    }

    action next(self) -> State {
        any p: Proc { self.request(p), self.acquire(p), self.release(p) }
    }

    fn progress() -> Temporal {
        all p: Proc {
            leads_to(fn(s: State) { s.pc[p] == Waiting }, fn(s: State) { s.pc[p] == Critical })
        }
    }
}

model three_weak {
    type Proc = {a, b, c};
    init = State::init;
    next = State::next;
    properties = [State::progress];
    fairness = [
        all p: Proc { weakly_fair(fn(s: State) { s.acquire(p) }) },
        all p: Proc { weakly_fair(fn(s: State) { s.release(p) }) },
    ];
}
"#;
    let prog = load(spec, "three_weak");
    let report = check_both(&prog);
    let Outcome::TemporalViolated { name, trace, ending } = &report.outcome else {
        panic!("expected temporal violation, got {:?}", report.outcome);
    };
    assert_eq!(name, "State::progress");
    assert_eq!(
        trace.len(),
        4,
        "expected minimal 4-state lasso, got {} states: {trace:?}",
        trace.len()
    );
    let Ending::Back { to: 1, step } = ending else {
        panic!("expected loop back to state index 1, got {ending:?}");
    };
    let action_name = |a: Option<ActionId>| a.map(|id| prog.actions[id.0 as usize].name.as_str());
    let names: Vec<Option<&str>> = trace.iter().map(|s| action_name(s.action)).collect();
    assert_eq!(
        names,
        vec![None, Some("State::request"), Some("State::request"), Some("State::acquire")]
    );
    assert_eq!(action_name(step.action), Some("State::release"));
}

#[test]
fn weak_fairness_lasso_picks_closer_taken_over_detour_disabled() {
    // At x == 0 -> x == 1 -> x == 0, `tick` is taken in 1 step; disabling `tick` requires a
    // 2-step detour through x == 2 -> x == 3 -> x == 0. The cycle should take `tick` (2 states).
    let spec = r#"
struct State { x: 0..=3 }
impl State {
    action init() -> State { State { x: 0 } }
    action tick(self) -> State { require self.x == 0; Self { x: 1 } }
    action back(self) -> State { require self.x == 1; Self { x: 0 } }
    action detour1(self) -> State { require self.x == 0; Self { x: 2 } }
    action detour2(self) -> State { require self.x == 2; Self { x: 3 } }
    action detour_back(self) -> State { require self.x == 3; Self { x: 0 } }
    action next(self) -> State {
        any { self.tick(), self.back(), self.detour1(), self.detour2(), self.detour_back() }
    }
    fn reaches_three() -> Temporal { eventually(fn(s: State) { s.x == 3 }) }
}
model m {
    init = State::init;
    next = State::next;
    properties = [State::reaches_three];
    fairness = [weakly_fair(State::tick)];
}
"#;
    let report = check_both(&load(spec, "m"));
    let Outcome::TemporalViolated { trace, ending, .. } = &report.outcome else {
        panic!("expected temporal violation, got {:?}", report.outcome);
    };
    assert_eq!(trace.len(), 2, "expected 2-state cycle taking `tick`, got {trace:?}");
    assert!(matches!(ending, Ending::Back { to: 0, .. }));
}

#[test]
fn mixed_weak_and_strong_fairness_lasso_extends_when_closing_enables_strong() {
    // `a` is weakly fair and enabled at x==0,1; `b` is strongly fair and enabled ONLY at x==2.
    // Cycle 0 -> 1 -> 2 -> 0 disables `a` at x==2, which touches `b`'s enabled state (x==2),
    // so strong fairness on `b` forces taking `b` (2 -> 3 -> 0) before closing cleanly.
    let spec = r#"
struct State { x: 0..=3, done: Bool }
impl State {
    action init() -> State { State { x: 0, done: false } }
    action s01(self) -> State { require self.x == 0; Self { ..self, x: 1 } }
    action s12(self) -> State { require self.x == 1; Self { ..self, x: 2 } }
    action s20(self) -> State { require self.x == 2; Self { ..self, x: 0 } }
    action b(self) -> State { require self.x == 2; Self { ..self, x: 3 } }
    action s30(self) -> State { require self.x == 3; Self { ..self, x: 0 } }
    action a(self) -> State { require self.x <= 1; Self { x: 0, done: true } }
    action next(self) -> State {
        any { self.s01(), self.s12(), self.s20(), self.b(), self.s30(), self.a() }
    }
    fn finishes() -> Temporal { eventually(fn(s: State) { s.done }) }
}
model m {
    init = State::init;
    next = State::next;
    properties = [State::finishes];
    fairness = [weakly_fair(State::a), strongly_fair(State::b)];
}
"#;
    let prog = load(spec, "m");
    let report = check_both(&prog);
    let Outcome::TemporalViolated { trace, ending, .. } = &report.outcome else {
        panic!("expected temporal violation, got {:?}", report.outcome);
    };
    let xs: Vec<i64> = trace
        .iter()
        .map(|s| match s.fields[0] {
            Value::Int(n) => n,
            ref other => panic!("expected int, got {other:?}"),
        })
        .collect();
    assert!(xs.contains(&3), "strong fairness on `b` must be taken in cycle: {xs:?}, {ending:?}");
}

#[test]
fn later_parts_can_need_new_fairness_labels_on_the_same_states() {
    let src = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { Self { x: 0 } }
            action next(self) -> State { any x in 0..=2 { Self { x } } }
            action advance(self) -> State { Self { x: (self.x + 1) % 3 } }
            action reverse(self) -> State { Self { x: (self.x + 2) % 3 } }
            action partial(self) -> State {
                require 1 / self.x == 1;
                Self { x: 0 }
            }
            action reverse_or_partial(self) -> State { any { self.reverse(), self.partial() } }
            action to_two(self) -> State {
                require 1 / (2 - self.x) >= 0;
                Self { x: 2 }
            }
        }
        fn forward() -> Temporal {
            always(eventually(fn(s: State, t: State) { t.x == (s.x + 1) % 3 }))
        }
        fn backward() -> Temporal {
            always(eventually(fn(s: State, t: State) { t.x == (s.x + 2) % 3 }))
        }
        fn twice() -> Temporal { forward() && forward() }
        fn both() -> Temporal { forward() && backward() }
        fn seen_two() -> Temporal { always(eventually(fn(s: State) { s.x == 2 })) }
        fn seen_zero() -> Temporal { always(eventually(fn(s: State) { s.x == 0 })) }
        model early {
            init = State::init;
            next = State::next;
            fairness = [strongly_fair(State::advance), weakly_fair(State::reverse_or_partial)];
            properties = [twice];
        }
        model late_edge { ..early; properties = [forward, backward]; }
        model late_part { ..early; properties = [both]; }
        model forward_only { ..late_edge; fairness = [strongly_fair(State::advance)]; }
        model states {
            ..early;
            fairness = [weakly_fair(State::to_two)];
            properties = [seen_two];
        }
        model late_state { ..states; properties = [seen_two, seen_zero]; }
    "#;
    let run = |model| check_both(&load(src, model));

    // The candidates for !forward and !backward both visit all three states, but
    // use opposite edges. A reverse step witnesses reverse_or_partial before
    // partial is tried. A forward step from 0 needs the second arm and fails.
    assert_eq!(run("early").outcome, Outcome::Ok);
    assert_eq!(lasso(&run("forward_only")), (vec![0, 1, 2], 0));

    // !seen_two only needs enabledness on {0, 1}. !seen_zero adds state 2.
    assert_eq!(run("states").outcome, Outcome::Ok);
    for (model, unchecked) in
        [("late_edge", "backward"), ("late_part", "both"), ("late_state", "seen_zero")]
    {
        let report = run(model);
        assert_eq!(report.unchecked, [unchecked], "{model}");
        let Outcome::Error { message, .. } = &report.outcome else {
            panic!("{model}: {:?}", report.outcome);
        };
        assert_eq!(message, "evaluating the fairness: division by zero", "{model}");
    }
}

#[test]
fn named_atoms_share_columns_across_parts_but_keep_property_order() {
    use spock_engine::{Options, RawSeedResult, seed_with};
    let src = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { Self { x: 0 } }
            action next(self) -> State { Self { x: 1 - self.x } }
            fn zero(self) -> Bool { self.x == 0 }
            fn moved(self, t: State) -> Bool { self.x != t.x }
            fn partial(self) -> Bool { 1 / self.x == 1 }
        }
        fn first() -> Temporal { eventually(State::zero) || eventually(State::moved) }
        fn second() -> Temporal { eventually(State::moved) && always(eventually(State::zero)) }
        fn bad() -> Temporal { eventually(State::partial) }
        fn later() -> Temporal { always(eventually(State::partial)) }
        model m { init = State::init; next = State::next; properties = [first, second]; }
        model err { ..m; properties = [first, second, bad, later]; }
    "#;
    let program = load(src, "m");
    seed_with(&program, &Options::default(), |seed| {
        let RawSeedResult::Ready(seed) = seed else { panic!("missing seed") };
        let plan = seed.live_plan().unwrap();
        assert_eq!((plan.parts.len(), plan.states.len(), plan.steps.len()), (3, 1, 1));
    });
    let report = check_both(&program);
    assert_eq!(lasso(&report), (vec![0], 0));
    assert!(
        matches!(report.outcome, Outcome::TemporalViolated { ref name, .. } if name == "second")
    );
    let report = check_both(&load(src, "err"));
    assert!(matches!(report.outcome, Outcome::Error { ref message, .. }
        if message == "evaluating bad: division by zero"));
}

#[test]
fn direct_labels_distinguish_step_ends_and_never_hide_partial_entries() {
    let src = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { Self { x: 0 } }
            action next(self) -> State { Self { x: 1 } }
        }
        fn source() -> Temporal { eventually(fn(s: State, t: State) { 0 == s.x }) }
        fn target() -> Temporal { eventually(fn(s: State, t: State) { t.x == 0 }) }
        fn visits() -> Temporal { all i in 0..=1 { eventually(fn(s: State) { i == s.x }) } }
        fn changed() -> Temporal { eventually(fn(s: State, t: State) { t.x != 0 }) }
        fn partial() -> Temporal { eventually(fn(s: State) { 1 / (1 - s.x) == 1 }) }
        model good {
            init = State::init;
            next = State::next;
            fairness = [weakly_fair(State::next)];
            properties = [visits, source, changed];
        }
        model wrong_end { ..good; properties = [target]; }
        model late { ..good; fairness = []; properties = [visits, partial]; }
    "#;
    assert_eq!(check_both(&load(src, "good")).outcome, Outcome::Ok);
    assert_eq!(lasso(&check_both(&load(src, "wrong_end"))), (vec![0, 1], 1));
    let report = check_both(&load(src, "late"));
    assert!(matches!(report.outcome, Outcome::Error { ref message, .. }
        if message == "evaluating partial: division by zero"));
}

#[test]
fn exported_liveness_preserves_sibling_binder_slots() {
    use spock_engine::{Options, RawSeedResult, seed_with};

    let readers = load(include_str!("../../../specs/readers_writers.spock"), "three");
    let opts = Options { workers: 1, ..Options::exact() };
    seed_with(&readers, &opts, |seed| {
        let RawSeedResult::Ready(raw) = seed else { panic!("expected an initial state") };
        let plan = raw.live_plan().unwrap();
        for predicates in [&plan.states, &plan.steps] {
            for actor in 1..=3 {
                assert!(
                    predicates.iter().any(|p| p.args == [Value::Bool(false), Value::Int(actor)])
                );
            }
        }
    });

    let source = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { Self { x: 0 } }
            action put(self, i: Int) -> State { Self { x: i } }
            action next(self) -> State { any i: 0..=1 { self.put(i) } }
            fn fair() -> Fairness {
                [all i in 0..=1 { weakly_fair(fn(s: State) { s.put(i) }) },
                 weakly_fair(State::next)]
            }
            fn visits() -> Temporal {
                (all i in 0..=1 { always(eventually(fn(s: State) { s.x == i })) })
                && (all j in 0..=1 { always(eventually(fn(s: State) { s.x == j })) })
            }
        }
        model m {
            init = State::init;
            next = State::next;
            properties = [State::visits];
            fairness = State::fair;
        }
    "#;
    let p = load(source, "m");
    seed_with(&p, &opts, |seed| {
        let RawSeedResult::Ready(raw) = seed else { panic!("expected an initial state") };
        let plan = raw.live_plan().unwrap();
        assert!(plan.steps.iter().any(|p| p.args.is_empty()));
        assert!(plan.states.iter().any(|p| p.args == [Value::Int(0), Value::Bool(false)]));
        for (pred, states) in
            plan.states.iter().map(|p| (p, 1)).chain(plan.steps.iter().map(|p| (p, 2)))
        {
            let f = &raw.lowered_program().fns[pred.f.index()];
            assert_eq!(pred.args.len() + states, f.params as usize);
        }
    });
    assert_eq!(check_both(&p).outcome, Outcome::Ok);
}

#[test]
fn fair_successors_and_steps_to_compare_copied_fields_and_handle_stutters() {
    let source = r#"
        struct State { x: Int, y: Int }
        impl State {
            action init() -> State { Self { x: 0, y: 0 } }
            action stay(self) -> State { Self { ..self, x: self.x } }
            action flip(self) -> State { Self { ..self, x: 1 - self.x } }
            action maybe_flip(self) -> State { any { self.stay(), self.flip() } }
            action next(self) -> State {
                any { self.flip(), Self { x: 1 - self.x, y: 1 - self.y } }
            }
            fn targets(self, next: State) -> Bool {
                steps_to(self.stay(), self) &&
                (steps_to(self.maybe_flip(), next) == (self.y == next.y))
            }
            fn off_diagonal() -> Temporal { eventually(fn(s: State) { s.x != s.y }) }
            fn impossible() -> Temporal { eventually(fn(s: State) { s.x == 2 }) }
        }
        model flip {
            init = State::init;
            next = State::next;
            step_properties = [State::targets];
            fairness = [weakly_fair(State::maybe_flip)];
            properties = [State::off_diagonal];
        }
        model stationary { ..flip; fairness = [weakly_fair(State::stay)]; }
        model cycle { ..flip; properties = [State::impossible]; }
    "#;
    let run = |model| check_both(&load(source, model));

    // On the diagonal only flip leaves it. The other edge agrees on x but
    // changes the copied y, so it cannot discharge fairness for maybe_flip.
    let report = run("flip");
    assert_eq!(report.distinct, 4);
    assert_eq!(report.outcome, Outcome::Ok);
    // stay reaches self for steps_to, but has no changing step for fairness.
    assert!(matches!(
        run("stationary").outcome,
        Outcome::TemporalViolated { ending: Ending::Stutters, .. }
    ));
    // The second branch of maybe_flip supplies a genuine fair cycle.
    assert!(matches!(
        run("cycle").outcome,
        Outcome::TemporalViolated { ending: Ending::Back { .. }, .. }
    ));
}

#[test]
fn successor_probes_evaluate_all_fields_but_stop_after_a_matching_arm() {
    let source = r#"
        struct State { x: Int, y: Int }
        impl State {
            action init() -> State { Self { x: 0, y: 0 } }
            action next(self) -> State { Self { ..self, x: 1 - self.x } }
            action partial(self) -> State { Self { ..self, x: 2, y: 1 / self.y } }
            action ordered(self) -> State { any { self.next(), self.partial() } }
            fn reaches(self, next: State) -> Bool { steps_to(self.ordered(), next) }
            fn misses(self, next: State) -> Bool { !steps_to(self.partial(), next) }
            fn impossible() -> Temporal { eventually(fn(s: State) { s.x == 2 }) }
        }
        model first {
            init = State::init;
            next = State::next;
            step_properties = [State::reaches];
            fairness = [weakly_fair(State::ordered)];
            properties = [State::impossible];
        }
        model target_error { ..first; step_properties = [State::misses]; }
        model change_error { ..first; fairness = [weakly_fair(State::partial)]; }
    "#;
    let run = |model| check_both(&load(source, model));
    assert!(matches!(
        run("first").outcome,
        Outcome::TemporalViolated { ending: Ending::Back { .. }, .. }
    ));
    // x alone decides both comparisons, but evaluating y still fails.
    for model in ["target_error", "change_error"] {
        let report = run(model);
        let Outcome::Error { message, .. } = report.outcome else {
            panic!("{model}: {:?}", report.outcome);
        };
        assert!(message.contains("division by zero"), "{model}: {message}");
    }
}
