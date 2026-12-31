use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(tla: &str, property: &str, expected: fn(&Outcome) -> bool) {
    let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\n");
    for optimize in [true, false] {
        let m = migrate_str(tla, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("seq.spock", &m.code, None).unwrap();
        let report = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(report.unchecked.is_empty());
        assert!(expected(&report.outcome), "{report:?}\n{}", m.code);
    }
}

#[test]
fn homogeneous_tuple_lookups_keep_their_nested_element_type() {
    // Reduced from WALRecovery. The first index is computed at runtime,
    // the second projects an endpoint of the selected range.
    let tla = r"---- MODULE Ranges ----
EXTENDS Naturals
VARIABLE i
Ranges == << <<4, 7>>, <<9, 12>> >>
Init == i = 1
Next == i' = IF i < 2 THEN i + 1 ELSE i
Good == Ranges[i][2] = Ranges[i][1] + 3
Short == Ranges[i][1] < 9
BadIndex == Ranges[i + 2][1] = 4
====";
    run(tla, "Good", |o| matches!(o, Outcome::Ok));
    run(
        tla,
        "Short",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
    run(tla, "BadIndex", |o| matches!(o, Outcome::Error { .. }));
}

#[test]
fn select_seq_uses_the_type_of_concatenated_records() {
    let tla = r"---- MODULE Select ----
EXTENDS Naturals, Sequences
VARIABLE i
Init == i = 1
Next == i' = IF i < 2 THEN i + 1 ELSE i
Chosen == LET joined == << >> \o <<[n |-> 1]>> \o <<[n |-> 2]>>
          IN SelectSeq(joined, LAMBDA item : item.n <= i)
Good == Len(Chosen) = i
Short == Len(Chosen) <= 1
====";
    run(tla, "Good", |o| matches!(o, Outcome::Ok));
    run(
        tla,
        "Short",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
}

#[test]
fn unrelated_record_shapes_do_not_erase_a_sequences_element_type() {
    let source = r"---- MODULE SequenceSet ----
EXTENDS Naturals, Sequences
VARIABLE i
ToEntries(q) == {q[j] : j \in 1..Len(q)}
Entries == <<[n |-> i]>>
Extra == [flag |-> TRUE]
Init == i = 1
Next == i' = IF i < 2 THEN i + 1 ELSE i
Good == Extra.flag /\ (\A item \in ToEntries(Entries) : item.n = i)
Bad == \A item \in ToEntries(Entries) : item.n < 2
====";
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\n";
    let m = migrate_str(source, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(
        source,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );

    // A genuinely polymorphic call still needs two specializations.
    let polymorphic =
        source.replace("Extra.flag", "(\\A flag \\in ToEntries(<<Extra>>) : flag.flag)");
    run(&polymorphic, "Good", |o| matches!(o, Outcome::Ok));
    run(
        &polymorphic,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
}

#[test]
fn literal_arguments_use_sequence_context_and_keep_evaluation_errors() {
    let source = r#"---- MODULE LiteralSequences ----
EXTENDS Integers, Sequences
VARIABLE i
Init == i = 0
Next == UNCHANGED i
Good == /\ <<1,2,3>> \in Seq(Nat)
        /\ <<1,-2,3>> \notin Seq(Nat)
        /\ <<>> \in Seq(Nat)
        /\ <<>> \o <<>> = <<>>
        /\ <<>> \o <<2,3>> = <<2,3>>
        /\ Append(<<>>, "a") = <<"a">>
        /\ SelectSeq(<<-1,2,-3,4>>, LAMBDA v : v \in Nat) = <<2,4>>
        /\ SelectSeq(<<TRUE,FALSE>>, LAMBDA v : v) = <<TRUE>>
Bad == <<1,-2,3>> \in Seq(Nat)
Partial == <<-1, 1 \div i>> \in Seq(Nat)
===="#;
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }));
    run(source, "Partial", |o| matches!(o, Outcome::Error { .. }));
}

#[test]
fn symbolic_sequence_equality_observes_both_domains() {
    let source = r"---- MODULE SequenceEquality ----
EXTENDS Integers, Sequences
VARIABLE i
Init == i = 0
Next == i' = 1 - i
Good == /\ Seq({1}) = Seq({1})
        /\ Seq({i, 1}) = Seq(i..1)
        /\ Seq({}) # Seq({i})
        /\ Seq({}) = Seq(1..0)
        /\ (i = 0 \/ Seq({1 \div i}) = Seq({1}))
Bad == Seq({i}) = Seq({0})
Partial == Seq({1}) # Seq({1 \div i})
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(
        source,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
    run(source, "Partial", |o| matches!(o, Outcome::Error { .. }));
}

#[test]
fn local_seq_operator_compares_its_results() {
    let source = r"---- MODULE LocalSeq ----
EXTENDS Naturals
VARIABLE i
Init == i = 0
Next == UNCHANGED i
Seq(s) == s % 2
Good == Seq(1) = Seq(3)
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
}

#[test]
fn empty_sequences_still_demand_the_domain_of_seq() {
    let source = r"---- MODULE Demand ----
EXTENDS Integers, Sequences
VARIABLES i, xs
Init == i = 0 /\ xs = <<>>
Next == i' = 1 /\ xs' = <<1>>
Good == /\ (i = 0 \/ xs \in Seq({1 \div i}))
        /\ <<>> \in Seq({i})
        /\ xs \in Seq(i..i)
        /\ (xs \notin Seq(2..1) \/ i = 0)
        /\ (i = 0 \/ xs \notin Seq({i + 1}))
Bad == xs \in Seq({i + 1})
Partial == xs \in Seq({1 \div i})
Bounds == xs \in Seq(1..(1 \div i))
Literal == <<>> \notin Seq({1 \div i})
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(
        source,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
    for property in ["Partial", "Literal", "Bounds"] {
        run(source, property, |o| matches!(o, Outcome::Error { .. }));
    }
}

#[test]
fn tuple_function_equality_keeps_one_based_keys() {
    let source = r"---- MODULE TupleEquality ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Good == /\ [i \in {3,2,1} |-> i + 2] = <<3,4,5>>
        /\ <<3,4,5>> = [i \in 1..3 |-> i + 2]
        /\ <<7,7>> # [i \in {1,3} |-> 7]
Bad == [i \in {2,1} |-> i] = <<2,1>>
Partial == <<7, 1 \div x>> = [i \in {1,3} |-> 7]
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }));
    run(source, "Partial", |o| matches!(o, Outcome::Error { .. }));
}

#[test]
fn named_tuples_supply_one_based_map_arguments() {
    let source = r"---- MODULE Counters ----
EXTENDS Naturals
VARIABLE x
Parts == 1..3
Mem == <<7, 4, 1>>
Init == x = 0
Next == UNCHANGED x
Used(amount) == [i \in Parts |-> IF x = 0 THEN amount[i] ELSE 0]
Good == Used(Mem) = [i \in Parts |-> 10 - 3 * i] /\ Mem[2] = 4
Bad == Used(Mem)[1] = 4
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }));
}

