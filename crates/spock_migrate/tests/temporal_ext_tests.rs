//! Tests for RFD0027 temporal operators in `spock_migrate`:
//! - TLA+ parsing of `-+->`, `\EE`, `\AA`
//! - TLA+ -> Spock emission (`guarantees`, `exists_var`, `forall_var`, `after(x)`)
//! - Spock -> TLA+ & Quint export
//! - End-to-end Spock <-> TLA+ roundtrips verified against `spock_syntax`, `spock_types`, and `spock_ir`.

use spock_ir::Temporal;
use spock_migrate::{
    ExportOptions, ExportTarget, MigrateOptions,
    ast::{ExprKind, InfixOp, QuantKind},
    export_spock_str, migrate_str,
    parse::parse_tla,
};

#[test]
fn parse_tla_guarantees_and_temporal_quantifiers() {
    let tla = r#"
---- MODULE TemporalParse ----
VARIABLES x

P1 == (x = 0) -+-> (x = 0)
P2 == \EE h : h = 0 /\ [](h' = h)
P3 == \EE a, b : a = b /\ [](a' = b')
P4 == \AA f : [](f' = f)
P5 == \AA f, g : [](f' = g)
P6 == \E u : u = x
P7 == \A u : u = x
====
"#;
    let m = parse_tla(tla).expect("parse_tla should succeed");
    let def = |name: &str| &m.defs.iter().find(|d| d.name == name).unwrap().body.kind;

    assert!(matches!(def("P1"), ExprKind::Infix(InfixOp::Guarantees, _, _)));
    assert!(matches!(
        def("P2"),
        ExprKind::TemporalQuant { kind: QuantKind::Exists, vars, .. } if vars == &["h"]
    ));
    assert!(matches!(
        def("P3"),
        ExprKind::TemporalQuant { kind: QuantKind::Exists, vars, .. } if vars == &["a", "b"]
    ));
    assert!(matches!(
        def("P4"),
        ExprKind::TemporalQuant { kind: QuantKind::Forall, vars, .. } if vars == &["f"]
    ));
    assert!(matches!(
        def("P5"),
        ExprKind::TemporalQuant { kind: QuantKind::Forall, vars, .. } if vars == &["f", "g"]
    ));
    // Ordinary first-order unbounded quantifiers stay `UnboundedQuant`.
    assert!(matches!(
        def("P6"),
        ExprKind::UnboundedQuant { kind: QuantKind::Exists, vars, .. } if vars == &["u"]
    ));
    assert!(matches!(
        def("P7"),
        ExprKind::UnboundedQuant { kind: QuantKind::Forall, vars, .. } if vars == &["u"]
    ));
}

#[test]
fn migrate_tla_guarantees_to_spock_parses_and_validates() {
    let tla = r#"
---- MODULE HandshakeAG ----
VARIABLES req, ack

TypeOK == req \in BOOLEAN /\ ack \in BOOLEAN
Init == req = FALSE /\ ack = FALSE
Next == (req' = ~req /\ ack' = ack) \/ (ack' = req /\ req' = req)
Spec == Init /\ [][Next]_<<req, ack>>

EnvContract == (req = FALSE) /\ [](~ack => req' = req)
SysContract == (ack = FALSE) /\ [](ack' => req)
HandshakeAG == EnvContract -+-> SysContract
====
"#;
    let cfg = "SPECIFICATION Spec\nPROPERTIES HandshakeAG\n";
    let res = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migrate");
    assert!(res.code.contains("guarantees("), "expected guarantees(..):\n{}", res.code);
    spock_syntax::parse(&res.code)
        .unwrap_or_else(|e| panic!("spock_syntax parse failed: {e:?}\n{}", res.code));
    assert!(res.typecheck_errors.is_empty(), "errors: {:?}\n{}", res.typecheck_errors, res.code);
    let program = spock_types::load("handshake_ag.spock", &res.code, None)
        .unwrap_or_else(|e| panic!("typecheck failed: {e}\n{}", res.code));
    program.validate().expect("IR validation should pass");
    assert!(
        program.model.properties.iter().any(|p| matches!(p.formula, Temporal::Guarantees(..))),
        "expected Temporal::Guarantees in {:?}",
        program.model.properties
    );
}

#[test]
fn migrate_tla_exists_var_and_forall_var_with_primed_vars_and_unchanged() {
    let tla = r#"
---- MODULE TemporalQuantImport ----
EXTENDS Naturals
VARIABLES out, flag

TypeOK == out \in 0..2 /\ flag \in BOOLEAN
Init == out = 0 /\ flag = FALSE
Next == (out' = 1 /\ flag' = TRUE) \/ (out' = out /\ flag' = flag)
Spec == Init /\ [][Next]_<<out, flag>>

Prophecy ==
    \EE guess :
        /\ guess \in 0..2
        /\ out = 0
        /\ [][(out = 0 /\ out' = guess /\ guess' = guess) \/ UNCHANGED <<out, guess>>]_<<out, guess>>

MultiHidden ==
    \EE a, b :
        /\ a \in BOOLEAN
        /\ b \in {0, 2, 5}
        /\ [](a' = ~a /\ UNCHANGED b)

AllFaults ==
    \AA fault :
        (fault \in 0..1 /\ [](fault' \in 0..1)) =>
            []((fault' = fault) \/ (out' = out))
====
"#;
    let cfg = "SPECIFICATION Spec\nPROPERTIES Prophecy MultiHidden AllFaults\n";
    let res = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migrate");

    assert!(res.code.contains("exists_var guess: 0..=2"), "missing typed guess:\n{}", res.code);
    assert!(res.code.contains("after(guess)"), "missing after(guess):\n{}", res.code);
    assert!(
        res.code.contains("exists_var a: Bool,") && res.code.contains("b in {0, 2, 5}"),
        "missing multi-binder exists_var:\n{}",
        res.code
    );
    assert!(res.code.contains("after(a)"), "missing after(a):\n{}", res.code);
    assert!(res.code.contains("after(b)"), "missing after(b):\n{}", res.code);
    assert!(res.code.contains("forall_var fault: 0..=1"), "missing forall_var:\n{}", res.code);
    assert!(res.code.contains("after(fault)"), "missing after(fault):\n{}", res.code);

    spock_syntax::parse(&res.code)
        .unwrap_or_else(|e| panic!("spock_syntax parse failed: {e:?}\n{}", res.code));
    assert!(res.typecheck_errors.is_empty(), "errors: {:?}\n{}", res.typecheck_errors, res.code);
    let program = spock_types::load("tq.spock", &res.code, None)
        .unwrap_or_else(|e| panic!("typecheck failed: {e}\n{}", res.code));
    program.validate().expect("IR validation should pass");
    assert_eq!(program.model.properties.len(), 3);
    assert!(matches!(program.model.properties[0].formula, Temporal::ExistsVar { .. }));
    assert!(matches!(
        &program.model.properties[1].formula,
        Temporal::ExistsVar { body, .. } if matches!(body.as_ref(), Temporal::ExistsVar { .. })
    ));
    assert!(matches!(program.model.properties[2].formula, Temporal::ForallVar { .. }));
}

#[test]
fn migrate_tla_temporal_quant_uninferable_domain_falls_back_gracefully() {
    let tla = r#"
---- MODULE UnconstrainedHidden ----
VARIABLES x

TypeOK == x \in BOOLEAN
Init == x = FALSE
Next == x' = ~x
Spec == Init /\ [][Next]_x

Mystery == \EE h : [](h' = h)
====
"#;
    let cfg = "SPECIFICATION Spec\nPROPERTIES Mystery\n";
    let res = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migrate");
    assert!(res.code.contains("exists_var h:"), "expected exists_var h:\n{}", res.code);
    assert!(res.code.contains("TODO(migrate)"), "expected TODO comment:\n{}", res.code);
    assert!(res.code.contains("after(h)"), "expected after(h):\n{}", res.code);
    assert!(
        res.diagnostics.iter().any(|d| d.message.contains("finite domain")),
        "expected finite domain diagnostic, got {:?}",
        res.diagnostics
    );
    // Must still parse cleanly as valid Spock syntax!
    spock_syntax::parse(&res.code)
        .unwrap_or_else(|e| panic!("spock_syntax parse failed: {e:?}\n{}", res.code));
}

#[test]
fn export_guarantees_exists_var_forall_var_to_tla_and_quint() {
    let spock = r#"
type Val;
struct State {
    req: Bool,
    ack: Bool,
    out: Option<Val>,
}
impl State {
    action init() -> State {
        State { req: false, ack: false, out: None }
    }
    action next(self) -> State {
        Self { ..self, req: !self.req }
    }
    fn step_ok(self, next: State) -> Bool {
        !self.ack ==> next.req == self.req
    }
}
fn env_contract() -> Temporal {
    (fn(s: State) { !s.req }) && always(State::step_ok)
}
fn sys_contract() -> Temporal {
    (fn(s: State) { !s.ack }) && always(fn(s: State, next: State) { next.ack ==> s.req })
}
fn ag_prop() -> Temporal {
    guarantees(env_contract(), sys_contract())
}
fn prophecy_prop() -> Temporal {
    exists_var guess: Val {
        (fn(s: State) { s.out == None || s.out == Some(guess) })
            && always(fn(s: State, next: State) {
                (s.out == None && next.out == Some(guess) && after(guess) == guess)
                    || (next.out == s.out && after(guess) == guess)
            })
    }
}
fn fault_prop() -> Temporal {
    forall_var fault: 0..=1 {
        always(fn(s: State, next: State) {
            after(fault) == fault || next.req != s.req
        })
    }
}
model m {
    type Val = {v1, v2};
    init = State::init;
    next = State::next;
    properties = [ag_prop, prophecy_prop, fault_prop];
    deadlock = false;
}
"#;

    let tla = export_spock_str(spock, ExportTarget::Tla, &ExportOptions::default()).expect("tla");
    assert!(tla.warnings.is_empty(), "unexpected TLA+ warnings: {:?}", tla.warnings);
    assert!(tla.code.contains("-+->"), "missing -+-> in:\n{}", tla.code);
    assert!(tla.code.contains("\\EE guess :"), "missing \\EE guess in:\n{}", tla.code);
    assert!(tla.code.contains("guess'"), "missing primed guess' in:\n{}", tla.code);
    assert!(tla.code.contains("\\AA fault :"), "missing \\AA fault in:\n{}", tla.code);
    assert!(tla.code.contains("fault'"), "missing primed fault' in:\n{}", tla.code);
    // Exported TLA+ must parse cleanly with tree-sitter-tlaplus!
    parse_tla(&tla.code)
        .unwrap_or_else(|e| panic!("exported TLA+ failed to parse: {e}\n{}", tla.code));

    // Quint has no native equivalents and should emit specific warnings.
    let qnt =
        export_spock_str(spock, ExportTarget::Quint, &ExportOptions::default()).expect("quint");
    assert!(
        qnt.warnings.iter().any(|w| w.contains("guarantees")),
        "expected guarantees warning: {:?}",
        qnt.warnings
    );
    assert!(
        qnt.warnings.iter().any(|w| w.contains("exists_var")),
        "expected temporal quantifier warning: {:?}",
        qnt.warnings
    );
}

#[test]
fn roundtrip_spock_to_tla_to_spock_for_guarantees_and_temporal_quants() {
    let spock = r#"
struct State {
    req: Bool,
    ack: Bool,
    val: 0..=2,
}
impl State {
    action init() -> State {
        State { req: false, ack: false, val: 0 }
    }
    action next(self) -> State {
        Self { ..self, req: !self.req }
    }
}
fn ag_prop() -> Temporal {
    guarantees(
        (fn(s: State) { !s.req }) && always(fn(s: State, next: State) { !s.ack ==> next.req == s.req }),
        (fn(s: State) { !s.ack }) && always(fn(s: State, next: State) { next.ack ==> s.req })
    )
}
fn hidden_exists() -> Temporal {
    exists_var h: Bool {
        (fn(s: State) { s.req == h })
            && always(fn(s: State, next: State) { after(h) == !h || next.req == s.req })
    }
}
fn hidden_forall() -> Temporal {
    forall_var k: 0..=1 {
        always(fn(s: State, next: State) { after(k) == k || next.val == s.val })
    }
}
model m {
    init = State::init;
    next = State::next;
    properties = [ag_prop, hidden_exists, hidden_forall];
    deadlock = false;
}
"#;

    // 1. Spock -> TLA+
    let tla = export_spock_str(spock, ExportTarget::Tla, &ExportOptions::default()).expect("tla");
    assert!(tla.warnings.is_empty(), "warnings: {:?}", tla.warnings);
    parse_tla(&tla.code).expect("exported TLA+ parses");

    // 2. TLA+ -> Spock
    let migrated = migrate_str(&tla.code, tla.cfg.as_deref(), &MigrateOptions::default())
        .expect("migrate roundtrip");
    assert!(migrated.code.contains("guarantees("), "missing guarantees:\n{}", migrated.code);
    assert!(migrated.code.contains("exists_var h: Bool"), "missing exists_var:\n{}", migrated.code);
    assert!(migrated.code.contains("after(h)"), "missing after(h):\n{}", migrated.code);
    assert!(
        migrated.code.contains("forall_var k: 0..=1"),
        "missing forall_var:\n{}",
        migrated.code
    );
    assert!(migrated.code.contains("after(k)"), "missing after(k):\n{}", migrated.code);

    // 3. Emitted Spock parses, typechecks, and validates cleanly!
    spock_syntax::parse(&migrated.code)
        .unwrap_or_else(|e| panic!("roundtrip Spock failed to parse: {e:?}\n{}", migrated.code));
    assert!(
        migrated.typecheck_errors.is_empty(),
        "roundtrip Spock typecheck errors: {:?}\n{}",
        migrated.typecheck_errors,
        migrated.code
    );
    let program = spock_types::load("roundtrip.spock", &migrated.code, None)
        .unwrap_or_else(|e| panic!("roundtrip load failed: {e}\n{}", migrated.code));
    program.validate().expect("roundtrip IR validation failed");
    assert!(program.model.properties.iter().any(|p| matches!(p.formula, Temporal::Guarantees(..))));
    assert!(
        program.model.properties.iter().any(|p| matches!(p.formula, Temporal::ExistsVar { .. }))
    );
    assert!(
        program.model.properties.iter().any(|p| matches!(p.formula, Temporal::ForallVar { .. }))
    );

    // 4. Spock -> TLA+ again (second export stays valid TLA+!)
    let tla2 = export_spock_str(&migrated.code, ExportTarget::Tla, &ExportOptions::default())
        .expect("second export");
    assert!(tla2.warnings.is_empty(), "second export warnings: {:?}", tla2.warnings);
    assert!(tla2.code.contains("-+->"), "second export missing -+->:\n{}", tla2.code);
    assert!(tla2.code.contains("\\EE"), "second export missing \\EE:\n{}", tla2.code);
    assert!(tla2.code.contains("\\AA"), "second export missing \\AA:\n{}", tla2.code);
    parse_tla(&tla2.code).expect("second exported TLA+ parses");
}

#[test]
fn export_refines_hiding_to_tla_with_ee() {
    let spock = r#"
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
struct State { out: Option<Val> }
impl State {
    action init() -> State { State { out: None } }
    action next(self) -> State {
        any v: Val { State { out: Some(v) } }
    }
    fn as_abs(self, guess: Val) -> AbsState {
        AbsState { out: self.out, prophecy: guess }
    }
}
model m {
    type Val = {v1, v2};
    init = State::init;
    next = State::next;
    refines = [abs_main via State::as_abs hiding guess: Val];
    deadlock = false;
}
"#;
    let tla = export_spock_str(spock, ExportTarget::Tla, &ExportOptions::default()).expect("tla");
    assert!(tla.code.contains("\\EE guess :"), "expected \\EE guess in:\n{}", tla.code);
    assert!(tla.code.contains("guess'"), "expected guess' in:\n{}", tla.code);
    parse_tla(&tla.code).unwrap_or_else(|e| {
        panic!("exported refines-hiding TLA+ failed to parse: {e}\n{}", tla.code)
    });

    let qnt =
        export_spock_str(spock, ExportTarget::Quint, &ExportOptions::default()).expect("quint");
    assert!(
        qnt.warnings.iter().any(|w| w.contains("exists_var")),
        "expected temporal quantifier warning in Quint export: {:?}",
        qnt.warnings
    );
}

#[test]
fn warn_when_while_plus_export_can_strengthen_a_prefix_guarantee() {
    let spock = r#"
struct State { done: Bool }
impl State {
    action init() -> State { Self { done: false } }
    action stay(self) -> State { self }
}
fn contract() -> Temporal {
    guarantees(fn(s: State) { true }, eventually(fn(s: State) { s.done }))
}
model m { init = State::init; next = State::stay; properties = [contract]; }
"#;
    let program = spock_types::load("prefix.spock", spock, None).unwrap();
    assert_eq!(
        spock_engine::check(&program, &spock_engine::Options::exact()).outcome,
        spock_engine::Outcome::Ok
    );
    let tla = export_spock_str(spock, ExportTarget::Tla, &ExportOptions::default()).unwrap();
    assert!(tla.warnings.iter().any(|w| w.contains("-+->") && w.contains("implication")));
}
