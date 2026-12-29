use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn model(ops: &str, step: &str) -> spock_migrate::MigrateResult {
    let src = format!(
        "---- MODULE Branches ----\nEXTENDS Integers\nVARIABLE x\n{ops}\nInit == x = 0\nNext == x' = {step}\n====\n"
    );
    let opts = MigrateOptions { optimize: true, ..Default::default() };
    migrate_str(&src, Some("INIT Init\nNEXT Next\n"), &opts).unwrap()
}

#[test]
fn identical_call_chains_stay_linear() {
    let mut ops = String::from("D0(y) == y % 6\n");
    for n in 1..=20 {
        let prev = n - 1;
        ops.push_str(&format!("D{n}(y) == IF y % 2 = 0 THEN D{prev}(y) ELSE D{prev}(y)\n"));
    }
    let m = model(&ops, "D20(x + 1)");
    assert!(m.typecheck_errors.is_empty(), "{:?}", m.typecheck_errors);
    assert_eq!(m.code.matches("d0(").count(), 2);
    let p = spock_types::load("branches.spock", &m.code, None).unwrap();
    let r = check(&p, &Options::exact());
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 6);
}

#[test]
fn sharing_a_branch_keeps_guard_errors_and_types() {
    let m = model("", r"IF (1 \div x = 0) THEN x ELSE x");
    let p = spock_types::load("branches.spock", &m.code, None).unwrap();
    assert!(matches!(check(&p, &Options::exact()).outcome, Outcome::Error { .. }));
    let m = model("", "IF 1 THEN x ELSE x");
    assert!(!m.typecheck_errors.is_empty(), "{}", m.code);
}
