//! A finite source of values is not necessarily an invariant of a state field.

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(tla: &str, extra: &str, expected_states: u64, fails: bool) {
    for optimize in [false, true] {
        let cfg = format!("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n{extra}");
        let result =
            migrate_str(tla, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                .expect("migrate");
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let program = spock_types::load("numeric_payloads.spock", &result.code, None).unwrap();
        let report = check(&program, &Options::exact());
        if fails {
            assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
            assert_eq!(report.distinct, expected_states, "{}", result.code);
        }
        assert!(report.unchecked.is_empty());
    }
}

#[test]
fn a_set_of_pairs_can_grow_beyond_its_initial_range() {
    // AsksApart and AsksInsideOk both add pairs outside the initial product.
    run(
        r#"
---- MODULE NumericPairs ----
EXTENDS Naturals
VARIABLES n, v
Some == {{<<i, j>>} : i \in 0..1, j \in 0..1}
Init == n = 0 /\ v \in Some
Next == n = 0 /\ n' = n + 1 /\ v' = v \cup {<<n + 2, 3>>}
====
"#,
        "",
        8,
        false,
    );
}

#[test]
fn a_range_alias_in_a_product_does_not_restrict_other_choices() {
    // LazySets has an initial sentinel and a later element outside S \X S.
    run(
        r#"
---- MODULE PairAlias ----
EXTENDS Naturals
VARIABLES c, e
S == 1..2
Init == e = {} /\ c = <<0, 0>>
Next == e = {} /\ \E p \in S \X S : c' = p /\ e' = {p, <<9, 9>>}
====
"#,
        "",
        5,
        false,
    );
}

#[test]
fn a_quantifier_does_not_limit_every_sequence_element() {
    // LettersSelf can append a literal or a bound variable.
    run(
        r#"
---- MODULE SeqChoice ----
EXTENDS Naturals, Sequences
VARIABLE q
Init == q = <<>>
Next == Len(q) < 2 /\ \E x \in 98..99 :
    q' = Append(q, IF Len(q) = 0 THEN 3 ELSE x)
====
"#,
        "",
        4,
        false,
    );
}

#[test]
fn a_typeok_bound_is_only_an_obligation_when_selected() {
    let tla = r#"
---- MODULE TypeBound ----
EXTENDS Naturals
VARIABLE x
TypeOK == x \in 0..1
Init == x = 0
Next == x < 2 /\ x' = x + 1
====
"#;
    run(tla, "", 3, false);
    run(tla, "INVARIANT TypeOK\n", 0, true);
}

#[test]
fn map_values_can_leave_the_index_domain() {
    // Arr, Arm and LongFunction initialize each entry from its own index.
    run(
        r#"
---- MODULE IndexedValues ----
EXTENDS Naturals
VARIABLES n, f
Init == n = 0 /\ f = [i \in 1..2 |-> i]
Next == n = 0 /\ n' = 1 /\ f' = [i \in 1..2 |-> f[i] + 1]
====
"#,
        "",
        2,
        false,
    );
}

#[test]
fn a_record_literal_can_mix_an_index_and_a_larger_value() {
    // The pretty-print fixture includes {i, i + 1, i + 2} in a record.
    run(
        r#"
---- MODULE RecordValues ----
EXTENDS Naturals
VARIABLE f
Init == f = [i \in 1..2 |-> [numbers |-> {i, i + 1}]]
Next == f' = f
====
"#,
        "",
        1,
        false,
    );
}

#[test]
fn an_unconfigured_type_predicate_does_not_fix_the_map_domain() {
    // TLC coverage/M constructs active with keys outside the Nodes range.
    let tla = r#"
---- MODULE PartialKeys ----
EXTENDS Naturals
VARIABLE active
Nodes == 0..2
TypeOK == active \in [Nodes -> BOOLEAN]
Init == active \in [{23, 42, 56} -> BOOLEAN]
Next == active' \in [{23, 42, 56} -> BOOLEAN]
====
"#;
    run(tla, "", 8, false);
    run(tla, "INVARIANT TypeOK\n", 0, true);
}

#[test]
fn a_product_union_keeps_the_sentinel_and_checks_the_full_domain() {
    let tla = r#"
---- MODULE ProductIds ----
EXTENDS Naturals
CONSTANT Files
VARIABLE reads
Epochs == 1..2
Ids == Epochs \X Files
NoId == <<0, CHOOSE f \in Files: TRUE>>
EmptyReads == [id |-> NoId]
Init == reads = EmptyReads
Next == \E i \in Ids: reads' = [id |-> i]
TypeOK == reads \in [id: DOMAIN_IDS]
====
"#;
    let cfg = "CONSTANT Files = {A,B}\nINVARIANT TypeOK\n";
    for domain in [r"Ids \cup {NoId}", r"{NoId} \cup Ids"] {
        let source = tla.replace("DOMAIN_IDS", domain);
        run(&source, cfg, 5, false);
        run(&source.replace("id |-> i]", "id |-> <<3, i[2]>>]"), cfg, 0, true);
    }
}

#[test]
fn except_may_move_a_record_outside_its_initial_generator() {
    // NipFiDisconnect starts with generations 1 and 2. Regrant adds 3.
    let tla = r#"
---- MODULE Regrant ----
EXTENDS Naturals, FiniteSets
VARIABLE sockets
Sessions == {s \in [generation : {1,2}, active : BOOLEAN] : s.active}
Fresh == {[s EXCEPT !.generation = 3] : s \in Sessions}
Init == sockets = Sessions
Next == sockets' = sockets \cup Fresh
Good == Cardinality(Sessions) = 2 /\ Cardinality(Fresh) = 1
TypeOK == sockets \subseteq [generation : {1,2}, active : BOOLEAN]
====
"#;
    run(tla, "INVARIANT Good\n", 2, false);
    run(tla, "INVARIANT TypeOK\n", 0, true);
}

#[test]
fn empty_maps_need_no_enumeration_of_their_sequence_payload() {
    let tla = r#"---- MODULE EmptyLog ----
EXTENDS Integers, Sequences
VARIABLE entries
Init == entries = <<>>
Next == entries' = [k \in {"a"} |-> <<[term |-> 3]>>]
Good == DOMAIN entries = {} \/ entries["a"][1].term = 3
Bad == DOMAIN entries = {}
===="#;
    run(tla, "INVARIANT Good\n", 2, false);
    run(tla, "INVARIANT Bad\n", 0, true);
}

#[test]
fn helpers_accept_partial_maps_with_widened_keys() {
    let tla = r"---- MODULE Helpers ----
EXTENDS Naturals, Sequences
VARIABLES log, i
Entry == [term: Nat]
TypeOK == /\ DOMAIN log \subseteq Nat
          /\ log = [k \in DOMAIN log |-> log[k]]
          /\ \A k \in DOMAIN log: log[k] \in Seq(Entry)
          /\ i \in Nat
Get(m,t) == IF t \in DOMAIN m THEN m[t] ELSE <<[term |-> 0]>>
Valid(m,t) == Get(m,t)[1].term = t
Init == /\ log = [k \in 0..0 |-> <<[term |-> 0]>>] /\ i = 0
Next == /\ i' = 1 /\ log' = [k \in {1} |-> <<[term |-> 1]>>]
Good == Valid(log,i)
Bad == Valid(log,0) /\ i # 1
====";
    run(tla, "INVARIANT Good\n", 2, false);
    run(tla, "INVARIANT Bad\n", 0, true);
}

#[test]
fn out_of_range_singletons_do_not_duplicate_the_record_domain() {
    let src = r#"---- MODULE Election ----
EXTENDS Naturals
VARIABLES origin, seen
Genesis == [ep |-> 0, tag |-> "genesis"]
Points == {Genesis} \cup [ep: 1..2, tag: {"branch", "tip"}]
TypeOK == origin \in Points /\ seen \subseteq Points
Init == origin = Genesis /\ seen = {Genesis}
Next == \E p \in Points: origin' = p /\ seen' = {p}
Good == origin \in Points /\ seen \subseteq Points /\ origin \in seen
Bad == origin.ep < 2
===="#;
    run(src, "INVARIANT Good\n", 5, false);
    run(src, "INVARIANT Bad\n", 0, true);
}
