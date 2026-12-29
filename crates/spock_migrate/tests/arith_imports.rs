use spock_migrate::parse::parse_tla;

fn module(body: &str) -> String {
    format!("---- MODULE Arithmetic ----\n{body}\n====\n")
}

#[test]
fn arithmetic_requires_a_definition_even_in_unused_operators() {
    for (imports, op, body) in [
        ("", "+", "VARIABLE x\nUnused == x + 1"),
        (
            "EXTENDS TLC",
            "..",
            r"VARIABLE x
Init == x \in 1..3",
        ),
        ("", "-", "VARIABLE x\nNext == x' = 1 - x"),
    ] {
        let error = parse_tla(&module(&format!("{imports}\n{body}"))).unwrap_err();
        assert!(error.contains(&format!("undeclared operator '{op}'")), "{error}");
        assert!(error.contains("line 4, column"), "{error}");
        let imports = if imports.is_empty() { "EXTENDS Naturals" } else { "EXTENDS TLC, Naturals" };
        parse_tla(&module(&format!("{imports}\n{body}"))).unwrap();
    }
}

#[test]
fn operators_may_come_from_declarations_instances_or_other_modules() {
    for body in [
        "a + b == a\nValue == 1 + 2",
        "-. x == x\nValue == -1",
        "CONSTANT _+_\nValue == 1 + 2",
        "F(_+_, x) == x + 2",
        "Value == LET a + b == b IN 1 + 2",
        "a \\leq b == TRUE\nValue == 1 <= 2",
        "INSTANCE Naturals\nValue == 1 + 2",
        "EXTENDS TLC, ArithmeticLibrary\nValue == 1 + 2",
        "EXTENDS Integers\n---- MODULE Inner ----\nValue == 1 + 2\n====",
        "---- MODULE Inner ----\nEXTENDS Integers\nValue == 1 + 2\n====",
        "Value == \"1 + 2\" \\* 1 + 2",
    ] {
        parse_tla(&module(body)).unwrap_or_else(|error| panic!("{body}: {error}"));
    }
}

#[test]
fn one_operator_or_module_cannot_supply_another_operator_by_accident() {
    for body in [
        "a + b == a\nValue == 1 - 2",
        "---- MODULE Inner ----\nEXTENDS Naturals\n====\nValue == 1 - 2",
    ] {
        let error = parse_tla(&module(body)).unwrap_err();
        assert!(error.contains("undeclared operator '-'"), "{error}");
    }
}

#[test]
fn other_standard_modules_do_not_implicitly_supply_integer_arithmetic() {
    for expr in ["-1", "2 * 1", r"2 \div 1", "2 % 1", "2 ^ 1", "2 < 1", "2 <= 1", "2 > 1", "2 >= 1"]
    {
        let body = format!("EXTENDS Sequences, FiniteSets\nValue == {expr}");
        let error = parse_tla(&module(&body)).unwrap_err();
        assert!(error.contains("undeclared operator"), "{expr}: {error}");
        parse_tla(&module(&body.replace("Sequences", "Sequences, Integers"))).unwrap();
    }
}
