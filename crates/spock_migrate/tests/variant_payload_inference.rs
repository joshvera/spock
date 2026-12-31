use spock_migrate::{
    cfg::parse_cfg,
    infer::{Ty, infer_module},
    parse::parse_tla,
};

#[test]
fn tagged_record_set_payload_supplies_the_element_of_a_set_difference() {
    let spec = parse_tla(
        r#"---- MODULE Events ----
CONSTANT Refs
Events == [kind: {"changed"}, added: SUBSET Refs, removed: SUBSET Refs]
          \cup [kind: {"flush"}, all: SUBSET Refs]
Changes(old, new) == [kind |-> "changed", added |-> new \ old, removed |-> old \ new]
===="#,
    )
    .unwrap();
    let cfg = parse_cfg("CONSTANT Refs = {a,b}\n").unwrap();
    let env = infer_module(&spec, &cfg, &Default::default());
    assert!(env.diagnostics.is_empty(), "{:?}", env.diagnostics);
    let expected = Ty::Set(Box::new(Ty::Atom("Refs".into())));
    assert_eq!(
        env.ops["Changes"].params,
        vec![("old".into(), expected.clone()), ("new".into(), expected)]
    );
}

#[test]
fn ambiguous_tags_do_not_pick_an_arbitrary_atom_domain() {
    let spec = parse_tla(
        r#"---- MODULE Conflicts ----
CONSTANTS A,B
First == [kind: {"delta"}, added: SUBSET A] \cup [kind: {"empty"}]
Second == [kind: {"delta"}, added: SUBSET B] \cup [kind: {"clear"}]
Changes(old,new) == [kind |-> "delta", added |-> new \ old]
===="#,
    )
    .unwrap();
    let cfg = parse_cfg("CONSTANTS A = {a1, a2} B = {b1, b2}\n").unwrap();
    let env = infer_module(&spec, &cfg, &Default::default());
    assert!(
        env.diagnostics.iter().any(|d| d.message.contains("param old of Changes")),
        "{:?}",
        env.diagnostics
    );
}
