//! Small fairness controls from Josh Vera's migration probes. The expected
//! verdicts and distinct-state counts come from running the TLA+ sources.
use spock_engine::{Backend, Options, Outcome, check_on};
use spock_migrate::{MigrateOptions, migrate_str};

const LIVE_CFG: &str = "SPECIFICATION Spec\nPROPERTY Live\nCHECK_DEADLOCK FALSE\n";

#[derive(Clone, Copy, Debug)]
enum Tlc {
    Ok(u64),
    Liveness,
}

fn assert_ends_as_tlc(name: &str, tla: &str, tlc: Tlc) {
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let m = migrate_str(tla, Some(LIVE_CFG), &opts).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{name}: {:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("fair.spock", &m.code, None).unwrap();
        let opts = Options { workers: 1, ..Options::exact() };
        for backend in [Backend::Vm, Backend::MachineCode] {
            let report = check_on(&p, &opts, backend);
            let agrees = match tlc {
                Tlc::Ok(n) => report.outcome == Outcome::Ok && report.distinct == n,
                Tlc::Liveness => matches!(report.outcome, Outcome::TemporalViolated { .. }),
            };
            assert!(report.unchecked.is_empty(), "{name}: {:?}", report.unchecked);
            assert!(
                agrees,
                "{name}, optimize={optimize}, {backend:?}: expected {tlc:?}, got {:?} ({} states)\n{}",
                report.outcome, report.distinct, m.code
            );
        }
    }
}

#[test]
fn exact_enabled_renames_binders_without_capturing_free_names() {
    for (init_y, tlc) in [(0, Tlc::Liveness), (1, Tlc::Ok(2))] {
        let outer = format!(
            "---- MODULE T ----\nEXTENDS Integers\nVARIABLES x, y, z\nvars == <<x, y, z>>\n\
             Init == x = 1 /\\ y = {init_y} /\\ z = 0\n\
             Next == z' = 1 - z /\\ x' = x /\\ y' = y\n\
             Spec == Init /\\ [][Next]_vars /\\ WF_vars(Next)\n\
             Live == \\A a_2 \\in {{1}} : WF_<<x, y>>((\\E a \\in {{1}} : x' = a) /\\ (\\E a \\in {{0}} : y' = a_2 - a))\n\
             ====\n"
        );
        assert_ends_as_tlc(&format!("outer a_2, y={init_y}"), &outer, tlc);
        let nested = format!(
            "---- MODULE T ----\nEXTENDS Integers\nVARIABLES x, y, z\nvars == <<x, y, z>>\n\
             Init == x = 1 /\\ y = {init_y} /\\ z = 0\n\
             Next == z' = 1 - z /\\ x' = x /\\ y' = y\n\
             A == (\\E a \\in {{1}} : x' = a) /\\ (\\E a_2 \\in {{1}} : \\E a \\in {{0}} : y' = a_2 - a)\n\
             Spec == Init /\\ [][Next]_vars /\\ WF_vars(Next)\n\
             Live == WF_<<x, y>>(A)\n\
             ====\n"
        );
        assert_ends_as_tlc(&format!("nested a_2, y={init_y}"), &nested, tlc);
    }
}

#[test]
fn exact_enabled_substitutes_let_definitions_in_order() {
    let tla = "---- MODULE T ----\nEXTENDS Integers\nVARIABLES x, y\nvars == <<x, y>>\n\
         Init == x = 0 /\\ y = 0\nA == LET a == 1 - x  b == a IN x' = b\n\
         Next == (A /\\ y' = y) \\/ (A /\\ y' = 1 - y)\n\
         Spec == Init /\\ [][Next]_vars\nLive == WF_x(A) => <>(x = 1)\n====\n";
    assert_ends_as_tlc("chained LET in exact_enabled", tla, Tlc::Ok(4));
}
