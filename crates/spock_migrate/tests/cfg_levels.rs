use spock_migrate::{MigrateOptions, migrate_str};

const MODEL: &str = r#"
---- MODULE Explicit ----
EXTENDS Naturals, TLC
CONSTANT Nodes
VARIABLE x
Init == x = 0
Next == x' = x
Disabled == FALSE
Maybe == Disabled \/ Next
Empty == TRUE
Named == x
====
"#;

#[test]
fn explicitly_configured_constant_roots_are_invalid_even_without_deadlock_checking() {
    for (init, next, kind) in
        [("Empty", "Next", "INIT"), ("Init", "Disabled", "NEXT"), ("Init", "Empty", "NEXT")]
    {
        let cfg = format!("INIT {init} NEXT {next} CHECK_DEADLOCK FALSE");
        let err = migrate_str(MODEL, Some(&cfg), &MigrateOptions::default()).unwrap_err();
        assert!(err.contains(kind), "{err}");
    }
    migrate_str(MODEL, Some("INIT Init NEXT Maybe"), &MigrateOptions::default()).unwrap();
}

#[test]
fn invalid_symmetry_cannot_silently_turn_into_a_successful_full_search() {
    for (body, nodes) in [
        ("5", "{a,b}"),
        ("{1,2}", "{a,b}"),
        ("{Named}", "{a,b}"),
        ("Permutations({1,2})", "{a,b}"),
        ("Permutations(Nodes)", "{1,2}"),
    ] {
        let src = MODEL.replace("====", &format!("Sym == {body}\n===="));
        let cfg = format!("CONSTANT Nodes = {nodes} INIT Init NEXT Next SYMMETRY Sym");
        let err = migrate_str(&src, Some(&cfg), &MigrateOptions::default()).unwrap_err();
        assert!(err.contains("SYMMETRY"), "{body}: {err}");
    }
    let src = MODEL.replace("====", "Sym == Permutations(Nodes)\n====");
    migrate_str(
        &src,
        Some("CONSTANT Nodes = {a,b} INIT Init NEXT Next SYMMETRY Sym"),
        &MigrateOptions::default(),
    )
    .unwrap();
}

#[test]
fn substitutions_have_two_resolved_ends_and_matching_arity() {
    let src = MODEL.replace("====", "a == 1\nb == 2\nc == 3\nF(y) == y\n====");
    for setting in [
        "a <- b b <- c",
        "b <- c a <- b",
        "a <- a",
        "a <- Missing",
        "Missing <- b",
        "a <- [Missing] b",
        "a <- x",
        "a <- F",
        "F <- b",
    ] {
        let cfg = format!("CONSTANT {setting} INIT Init NEXT Next");
        let err = migrate_str(&src, Some(&cfg), &MigrateOptions::default()).unwrap_err();
        assert!(err.contains(".cfg"), "{setting}: {err}");
    }
    migrate_str(
        &src,
        Some("CONSTANT a <- c b <- c INIT Init NEXT Next"),
        &MigrateOptions::default(),
    )
    .unwrap();
}

#[test]
fn a_state_dependent_override_controls_the_actual_transition() {
    let src = r#"
---- MODULE StateOverride ----
EXTENDS Naturals
VARIABLE x
c == 1
G == (x + 1) % 3
Init == x = 1
Next == x' = c
====
"#;
    for optimize in [true, false] {
        let options = MigrateOptions { optimize, ..Default::default() };
        let result =
            migrate_str(src, Some("CONSTANT c <- G INIT Init NEXT Next"), &options).unwrap();
        let program = spock_types::load("state.spock", &result.code, None)
            .unwrap_or_else(|errs| panic!("{errs:?}\n{}", result.code));
        let report = spock_engine::check(&program, &spock_engine::Options::exact());
        assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{}", result.code);
        assert_eq!(report.distinct, 3, "{}", result.code);
        assert_eq!(report.generated, 4, "{}", result.code);
    }
}

#[test]
fn a_recursive_override_is_rejected_before_expanding_the_model() {
    let src = MODEL.replace("====", "Replacement == Init /\\ x = 0\n====");
    let cfg = "CONSTANT Init <- Replacement INIT Init NEXT Next";
    let err = migrate_str(&src, Some(cfg), &MigrateOptions::default()).unwrap_err();
    assert!(err.contains("recursive"), "{err}");
}

#[test]
fn ordinary_temporal_modalities_require_stutter_invariant_actions() {
    let cfg = "INIT Init NEXT Next PROPERTY Live";
    for (body, required) in [
        ("[]<>([](x' = 1))", "[A]_v"),
        ("[]Next", "[A]_v"),
        ("[](ENABLED Next => x' = 1)", "[A]_v"),
        ("<>Changes(1)", "<<A>>_v"),
        ("<>UNCHANGED x", "<<A>>_v"),
        ("[]<<Next>>_x", "[A]_v"),
        ("<>[Next]_x", "<<A>>_v"),
    ] {
        let src = MODEL.replace("====", &format!("Changes(v) == x' = v\nLive == {body}\n===="));
        let err = migrate_str(&src, Some(cfg), &MigrateOptions::default()).unwrap_err();
        assert!(err.contains("PROPERTY Live") && err.contains(required), "{body}: {err}");
    }
}

#[test]
fn state_and_temporal_operands_do_not_expose_nested_actions() {
    let cfg = "INIT Init NEXT Next PROPERTY Live";
    for body in [
        "[]<>(Named = 0)",
        "[]ENABLED (x' = 1)",
        "[]Alias",
        "[]WF_x(Next)",
        "<>SF_x(Next)",
        "[][Next]_x",
        "<><<Next>>_x",
        "[]Can(Next)",
    ] {
        let src = MODEL.replace(
            "====",
            &format!("Alias == <>Init\nCan(a) == ENABLED a\nLive == {body}\n===="),
        );
        migrate_str(&src, Some(cfg), &MigrateOptions::default())
            .unwrap_or_else(|err| panic!("{body}: {err}"));
    }
}

#[test]
fn temporal_modalities_respect_scoped_operands() {
    let cfg = "INIT Init NEXT Next PROPERTY Live";
    for body in
        ["[]<>(lab:: x' = 1)", "[]<>(LET a == 1 IN x' = a)", "[]<>(LET A(v) == x' = v IN A(1))"]
    {
        let src = MODEL.replace("====", &format!("Live == {body}\n===="));
        migrate_str(&src, Some(cfg), &MigrateOptions::default())
            .unwrap_or_else(|err| panic!("{body}: {err}"));
    }
}

#[test]
fn configured_invariants_must_not_read_a_successor() {
    let cfg = "INIT Init NEXT Next INVARIANT Inv";
    for body in ["UNCHANGED x", "Next", "Keep(x)", "TRUE \\/ x' = 1", "Alias"] {
        let src = MODEL.replace(
            "====",
            &format!("Keep(y) == UNCHANGED y\nAlias == Keep(x)\nInv == {body}\n===="),
        );
        let err = migrate_str(&src, Some(cfg), &MigrateOptions::default()).unwrap_err();
        assert!(err.contains("INVARIANT Inv") && err.contains("state predicate"), "{body}: {err}");
    }
    for body in ["ENABLED Next", "Can(Next)", "x = 0"] {
        let src = MODEL.replace("====", &format!("Can(a) == ENABLED a\nInv == {body}\n===="));
        migrate_str(&src, Some(cfg), &MigrateOptions::default())
            .unwrap_or_else(|e| panic!("{body}: {e}"));
    }
}
