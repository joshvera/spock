//! String sequences overlapping closed string subsets stay homogeneous `Seq<String>`,
//! polymorphic `Range(S)` does not unify sequence and map callers, and conditionals
//! joining `Option<A>` / `Set<A>` with disjoint domains infer a sound `Ty::Sum`.

use spock_migrate::infer::{Ty, infer_module};
use spock_migrate::{MigrateOptions, cfg, migrate_str, parse};

#[test]
fn string_sequence_and_polymorphic_range_do_not_split_into_mixed_tuple() {
    let tla = r#"
---- MODULE TaskOrder ----
EXTENDS Naturals, FiniteSets

CONSTANTS Node, TaskId

Range(S) == { S[i] : i \in DOMAIN S }

new == "new"
pending == "pending"
ready == "ready"
running == "running"
shutdown == "shutdown"
remove == "remove"
null == "null"

order == << new, pending, ready, running, shutdown, remove >>

StateRank(s) == CHOOSE i \in DOMAIN order : order[i] = s
s1 \preceq s2 == StateRank(s1) <= StateRank(s2)

TaskState == Range(order) \ {remove}
DesiredState == { ready, running, shutdown, remove }
NodeState == { "up", "down" }

Task == [id : TaskId, state : TaskState, desired : DesiredState]

Transitions == [
    orchestrator |-> { << null, new >> },
    agent        |-> { << ready, running >>, << running, shutdown >> }
]

TransitionTableOK ==
    \A actor \in DOMAIN Transitions :
        \A tr \in Transitions[actor] :
            tr[1] = null \/ tr[2] = null \/ tr[1] \preceq tr[2]

ASSUME TransitionTableOK

VARIABLES tasks, nodes

TypeOK ==
    /\ tasks \in SUBSET Task
    /\ nodes \in [Node -> NodeState]

UpdateTasks(f) ==
    tasks' = (tasks \ DOMAIN f) \union Range(f)

Init ==
    /\ tasks = {}
    /\ nodes = [n \in Node |-> "up"]

Next ==
    /\ UNCHANGED nodes
    /\ \E t \in tasks : UpdateTasks([x \in {t} |-> [x EXCEPT !.state = running]])

Spec == Init /\ [][Next]_<<tasks, nodes>>
====
"#;
    let cfg_src = r#"
SPECIFICATION Spec
CONSTANT Node = {n1}
CONSTANT TaskId = {t1}
INVARIANT TypeOK
"#;
    let out = migrate_str(tla, Some(cfg_src), &MigrateOptions::default()).expect("migrate");
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    assert!(out.code.contains("fn order() -> Seq<String>"), "{}", out.code);
    assert!(out.code.contains("fn state_rank(s: String) -> Int"), "{}", out.code);
    assert!(out.code.contains("type NodeState ="), "disjoint enum dropped:\n{}", out.code);
}

#[test]
fn conditional_option_and_set_branches_with_disjoint_domains_infer_sum_types() {
    let tla = r#"
---- MODULE VSlotSum ----
EXTENDS Naturals, FiniteSets

CONSTANTS Node, maxReplicas

unassigned == CHOOSE n : n \notin Node
global == CHOOSE x : x \notin Nat

Slot == 1..maxReplicas

Task == [
    node : Node \union {unassigned},
    slot : Slot \union {global}
]

VSlot(t) == IF t.slot = global THEN t.node ELSE t.slot

VARIABLE tasks

TypeOK == tasks \in SUBSET Task

VSlotsOf == { VSlot(t) : t \in tasks }

UnusedVSlot(replicated) ==
    IF replicated THEN Slot \ VSlotsOf ELSE Node \ VSlotsOf

HasVSlot(v) == v \in VSlotsOf

Init == tasks = {}
Next ==
    /\ \E s \in UnusedVSlot(TRUE) : HasVSlot(s)
    /\ UNCHANGED tasks

Spec == Init /\ [][Next]_tasks
====
"#;
    let cfg_src = r#"
SPECIFICATION Spec
CONSTANT Node = {n1}
CONSTANT maxReplicas = 1
CONSTANT unassigned = unassigned
CONSTANT global = global
INVARIANT TypeOK
"#;
    let module = parse::parse_tla(tla).expect("parse");
    let parsed_cfg = cfg::parse_cfg(cfg_src).expect("cfg");
    let env = infer_module(&module, &parsed_cfg, &Default::default());

    assert!(env.diagnostics.is_empty(), "unexpected diagnostics: {:?}", env.diagnostics);

    // VSlot returns Option<Sum(Node, Slot, ModelVal1)>.
    let Ty::Option(vslot_inner) = &env.ops["VSlot"].ret else {
        panic!("expected Option for VSlot, got {:?}", env.ops["VSlot"].ret);
    };
    let Ty::Sum(vslot_sum) = vslot_inner.as_ref() else {
        panic!("expected Sum inside VSlot Option, got {:?}", vslot_inner);
    };
    let vslot_def = env.sums.get(vslot_sum).expect("vslot sum def");
    assert_eq!(vslot_def.variants.len(), 3, "variants: {:?}", vslot_def.variants);
    assert!(
        vslot_def.variants.iter().any(|(_, t)| matches!(t, Ty::Atom(a) if a == "Node")),
        "{:?}",
        vslot_def.variants
    );
    assert!(
        vslot_def.variants.iter().any(|(_, t)| matches!(t, Ty::Alias(a) if a == "Slot")),
        "{:?}",
        vslot_def.variants
    );

    // UnusedVSlot returns Set<Sum(Slot, Node)>.
    let Ty::Set(unused_inner) = &env.ops["UnusedVSlot"].ret else {
        panic!("expected Set for UnusedVSlot, got {:?}", env.ops["UnusedVSlot"].ret);
    };
    let Ty::Sum(unused_sum) = unused_inner.as_ref() else {
        panic!("expected Sum inside UnusedVSlot Set, got {:?}", unused_inner);
    };
    let unused_def = env.sums.get(unused_sum).expect("unused sum def");
    assert_eq!(unused_def.variants.len(), 2, "variants: {:?}", unused_def.variants);
    assert!(
        unused_def.variants.iter().any(|(_, t)| matches!(t, Ty::Atom(a) if a == "Node")),
        "{:?}",
        unused_def.variants
    );
    assert!(
        unused_def.variants.iter().any(|(_, t)| matches!(t, Ty::Alias(a) if a == "Slot")),
        "{:?}",
        unused_def.variants
    );

    // HasVSlot(v) receives UnusedVSlot (Sum(Slot, Node)) and compares with VSlotsOf
    // (Set<Option<Sum(Node, Slot, ModelVal1)>>), widening cleanly to the superset sum.
    let has_vslot_param = &env.ops["HasVSlot"].params[0].1;
    assert!(
        matches!(has_vslot_param, Ty::Option(inner) if matches!(inner.as_ref(), Ty::Sum(s) if s == vslot_sum))
            || matches!(has_vslot_param, Ty::Sum(s) if s == vslot_sum || s == unused_sum),
        "unexpected HasVSlot param type: {:?}",
        has_vslot_param
    );
}
