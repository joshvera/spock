use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const CFG: &str = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
const CASES: &[(&str, &str)] = &[
    ("Tail(s) == <<99>>", "Tail(<<1, 2>>) = <<2>>"),
    ("Append(s, v) == <<99>>", "Append(<<1>>, 2) = <<1, 2>>"),
    ("SubSeq(s, a, b) == <<99>>", "SubSeq(<<1, 2, 3>>, 1, 2) = <<1, 2>>"),
];

fn run(imports: &str, definition: &str, predicate: &str, cfg: &str, optimize: bool) -> Outcome {
    let src = format!(
        r"---- MODULE M ----
EXTENDS Integers{imports}
VARIABLE x
{definition}
Init == x = 0
Next == x' = x
Inv == x # 0 \/ ({predicate})
===="
    );
    let result =
        migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() }).unwrap();
    assert!(
        result.typecheck_errors.is_empty(),
        "{src}\n{:?}\n{}",
        result.typecheck_errors,
        result.code
    );
    let p = spock_types::load("operator.spock", &result.code, None).unwrap();
    let report =
        check(&p, &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() });
    assert!(report.unchecked.is_empty());
    report.outcome
}

#[test]
fn declared_operators_can_disagree_with_the_sequence_builtins() {
    let mut misses = Vec::new();
    for &(definition, predicate) in CASES {
        for optimize in [true, false] {
            let result = run("", definition, predicate, CFG, optimize);
            if !matches!(result, Outcome::InvariantViolated { .. }) {
                misses.push((definition, optimize, result));
            }
        }
    }
    assert!(misses.is_empty(), "{misses:?}");
}

#[test]
fn imported_sequences_and_configured_replacements() {
    for &(definition, predicate) in CASES {
        let (name, _) = definition.split_once('(').unwrap();
        let cfg = format!("{CFG}CONSTANT {name} <- Custom\n");
        for optimize in [true, false] {
            assert_eq!(run(", Sequences", "", predicate, CFG, optimize), Outcome::Ok);
            let replacement = definition.replacen(name, "Custom", 1);
            assert!(matches!(
                run(", Sequences", &replacement, predicate, &cfg, optimize),
                Outcome::InvariantViolated { .. }
            ));
        }
    }
}

#[test]
fn extending_sequences_cannot_redeclare_its_operators() {
    for &(definition, predicate) in CASES {
        let src = format!(
            r"---- MODULE M ----
EXTENDS Integers, Sequences
VARIABLE x
{definition}
Init == x = 0
Next == x' = x
Inv == {predicate}
===="
        );
        for optimize in [true, false] {
            let error =
                migrate_str(&src, Some(CFG), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap_err();
            assert!(error.contains("Sequences"), "{error}");
        }
    }
}

#[test]
fn adjacent_collection_names_accept_user_signatures() {
    for (name, params, args) in [
        ("IsTreeWithRoot", "s,t", "1,2"),
        ("Range", "s", "1"),
        ("ToSet", "s", "1"),
        ("SelectSeq", "s,t", "1,2"),
        ("IsStrictPrefix", "s,t", "1,2"),
        ("IsPrefix", "s,t", "1,2"),
        ("SetToBag", "s", "1"),
        ("BagToSet", "s", "1"),
        ("BagIn", "s,t", "1,2"),
        ("CopiesIn", "s,t", "1,2"),
        ("BagAdd", "s,t", "1,2"),
        ("BagRemove", "s,t", "1,2"),
        ("BoundedSeq", "s,t", "1,2"),
        ("LongestCommonPrefix", "s", "1"),
        ("Transpose", "s", "1"),
    ] {
        for optimize in [true, false] {
            assert_eq!(
                run(
                    "",
                    &format!("{name}({params}) == s + 1"),
                    &format!("{name}({args}) = 2"),
                    CFG,
                    optimize
                ),
                Outcome::Ok,
                "{name}"
            );
        }
    }
}

#[test]
fn sequence_shortcuts_respect_the_selected_operator() {
    for optimize in [true, false] {
        // The usual ToSet(SelectSeq(...)) rewrite would discard this definition.
        assert_eq!(
            run("", "SelectSeq(s, n) == <<n>>", "ToSet(SelectSeq(1, 7)) = {7}", CFG, optimize),
            Outcome::Ok
        );
    }
}
