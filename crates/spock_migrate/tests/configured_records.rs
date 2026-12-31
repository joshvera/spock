use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const SPEC: &str = r#"---- MODULE ModeTest ----
CONSTANT Mode
VARIABLE item
Extended == Mode = "extended"
Idle == IF Extended THEN [on |-> FALSE, plan |-> 0] ELSE [on |-> FALSE]
Init == item = Idle
Next == item' = [item EXCEPT !.on = TRUE]
Bad == ~item.on
===="#;

#[test]
fn model_flags_select_the_record_layout_and_pin_it() {
    for optimize in [true, false] {
        for (mode, check_plan) in [("extended", true), ("basic", false)] {
            let cfg = format!("CONSTANT Mode = \"{mode}\"\nINIT Init\nNEXT Next\nINVARIANT Bad\n");
            let result =
                migrate_str(SPEC, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                result.typecheck_errors.is_empty(),
                "{:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
            assert_eq!(result.code.contains("plan: Int"), check_plan);
            let run = |src: &str| {
                let p = spock_types::load("model.spock", src, None).unwrap();
                check(&p, &Options { workers: 1, ..Options::exact() })
            };
            let r = run(&result.code);
            assert!(
                matches!(r.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
            );
            let other = if check_plan { "basic" } else { "extended" };
            let changed = result
                .code
                .replace(&format!("const MODE = \"{mode}\""), &format!("const MODE = \"{other}\""));
            assert!(matches!(run(&changed).outcome, Outcome::AssumptionViolated { .. }));
        }
    }
}

#[test]
fn an_undeclared_name_in_the_inactive_layout_still_fails_import() {
    let cfg = "CONSTANT Mode = \"extended\"\nINIT Init\nNEXT Next\nINVARIANT Bad\n";
    let source = SPEC.replace("ELSE [on |-> FALSE]", "ELSE [on |-> Missing]");
    let result = migrate_str(&source, Some(cfg), &MigrateOptions::default());
    assert!(result.is_err() || !result.unwrap().typecheck_errors.is_empty());
}

const HELPERS: &str = r#"---- MODULE Configured ----
CONSTANT Mode, Enabled
VARIABLE item
Extended == Mode = "extended"
Plan(i) == [n |-> i]
Idle == IF Extended THEN [on |-> FALSE, plan |-> Plan(1)] ELSE [on |-> FALSE]
Init == item = Idle
Step == item' = [item EXCEPT !.on = TRUE]
Advance == item' = [item EXCEPT !.plan = Plan(2)]
Next == IF Extended THEN Advance ELSE (Enabled /\ Step)
Spec == Init /\ [][Next]_item
Bad == ~item.on
===="#;
const CFG: &str = "CONSTANTS Mode = \"basic\" Enabled = TRUE\nSPECIFICATION Spec\nINVARIANT Bad\n";

#[test]
fn helpers_for_alternative_record_layouts_are_specialized_together() {
    for optimize in [true, false] {
        let result =
            migrate_str(HELPERS, Some(CFG), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        let run = |src: &str| {
            let p = spock_types::load("model.spock", src, None).unwrap();
            check(&p, &Options { workers: 1, ..Options::exact() })
        };
        let r = run(&result.code);
        assert!(matches!(r.outcome,Outcome::InvariantViolated{trace,..} if trace.len()==2));
        let changed = result.code.replace("const MODE = \"basic\"", "const MODE = \"extended\"");
        assert!(
            matches!(run(&changed).outcome, Outcome::AssumptionViolated { .. }),
            "{}",
            result.code
        );
    }
}

#[test]
fn helpers_with_unknown_names_still_fail_in_the_inactive_branch() {
    for src in [
        HELPERS.replace("plan |-> Plan(1)", "plan |-> Missing(1)"),
        HELPERS.replace("Plan(1)", "Plan(1,2)"),
    ] {
        let result = migrate_str(&src, Some(CFG), &MigrateOptions::default());
        assert!(result.is_err() || !result.unwrap().typecheck_errors.is_empty());
    }
}

#[test]
fn shared_atom_carrier_never_permutes_fixed_sentinels() {
    let src=HELPERS.replace("CONSTANT Mode, Enabled","EXTENDS TLC\nCONSTANT Mode, Enabled, Worker, Node, Nobody\nSym == Permutations(Worker)").replace("Bad == ~item.on",r#"Preserved == Nobody \notin Worker /\ Nobody \notin Node /\ Worker \cap Node = {}
Bad == ~item.on"#);
    let cfg=CFG.replace("INVARIANT Bad","CONSTANTS Worker = {w1, w2} Node = {n1} Nobody = Nobody\nSYMMETRY Sym\nINVARIANTS Preserved Bad");
    let result = migrate_str(&src, Some(&cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    assert!(result.diagnostics.iter().any(|d| d.message.contains("SYMMETRY Sym disabled")));
    assert!(!result.code.contains("symmetry ="));
    let p = spock_types::load("model.spock", &result.code, None).unwrap();
    let r = check(&p, &Options { workers: 1, ..Options::exact() });
    assert!(
        matches!(r.outcome,Outcome::InvariantViolated{name,trace,..} if name.ends_with("bad") && trace.len()==2)
    );
}

#[test]
fn comparison_dispatch_never_orders_model_values_in_the_equality_mode() {
    let src = r#"---- MODULE Modes ----
EXTENDS Naturals
CONSTANTS Mode, Values, Nil
VARIABLE v
Accept(x, y) == \/ x = Nil
                \/ CASE Mode = "gt" -> x > y
                     [] Mode = "eq" -> x = y
                     [] OTHER -> FALSE
Init == v = Nil
Next == \E a \in Values : v' = a
TypeOK == v \in Values \cup {Nil}
Good == Accept(v,v)
===="#;
    let cfg = "CONSTANTS Mode = \"eq\" Values = {a,b} Nil = Nil\nINIT Init\nNEXT Next\nINVARIANTS TypeOK Good\n";
    for optimize in [false, true] {
        let out = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let run = |s: &str| {
            let p = spock_types::load("probe.spock", s, None).unwrap();
            check(&p, &Options { workers: 1, ..Options::exact() })
        };
        let report = run(&out.code);
        assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(report.distinct, 3);
        let changed = out.code.replace("const MODE = \"eq\"", "const MODE = \"gt\"");
        assert!(
            matches!(run(&changed).outcome, Outcome::AssumptionViolated { .. }),
            "{}",
            out.code
        );
    }
}

const CHANNEL: &str = r#"---- MODULE Channel ----
EXTENDS Sequences, FiniteSets, Naturals
CONSTANT Ordered
VARIABLE q
Empty == IF Ordered THEN <<>> ELSE {}
Init == q = Empty
Put == /\ q = Empty
       /\ q' = IF Ordered THEN Append(q,1) ELSE q \cup {1}
Take == /\ q # Empty
        /\ q' = IF Ordered THEN Tail(q) ELSE q \ {1}
Next == Put \/ Take
Spec == Init /\ [][Next]_q
Bound == IF Ordered THEN q = <<>> \/ q = <<1>> ELSE q = {} \/ q = {1}
===="#;

#[test]
fn configured_collection_layout_preserves_set_and_sequence_steps() {
    for optimize in [true, false] {
        for flag in ["TRUE", "FALSE"] {
            let cfg = format!("CONSTANT Ordered = {flag}\nSPECIFICATION Spec\nINVARIANT Bound\n");
            let out = migrate_str(
                CHANNEL,
                Some(&cfg),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let run = |src: &str| {
                let p = spock_types::load("channel.spock", src, None).unwrap();
                check(&p, &Options::exact())
            };
            let r = run(&out.code);
            assert_eq!(r.outcome, Outcome::Ok);
            assert_eq!((r.distinct, r.generated), (2, 3));
            let changed = out.code.replace(
                &format!("const ORDERED = {}", flag == "TRUE"),
                &format!("const ORDERED = {}", flag == "FALSE"),
            );
            assert!(matches!(run(&changed).outcome, Outcome::AssumptionViolated { .. }));
        }
    }
}

#[test]
fn collection_layout_does_not_discard_an_invalid_inactive_call() {
    let src = CHANNEL.replace("Append(q,1)", "Append(q)");
    let cfg = "CONSTANT Ordered = FALSE\nSPECIFICATION Spec\nINVARIANT Bound\n";
    let out = migrate_str(&src, Some(cfg), &MigrateOptions::default());
    assert!(out.is_err() || !out.unwrap().typecheck_errors.is_empty());
}