#[test]
fn local_zero_and_one_functions_are_not_builtin_dyadic_pairs() {
    let source = r"---- MODULE Partitions ----
EXTENDS Naturals
VARIABLE x
Indices == 1..3
Zero == [i \in Indices |-> 0]
One == [i \in Indices |-> 1]
Init == x = Zero
Next == x' = One
Good == x = Zero \/ x = One
Bad == x[3] = 0
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(
        source,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace,.. } if trace.len() == 2),
    );
}

#[test]
fn head_of_one_based_function_preserves_absence() {
    let source = r"---- MODULE OptionalHead ----
EXTENDS Naturals, Sequences
VARIABLES buf, out
Values == 1..2
Missing == CHOOSE x : x \notin Values
Init == /\ buf = [i \in 1..2 |-> Missing] /\ out = Missing
Next == /\ buf' = [buf EXCEPT ![1] = 2]
        /\ out' = Head([j \in 1..2 |-> buf[j]])
Good == /\ out = Missing \/ out = 2
        /\ [i \in 1..1 |-> buf[i + 1]] = Tail([j \in 1..2 |-> buf[j]])
        /\ Head(Append([i \in 1..0 |-> buf[i]], 2)) = 2
Absent == out = Missing
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(
        source,
        "Absent",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 3),
    );
}

#[test]
fn varying_string_sequence_lengths_keep_the_same_record_wrapper() {
    let source = r#"---- MODULE Tapes ----
EXTENDS Naturals, Sequences
VARIABLE i
Pair(a,b) == [entries |-> <<a,b>>]
Wrap(a) == Pair(a, <<>>)
Examples == [both |-> Pair(<<"z","w">>, <<"c">>),
             long |-> Wrap(<<"a","b","c">>),
             short |-> Wrap(<<"a","b">>)]
Init == i = 1
Next == i' = IF i = 1 THEN 2 ELSE i
Good == /\ Len(Examples.long.entries[1]) = 3
        /\ Len(Examples.long.entries[2]) = 0
        /\ Len(Examples.short.entries[1]) = 2
Bad == Examples.long.entries[1][i] = "a"
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\n";
    let m = migrate_str(source, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
    assert!(m.code.contains("fn wrap(a: Seq<String>)"), "{}", m.code);
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(source, "Bad", |o| matches!(o, Outcome::InvariantViolated{trace,..} if trace.len()==2));
}

#[test]
fn a_named_empty_path_can_be_extended_and_sliced() {
    let source = r"---- MODULE Paths ----
EXTENDS Naturals, Sequences
Genesis == <<>>
VARIABLE path
Height(p) == IF p = Genesis THEN 0 ELSE p[Len(p)]
Init == path = Genesis
Next == path' = IF Len(path) = 0 THEN Append(path, 1) ELSE Genesis
Good == Height(path) = Len(path) /\ SubSeq(path, 1, 0) = Genesis
Empty == path = Genesis
====";
    run(source, "Good", |o| matches!(o, Outcome::Ok));
    run(
        source,
        "Empty",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
}
