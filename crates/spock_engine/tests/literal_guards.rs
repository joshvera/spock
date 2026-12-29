use spock_engine::{Backend, Options, Outcome, check_on};

fn run(expression: &str, model: &str) -> Outcome {
    let source = r#"
const MODE: String;
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { self }
    fn inv(self) -> Bool { EXPR }
}
model off {
    const MODE = "off";
    init = State::init;
    next = State::next;
    invariants = [State::inv];
}
model on {
    const MODE = "on";
    init = State::init;
    next = State::next;
    invariants = [State::inv];
}
"#
    .replace("EXPR", expression);
    let program = spock_types::load("guards.spock", &source, Some(model))
        .unwrap_or_else(|d| panic!("{}", d.render("guards.spock", &source)));
    let opts = Options { workers: 1, ..Options::exact() };
    let native = check_on(&program, &opts, Backend::MachineCode);
    let vm = check_on(&program, &opts, Backend::Vm);
    assert_eq!(native.outcome, vm.outcome, "{expression}");
    assert!(native.unchecked.is_empty() && vm.unchecked.is_empty());
    native.outcome
}

#[test]
fn only_a_disabled_prefix_can_skip_a_failing_guard() {
    let or = r#"self.x != 0 || (MODE == "on" && self.x == 0 && 1 / self.x == 0)"#;
    assert!(matches!(run(or, "off"), Outcome::InvariantViolated { .. }));
    assert!(matches!(run(or, "on"), Outcome::Error { .. }));
    let and = r#"self.x == 0 && ("on" != MODE || self.x != 0 || 1 / self.x == 0)"#;
    assert_eq!(run(and, "off"), Outcome::Ok);
    assert!(matches!(run(and, "on"), Outcome::Error { .. }));
}

#[test]
fn a_later_constant_cannot_mask_a_demanded_error() {
    for expr in [
        r#"1 / self.x == 0 || (MODE == "on" && self.x == 0)"#,
        r#"self.x != 0 || (1 / self.x == 0 && MODE == "on")"#,
        r#"self.x == 0 && (1 / self.x == 0 || MODE == "off")"#,
    ] {
        assert!(matches!(run(expr, "off"), Outcome::Error { .. }), "{expr}");
    }
}

#[test]
fn a_shadowing_binding_is_not_a_model_constant() {
    let expr = r#"let MODE = "on"; self.x != 0 || (MODE == "on" && self.x == 0)"#;
    assert_eq!(run(expr, "off"), Outcome::Ok);
}
