//! Contract checks are observable even when their result is unused or their state is projected.
use spock_engine::{Backend, Options, Outcome, check_on};
use spock_ir::Value;

const MODEL: &str = r#"
fn bump(n: Int) -> Int requires n >= 0 ensures result == n + 1 {
    let n = n + 1;
    n
}
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action advance(self, by: Int) -> State
        requires by > 0
        ensures result.x > self.x
    {
        require self.x < 2;
        let unused = bump(self.x);
        State { x: self.x + by }
    }
    action next(self) -> State { self.advance(1) }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;

fn each(source: &str, inspect: impl Fn(Outcome)) {
    let program = spock_types::load("test.spock", source, None)
        .unwrap_or_else(|d| panic!("{}", d.render("test.spock", source)));
    program.validate().unwrap();
    for backend in [Backend::Vm, Backend::MachineCode] {
        for workers in [1, 4] {
            let options =
                Options { workers, progress: false, max_distinct: Some(10), ..Options::default() };
            inspect(check_on(&program, &options, backend).outcome);
        }
    }
}

#[test]
fn check_the_entry_even_when_the_return_value_is_unused() {
    let source = MODEL.replace("bump(self.x)", "bump(-self.x)");
    each(&source, |outcome| {
        let Outcome::ContractViolated {
            name,
            post: false,
            args,
            result: None,
            span: Some(span),
            trace,
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!(name, "bump");
        assert_eq!(args, [Value::Int(-1)]);
        assert_eq!(&source[span.lo as usize..span.hi as usize], "requires n >= 0");
        assert_eq!(trace.len(), 2);
    });
}

#[test]
fn postcondition_sees_original_parameters_and_actual_return() {
    let source = MODEL.replace("== n + 1", "== n + 2");
    each(&source, |outcome| {
        let Outcome::ContractViolated { name, post: true, args, result, trace, .. } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!(name, "bump");
        assert_eq!(args, [Value::Int(0)]);
        assert_eq!(result, Some(Value::Int(1)));
        assert_eq!(trace.len(), 1);
    });
}

#[test]
fn action_contract_precedes_a_closed_guard() {
    let source = MODEL.replace("advance(1)", "advance(0)").replace("self.x < 2", "false");
    each(&source, |outcome| {
        let Outcome::ContractViolated { name, post: false, args, result: None, .. } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!(name, "State::advance");
        assert!(
            matches!(&args[..], [Value::Struct(_, fields), Value::Int(0)] if fields == &[Value::Int(0)])
        );
    });
}

#[test]
fn action_postcondition_records_the_failing_successor() {
    let source = MODEL.replace("result.x > self.x", "result.x < 2");
    each(&source, |outcome| {
        let Outcome::ContractViolated { name, post: true, args, result, trace, .. } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!(name, "State::advance");
        assert!(
            matches!(&args[..], [Value::Struct(_, fields), Value::Int(1)] if fields == &[Value::Int(1)])
        );
        assert!(matches!(result, Some(Value::Struct(_, fields)) if fields == [Value::Int(2)]));
        assert_eq!(trace.len(), 2);
    });
}

#[test]
fn initial_contract_failure_precedes_the_first_state() {
    let source = MODEL.replace("init() -> State", "init() -> State ensures result.x > 0");
    each(&source, |outcome| {
        let Outcome::ContractViolated { name, post: true, trace, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(name, "State::init");
        assert!(trace.is_empty());
    });
}

#[test]
fn a_disabled_step_has_no_postcondition_and_a_dead_branch_has_no_precondition() {
    let source = MODEL.replace("bump(self.x)", "if self.x < 2 { bump(self.x) } else { bump(-1) }");
    each(&source, |outcome| assert!(matches!(outcome, Outcome::Ok), "{outcome:?}"));
}

#[test]
fn invalid_bound_constant_is_a_failure_even_before_a_state_uses_it() {
    let source =
        format!("type Pos = Int where self > 0; const A: (Pos, Seq<Pos>) = (1,[0]);\n{MODEL}");
    each(&source, |outcome| {
        let Outcome::ContractViolated { name, post: true, trace, result, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(name, "where const A");
        assert_eq!(
            result,
            Some(Value::Tuple(vec![Value::Int(1), Value::Seq(vec![Value::Int(0)])]))
        );
        assert!(trace.is_empty());
    });
}

#[test]
fn nested_refinements_visit_only_present_values_and_check_both_sides_of_maps() {
    let valid = r#"
type Pos = Int where self > 0;
struct State { a: Seq<Option<Pos>>, b: Map<Pos, Pos> }
impl State {
    action init() -> State { State { a: [None, Some(1)], b: { k -> k for k in {1} } } }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    each(valid, |outcome| assert!(matches!(outcome, Outcome::Ok), "{outcome:?}"));
    for (pattern, invalid, path) in [
        ("Some(1)", "Some(0)", "State.a"),
        ("k -> k for k in {1}", "k -> 1 for k in {0}", "State.b"),
        ("k -> k", "k -> 0", "State.b"),
    ] {
        each(&valid.replace(pattern, invalid), |outcome| {
            let Outcome::InvariantViolated { name, .. } = outcome else { panic!("{outcome:?}") };
            assert!(name.contains(path), "{name}");
        });
    }
}

#[test]
fn set_shortcuts_cannot_drop_a_later_failure_or_change_the_order_of_a_quantifier() {
    for (predicate, valid) in [
        ("0 in { guarded(n + self.x) for n in {0, 1} }", false),
        ("!((1,0) in { (a,b) for a in {0}, b in {guarded(self.x+1)} })", false),
        ("exists i in { guarded(n + self.x) for n in {0, 1} } { i == 0 }", false),
        ("exists i in { 1 - n + self.x for n in {0, 1} } { guarded(i) == 0 }", true),
    ] {
        let source = format!(
            r#"
fn guarded(n: Int) -> Int requires n == 0 {{ n }}
struct State {{ x: Int }}
impl State {{
    action init() -> State {{ State {{ x: 0 }} }}
    action next(self) -> State {{ self }}
    fn ok(self) -> Bool {{ {predicate} }}
}}
model m {{ init = State::init; next = State::next; deadlock = false; invariants = [State::ok]; }}
"#
        );
        each(&source, |outcome| {
            if valid {
                assert!(matches!(outcome, Outcome::Ok), "{predicate}: {outcome:?}");
            } else {
                assert!(
                    matches!(&outcome, Outcome::ContractViolated { name, .. } if name == "guarded"),
                    "{predicate}: {outcome:?}"
                );
            }
        });
    }
}
