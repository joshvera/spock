use spock_migrate::infer::{Ty, infer_module};
use spock_migrate::{TlcConfig, parse::parse_tla};

#[test]
fn symmetry_helpers_infer_sets_of_endomaps_without_a_symmetry_directive() {
    let source = r"---- MODULE SymmetryHelpers ----
EXTENDS TLC
CONSTANTS Clients, Values
SymmetryValues == Permutations(Values)
SymmetryClientsAndValues == Permutations(Clients) \cup Permutations(Values)
====";
    let module = parse_tla(source).unwrap();
    let cfg = spock_migrate::cfg::parse_cfg("CONSTANTS Clients = {c1} Values = {v1}\n").unwrap();
    let env = infer_module(&module, &cfg, &Default::default());
    assert!(env.diagnostics.is_empty(), "{:?}", env.diagnostics);
    let value = Box::new(Ty::Atom("Values".into()));
    assert_eq!(env.ops["SymmetryValues"].ret, Ty::Set(Box::new(Ty::Map(value.clone(), value))));
}

#[test]
fn user_defined_permutations_is_not_a_builtin() {
    let source = r"---- MODULE Custom ----
Permutations(i) == ~i
Flip == Permutations(FALSE)
====";
    let module = parse_tla(source).unwrap();
    let env = infer_module(&module, &TlcConfig::default(), &Default::default());
    assert_eq!(env.ops["Flip"].ret, Ty::Bool);
}
