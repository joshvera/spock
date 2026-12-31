use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_projection(test: &str, passes: bool) {
    let src = format!(
        r#"---- MODULE Lazy ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == {test}
===="#
    );
    for optimize in [false, true] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\n";
        let out = migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let program = spock_types::load("lazy.spock", &out.code, None).unwrap();
        let outcome = check(&program, &Options::exact()).outcome;
        match outcome {
            Outcome::Ok if passes => (),
            Outcome::Error { .. } if !passes => (),
            other => panic!("unexpected result for {test}: {other:?}\n{}", out.code),
        }
    }
}

#[test]
fn tuple_projection_defers_function_bodies_but_not_ordinary_items() {
    let domain = r"DOMAIN [a \in {1} |-> CHOOSE b \in {a} : FALSE]";
    check_projection(&format!("<<{domain}>>[1] = {{1}}"), true);
    check_projection(&format!("<<{domain}, 2>>[1] = {{1}}"), true);
    check_projection(&format!("{domain} = {{1}}"), false);
    check_projection(r"<<1, 1 \div x>>[1] = 1", false);
}

#[test]
fn unobserved_record_functions_demand_their_domains() {
    for (other, ok) in [(r"[i \in {1} |-> x]", true), (r"[i \in {x} |-> 1]", false), ("x", false)] {
        check_projection(&format!(r#"ENABLED ([f |-> {other}, n |-> 1]'["n"] = 1)"#), ok);
    }
}
