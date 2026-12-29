use spock_migrate::{
    cfg::parse_cfg,
    infer::{Ty, infer_module},
    parse::parse_tla,
};

#[test]
fn configured_type_supplies_the_element_of_an_empty_function_result() {
    let spec = parse_tla(
        r"---- MODULE Deps ----
EXTENDS Naturals
CONSTANTS NumWorks, Blockers
Works == 1..NumWorks
ASSUME Blockers \in [Works -> SUBSET Works]
NoBlockers == [w \in Works |-> {}]
====",
    )
    .unwrap();
    let cfg = parse_cfg("CONSTANTS NumWorks = 3\nBlockers <- NoBlockers\n").unwrap();
    let env = infer_module(&spec, &cfg, &Default::default());
    let work = Ty::Alias("Works".into());
    assert_eq!(
        env.ops["NoBlockers"].ret,
        Ty::Map(Box::new(work.clone()), Box::new(Ty::Set(Box::new(work))))
    );
    assert!(env.diagnostics.is_empty(), "{:?}", env.diagnostics);
    let plain = parse_cfg("CONSTANTS NumWorks = 3\n").unwrap();
    let env = infer_module(&spec, &plain, &Default::default());
    assert!(env.diagnostics.iter().any(|d| d.message.contains("return of NoBlockers")));
}

#[test]
fn sharing_a_definition_does_not_force_conflicting_element_types() {
    let spec = parse_tla(
        r"---- MODULE TwoTypes ----
EXTENDS Naturals
CONSTANTS N, X, Y
Keys == 1..N
ASSUME /\ X \in [Keys -> SUBSET Keys]
       /\ Y \in [Keys -> SUBSET BOOLEAN]
Empty == [k \in Keys |-> {}]
====",
    )
    .unwrap();
    let cfg = parse_cfg("CONSTANTS N = 3\nX <- Empty\nY <- Empty\n").unwrap();
    let env = infer_module(&spec, &cfg, &Default::default());
    assert_ne!(env.consts["X"].ty, env.consts["Y"].ty);
    assert!(env.diagnostics.iter().any(|d| d.message.contains("return of Empty")));
}
