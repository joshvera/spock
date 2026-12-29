use spock_migrate::{MigrateOptions, migrate_str, parse::parse_tla};

fn module(expr: &str) -> String {
    format!(
        "---- MODULE Parse ----\nEXTENDS Integers\nVARIABLE x\nInit == x = 0\nNext == x' = x\nExtra == {expr}\n====\n"
    )
}

#[test]
fn malformed_input_cannot_be_recovered_into_a_successful_check() {
    for expr in [
        r"x \in {1, 2} \x' {3}",
        r"[<<i, i>> \in {<<1, 2>>} |-> i]",
        r"4 \div -3",
        "2 ^ -1",
        "3 * -1",
        r"TRUE /\ FALSE \/ TRUE",
        r"TRUE \/ TRUE /\ FALSE",
    ] {
        let err =
            migrate_str(&module(expr), Some("INIT Init\nNEXT Next"), &MigrateOptions::default())
                .unwrap_err();
        assert!(err.contains("line") && err.contains("column"), "{expr}: {err}");
    }
}

#[test]
fn parenthesized_operands_and_distinct_tuple_names_are_legal() {
    for expr in [
        r"4 \div (-3)",
        "2 ^ (-1)",
        "3 * (-1)",
        "2 + -1",
        r"TRUE /\ (FALSE \/ TRUE)",
        r"(TRUE \/ TRUE) /\ FALSE",
        r"[<<i, j>> \in {<<1, 2>>} |-> i]",
        r"(1 \in {1, 2}) /\ TRUE",
    ] {
        parse_tla(&module(expr)).unwrap_or_else(|e| panic!("{expr}: {e}"));
    }
}
