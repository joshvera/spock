#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use spock_engine::packed_cpu;
use spock_engine::{Backend, Options, Outcome};
use spock_ir::Program;

fn load(source: &str) -> Program {
    spock_types::load("test.spock", source, None).unwrap()
}
fn options() -> Options {
    Options { workers: 1, sleep: false, rewrites: true, ..Options::exact() }
}

const HAND: &str = include_str!("../../../specs/two_phase.spock");
const COMMIT: &str = include_str!("../../../specs/tcommit.spock");

fn compare(p: &Program) -> spock_engine::Report {
    let opts = options();
    let reference = spock_engine::check_on(p, &opts, Backend::Vm);
    let run = packed_cpu::check(p, &opts, packed_cpu::Mode::Require).expect("must be admitted");
    assert!(run.detail.contains("jit") || run.detail.contains("diagram"), "{}", run.detail);
    let actual = run.report;
    assert_eq!(actual.outcome, reference.outcome);
    assert_eq!(actual.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (actual.distinct, actual.generated, actual.depth),
        (reference.distinct, reference.generated, reference.depth)
    );
    assert_eq!(actual.unchecked, reference.unchecked);
    assert_eq!(actual.witnesses, reference.witnesses);
    actual
}

#[test]
fn frontier_growth_stutters_and_all_depths_match_vm() {
    if Backend::default() == Backend::Vm {
        return;
    }
    for source in [HAND, COMMIT] {
        let p = load(source);
        assert_eq!(compare(&p).outcome, Outcome::Ok);
    }
    let seven = HAND.replace("{r1, r2, r3}", "{r1,r2,r3,r4,r5,r6,r7}");
    let report = compare(&load(&seven));
    assert_eq!((report.distinct, report.generated, report.depth), (296448, 2744706, 23));
}

#[test]
fn noninitial_invariant_failure_has_the_same_shortest_trace() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let mutant = HAND.replace(" && all rm: RM { rm in self.tm_prepared }", "");
    let r = compare(&load(&mutant));
    assert!(matches!(r.outcome,Outcome::InvariantViolated{trace,..} if trace.len()==4));
}

const ORDER: &str = r#"
type Phase = | Start | Left | Right | Bad
struct State { phase: Phase, }
impl State {
 action init() -> State { State { phase: Start } }
 action left(self) -> State { require self.phase == Start; Self { ..self, phase: Left } }
 action right(self) -> State { require self.phase == Start; Self { ..self, phase: Right } }
 action fail(self) -> State { require self.phase == Left; Self { ..self, phase: Bad } }
 action next(self) -> State { any { self.left(), self.right(), self.fail() } }
 fn safe(self) -> Bool { self.phase != Bad }
}
model test {
 init = State::init;
 next = State::next;
 invariants = [State::safe];
}
"#;

#[test]
fn pending_invariant_precedes_a_later_deadlock_and_deadlocks_replay() {
    if Backend::default() == Backend::Vm {
        return;
    }
    assert!(
        matches!(compare(&load(ORDER)).outcome,Outcome::InvariantViolated{trace,..} if trace.len()==3)
    );
    let deadlock = ORDER.replace("invariants = [State::safe];", "");
    assert!(matches!(compare(&load(&deadlock)).outcome,Outcome::Deadlock{trace} if trace.len()==2));
}

#[test]
fn explicit_modes_limits_and_unsupported_models_decline_before_search() {
    let p = load(HAND);
    for opts in [
        Options { workers: 2, ..options() },
        Options { coi: true, ..options() },
        Options { por: true, ..options() },
        Options { max_generated: Some(2), ..options() },
        Options { max_distinct: Some(3), ..options() },
        Options { sleep: true, sleep_after: 0, ..options() },
    ] {
        assert!(packed_cpu::check(&p, &opts, packed_cpu::Mode::Require).is_err());
    }
    let lock = load(include_str!("../../../specs/lock.spock"));
    assert!(packed_cpu::check(&lock, &options(), packed_cpu::Mode::Require).is_err());
    if Backend::default() == Backend::Vm {
        assert!(packed_cpu::check(&p, &options(), packed_cpu::Mode::Require).is_err());
        return;
    }
    let tiny = Options { max_memory_bytes: Some(1), ..options() };
    assert!(
        packed_cpu::check(&p, &tiny, packed_cpu::Mode::Require)
            .unwrap()
            .report
            .outcome
            .is_out_of_memory()
    );
}

#[test]
fn stutters_are_enabled_edges_and_duplicate_actions_are_counted() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let stutter = ORDER
        .replace("self.left(), self.right(), self.fail()", "self.left(), self.left()")
        .replace("phase: Left", "phase: Start");
    let r = compare(&load(&stutter));
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!((r.distinct, r.generated, r.depth), (1, 3, 1));
}

#[test]
fn a_branching_witness_never_disappears_into_a_packed_success() {
    let source = ORDER
        .replace(
            "fn safe(self)",
            "fn reachable() -> Temporal { possibly(State::safe) } fn safe(self)",
        )
        .replace(
            "invariants = [State::safe];",
            "properties = [State::reachable]; deadlock = false;",
        );
    let p = load(&source);
    let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
    assert_eq!(reference.outcome, Outcome::Ok);
    assert_eq!(reference.witnesses.len(), 1);
    assert!(packed_cpu::check(&p, &options(), packed_cpu::Mode::Require).is_err());
}

#[test]
fn full_expansion_counts_sleeping_transitions() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let p = load(
        r#"
struct State { a: Bool, b: Bool }
impl State {
    action init() -> State { State { a: false, b: false } }
    action a(self) -> State { require !self.a; Self { ..self, a: true } }
    action b(self) -> State { require !self.b; Self { ..self, b: true } }
    action next(self) -> State { any { self.a(), self.b() } }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#,
    );
    let opts = Options { sleep: true, sleep_after: 1, ..options() };
    let fast = packed_cpu::check(&p, &opts, packed_cpu::Mode::Require).unwrap().report;
    let reference = spock_engine::check_on(&p, &Options { sleep_after: 0, ..opts }, Backend::Vm);
    assert_eq!(fast.outcome, Outcome::Ok);
    assert_eq!(fast.outcome, reference.outcome);
    assert_eq!(fast.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!((fast.generated, reference.generated), (5, 5));
}

// A Boolean lattice reaches a wide frontier before the last bit can be set.
// Duplicate paths across levels and an error beyond the handoff exercise both
// completion and the ordinary engine's shortest-trace reconstruction.
fn lattice(bits: usize, fail: bool) -> Program {
    let join = |f: fn(usize) -> String, sep: &str| (0..bits).map(f).collect::<Vec<_>>().join(sep);
    let fields = join(|i| format!("b{i}: Bool"), ", ");
    let init = join(|i| format!("b{i}: false"), ", ");
    let actions = join(
        |i| {
            format!(
                "action set{i}(self) -> State {{ require !self.b{i}; Self {{ ..self, b{i}: true }} }}"
            )
        },
        "\n",
    );
    let next = join(|i| format!("self.set{i}()"), ", ");
    let invariant = if fail { join(|i| format!("!self.b{i}"), " || ") } else { "true".into() };
    load(&format!("struct State {{ {fields} }}
impl State {{
 action init() -> State {{ State {{ {init} }} }}
 {actions}
 action next(self) -> State {{ any {{ {next} }} }}
 fn safe(self) -> Bool {{ {invariant} }}
}}
model lattice {{ init = State::init; next = State::next; deadlock = false; invariants = [State::safe]; }}"))
}

#[test]
fn auto_transfers_all_visited_levels_and_replays_a_late_failure() {
    if Backend::default() == Backend::Vm {
        return;
    }
    for fail in [false, true] {
        let p = lattice(11, fail);
        let opts = options();
        let reference = spock_engine::check_on(&p, &opts, Backend::Vm);
        let run = packed_cpu::check(&p, &opts, packed_cpu::Mode::Auto).unwrap();
        assert!(run.detail.contains("jit"), "{}", run.detail);
        let r = run.report;
        assert_eq!(r.outcome, reference.outcome);
        assert_eq!(
            (r.distinct, r.generated, r.depth),
            (reference.distinct, reference.generated, reference.depth)
        );
        assert_eq!(r.distinct_by_depth, reference.distinct_by_depth);
        if fail {
            assert!(matches!(r.outcome,Outcome::InvariantViolated{trace,..} if trace.len()==12));
            assert!(run.detail.contains("replayed"));
        } else {
            assert_eq!(r.outcome, Outcome::Ok);
            assert_eq!((r.distinct, r.generated, r.depth), (2048, 11265, 12));
        }
    }
}

#[test]
fn auto_leaves_small_searches_on_the_ordinary_engine() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let run = packed_cpu::check(&lattice(3, false), &options(), packed_cpu::Mode::Auto).unwrap();
    assert!(!run.detail.contains("jit"));
    assert_eq!((run.report.distinct, run.report.generated, run.report.depth), (8, 13, 4));
}

#[test]
fn multiple_initial_states_include_duplicate_emissions_and_prior_keys() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source = ORDER
        .replace(
            "State { phase: Start }",
            "any { State { phase: Start }, State { phase: Start }, State { phase: Left } }",
        )
        .replace("invariants = [State::safe];", "deadlock = false;");
    let r = compare(&load(&source));
    assert_eq!((r.distinct, r.generated, r.depth), (4, 6, 2));
}

#[test]
fn guarded_updates_on_total_maps_compile_after_domain_expansion() {
    if Backend::default() == Backend::Vm {
        return;
    }
    // Migration preserves TLA+ EXCEPT's no-op on a missing key.
    let mut source = HAND.to_owned();
    for ctor in ["Prepared", "Aborted", "Committed"] {
        source = source.replace(&format!("self.rm_state.update(rm, {ctor})"),
            &format!("{{ let src = self.rm_state; let key = rm; if src.contains_key(key) {{ src.update(key, {ctor}) }} else {{ src }} }}"));
    }
    assert_ne!(source, HAND);
    let r = compare(&load(&source));
    assert_eq!((r.distinct, r.generated, r.depth), (288, 1146, 11));
}

// The choices cover the domain in two disjoint runs. The earlier stutter
// and duplicate exercise first-discovery counters inside a batch.
const SETS: &str = r#"
type V = | Z | B | A | Q | C | R | D | S | E | T | F | U
struct State { seen: Set<V>, }
impl State {
    action init() -> State { State { seen: {} } }
    action put(self, v: V) -> State { Self { ..self, seen: self.seen | {v} } }
    action next(self) -> State {
        any {
            self,
            self.put(Z),
            any x in {Z,B,A,Q,C,R,D,S,E,T,F,U} - self.seen { self.put(x) },
            {
                require self.seen.len() > 1;
                any x in self.seen { Self { ..self, seen: self.seen - {x} } }
            },
        }
    }
    fn safe(self) -> Bool { self.seen.len() <= 12 && (self.seen.is_empty() || 1 <= self.seen.len()) }
}
model test {
 init = State::init;
 next = State::next;
 invariants = [State::safe];
}
"#;

#[test]
fn cardinality_guards_and_ordered_set_failure_match_vm() {
    if Backend::default() == Backend::Vm {
        return;
    }
    assert_eq!(compare(&load(SETS)).distinct, 4096);
    let p = load(&SETS.replace("<= 12", "< 10"));
    let opts = options();
    let reference = spock_engine::check_on(&p, &opts, Backend::Vm);
    let run = packed_cpu::check(&p, &opts, packed_cpu::Mode::Auto).unwrap();
    assert_eq!(run.report.outcome, reference.outcome);
    assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (run.report.distinct, run.report.generated, run.report.depth),
        (reference.distinct, reference.generated, reference.depth)
    );
    assert!(matches!(run.report.outcome, Outcome::InvariantViolated {trace,..} if trace.len()==11));
    assert!(run.detail.contains("confirmed"), "{}", run.detail);
}

#[test]
fn literal_set_iteration_keeps_ordinary_replay() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source =
        SETS.replace(" - self.seen { self.put(x)", " { self.put(x)").replace("<= 12", "< 3");
    let p = load(&source);
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Require).unwrap();
    assert!(run.detail.contains("replayed"), "{}", run.detail);
    assert_eq!(run.report.outcome, spock_engine::check_on(&p, &options(), Backend::Vm).outcome);
}

#[test]
fn set_difference_uses_canonical_order_through_a_non_tail_bind() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source = SETS
        .replace("{Z,B,A,Q,C,R,D,S,E,T,F,U}", "{U,F,C,Z,T,A,B,E,Q,D,R,S}")
        .replace("self.put(x)", "let s = self.put(x); s.put(Z)")
        .replace("<= 12", "< 4");
    let p = load(&source);
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Require).unwrap();
    assert!(run.detail.contains("confirmed"), "{}", run.detail);
    assert!(matches!(compare(&p).outcome, Outcome::InvariantViolated { .. }));
}

#[test]
fn exact_sleep_sets_preserve_first_arrival_on_failure() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let p = load(
        r#"
type V = | X
struct State { a: Set<V>, b: Set<V>, c: Set<V> }
impl State {
    action init() -> State { State { a: {}, b: {}, c: {} } }
    action a(self) -> State { require self.a.is_empty(); Self { ..self, a: {X} } }
    action b(self) -> State { require self.b.is_empty(); Self { ..self, b: {X} } }
    action c(self) -> State { require self.c.is_empty(); Self { ..self, c: {X} } }
    action next(self) -> State { any { self.a(), self.b(), self.c() } }
    fn safe(self) -> Bool { self.a.is_empty() || self.b.is_empty() || self.c.is_empty() }
}
model m { init = State::init; next = State::next; invariants = [State::safe]; }
"#,
    );
    let opts = Options { sleep: true, sleep_after: 1, ..options() };
    let run = packed_cpu::check(&p, &opts, packed_cpu::Mode::Require).unwrap();
    assert!(run.detail.contains("confirmed"), "{}", run.detail);
    let reference = spock_engine::check_on(&p, &Options { sleep_after: 0, ..opts }, Backend::Vm);
    assert_eq!(run.report.outcome, reference.outcome);
    assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (run.report.generated, run.report.distinct, run.report.depth),
        (reference.generated, reference.distinct, reference.depth)
    );
    assert!(matches!(reference.outcome, Outcome::InvariantViolated { .. }));
}

#[test]
fn direct_membership_survives_queue_growth_and_a_full_domain() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let p = load(
        r#"
type V = | A | B | C | D | E | F | G | H | I | J | K | L | M | N | O | P
struct State { s: Set<V> }
impl State {
 action init() -> State { State { s: {} } }
 action next(self) -> State {
    any x in {A,B,C,D,E,F,G,H,I,J,K,L,M,N,O,P} - self.s { State { s: self.s | {x} } }
 }
}
model test { init = State::init; next = State::next; deadlock = false; }
"#,
    );
    let r = packed_cpu::check(&p, &options(), packed_cpu::Mode::Require).unwrap().report;
    assert_eq!(r.outcome, Outcome::Ok);
    // Each element is missing from half of the possible sets.
    assert_eq!((r.distinct, r.generated, r.depth), (65536, 1 + 16 * 32768, 17));
}

const COUNTERS: &str = r#"
type Port = | West | East | North | South
struct State { n: Map<Port, Int> }
impl State {
    action init() -> State { State { n: {k -> 0 for k: Port} } }
    action next(self) -> State {
        any k: Port {
            Self { ..self, n: self.n.update(k, if self.n[k] < 5 { self.n[k] + 1 } else { 0 }) },
            Self { ..self, n: self.n.update(k, 0) }
        }
    }
    fn safe(self) -> Bool { exists k: Port { self.n[k] != 6 } }
}
model test { init = State::init; next = State::next; invariants = [State::safe]; }
"#;

#[test]
fn cyclic_counter_success_and_last_level_failure_match_vm() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let report = compare(&load(COUNTERS));
    assert_eq!((report.distinct, report.generated, report.depth), (1296, 10369, 21));
    let mutant = COUNTERS.replace("!= 6", "!= 5");
    assert!(matches!(compare(&load(&mutant)).outcome, Outcome::InvariantViolated { .. }));
}

#[test]
fn narrowing_must_not_hide_a_violation_beyond_the_packed_word() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source = COUNTERS
        .replace("Port = | West | East | North | South", "Port = | West")
        .replace("< 5", "< 140")
        .replace("!= 6", "!= 133");
    let p = load(&source);
    let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
    assert!(matches!(reference.outcome, Outcome::InvariantViolated { .. }));
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Try).unwrap();
    assert_eq!(run.report.outcome, reference.outcome);
    assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (run.report.distinct, run.report.generated),
        (reference.distinct, reference.generated)
    );
}

const COMPETING: &str = r#"
type Slot = | X | Y
struct State { n: Map<Slot, Int> }
impl State {
    action init() -> State {
        any {
            State { n: {k -> 0 for k: Slot} },
            State { n: {k -> 0 for k: Slot} },
            State { n: {k -> 1 for k: Slot} },
        }
    }
    action put(self, x: Int) -> State { Self { ..self, n: self.n.update(X, x) } }
    action next(self) -> State {
        any {
            { require self.n[X] == 0; any { self.put(2), self.put(3), self.put(4) } },
            { require self.n[X] == 1; self },
            { require self.n[X] == 2; any { self, self.put(5), self.put(5) } },
            { require self.n[X] == 4; any { self.put(5), self.put(6), self.put(7) } },
        }
    }
    fn safe(self) -> Bool { self.n[X] != 6 }
}
model test { init = State::init; next = State::next; invariants = [State::safe]; }
"#;

#[test]
fn competing_failures_count_the_earliest_partial_level_in_parent_order() {
    if Backend::default() == Backend::Vm {
        return;
    }
    for (source, dead, distinct, generated) in [
        (COMPETING.to_owned(), true, 6, 10),
        (COMPETING.replace("self.put(3), self.put(4)", "self.put(4), self.put(3)"), false, 7, 12),
        (COMPETING.replace("invariants =", "deadlock = false; invariants ="), false, 7, 12),
    ] {
        let model = load(&source);
        let run = packed_cpu::check(&model, &options(), packed_cpu::Mode::Require).unwrap();
        assert!(
            run.detail.contains("diagram") && run.detail.contains("confirmed"),
            "{}",
            run.detail
        );
        let report = compare(&model);
        assert_eq!((report.depth, report.distinct, report.generated), (3, distinct, generated));
        assert_eq!(report.distinct_by_depth, [2, 5]);
        if dead {
            assert!(matches!(report.outcome, Outcome::Deadlock { trace } if trace.len() == 2));
        } else {
            assert!(
                matches!(report.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 3)
            );
        }
    }
}

#[test]
fn cold_and_warm_handoffs_preserve_fairness_free_safety_and_signed_values() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let negative = COUNTERS
        .replace("k -> 0", "k -> -3")
        .replace("< 5", "< 3")
        .replace("else { 0 }", "else { -3 }")
        .replace("!= 6", "!= 3")
        .replace("invariants =", "fairness = [weakly_fair(State::next)]; invariants =");
    let p = load(&negative);
    let reference = compare(&p);
    assert!(matches!(reference.outcome, Outcome::InvariantViolated { .. }));
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Auto).unwrap();
    assert!(run.detail.contains("diagram") && run.detail.contains("confirmed"), "{}", run.detail);
    assert_eq!(run.report.outcome, reference.outcome);
    assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (run.report.distinct, run.report.generated, run.report.depth),
        (reference.distinct, reference.generated, reference.depth)
    );
}

#[test]
fn complexity_cutoff_discards_provisional_counts_before_ordinary_search() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let p = load(
        r#"
type Slot = | Lo | Hi
struct State { n: Map<Slot, Int> }
impl State {
    action init() -> State { State { n: {k -> 0 for k: Slot} } }
    action next(self) -> State {
        any {
            { require self.n[Lo] < 24; Self { ..self, n: self.n.update(Lo, self.n[Lo] + 1) } },
            { require self.n[Lo] == 24 && self.n[Hi] < 24;
              Self { ..self, n: self.n.update(Lo, 0).update(Hi, self.n[Hi] + 1) } },
        }
    }
}
model m { init = State::init; next = State::next; }
"#,
    );
    let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Try).unwrap();
    assert!(run.detail.contains("declined"), "{}", run.detail);
    assert_eq!(run.report.outcome, reference.outcome);
    assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!((run.report.distinct, run.report.generated, run.report.depth), (625, 625, 625));
}

#[test]
fn deadlocked_initial_state_after_a_sibling_with_children_counts_the_partial_level() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let p =
        load(&COMPETING.replace("require self.n[X] == 1; self", "require self.n[X] == 9; self"));
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Require).unwrap();
    assert!(run.detail.contains("confirmed"), "{}", run.detail);
    let r = compare(&p);
    assert_eq!((r.distinct, r.generated, r.depth), (5, 6, 2));
    assert_eq!(r.distinct_by_depth, [2]);
    assert!(matches!(r.outcome, Outcome::Deadlock {trace} if trace.len() == 1));
}

#[test]
fn a_non_power_of_two_range_must_fit_even_on_unreachable_encodings() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source = COUNTERS
        .replace("Map<Port, Int>", "Map<Port, 0..=2>")
        .replace("< 5", "< 2")
        .replace("!= 6", "!= 2");
    assert!(matches!(compare(&load(&source)).outcome, Outcome::InvariantViolated { .. }));
    // The unused code 3 also satisfies != 2. The compiler cannot prove
    // that adding one there will stay in range, so it must decline.
    let p = load(&source.replace("self.n[k] < 2", "self.n[k] != 2"));
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Try).unwrap();
    let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
    assert!(run.detail.contains("declined"), "{}", run.detail);
    assert_eq!(run.report.outcome, reference.outcome);
    assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (run.report.distinct, run.report.generated),
        (reference.distinct, reference.generated)
    );
}

#[test]
fn inductive_predicates_are_checked_after_promotion_in_declaration_order() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let mut late = lattice(11, true);
    late.model.inductive = std::mem::take(&mut late.model.invariants);
    let tied = load(
        &ORDER
            .replace("fn safe(self)", "fn other(self) -> Bool { self.phase != Bad } fn safe(self)")
            .replace(
                "invariants = [State::safe];",
                "invariants = [State::safe]; inductive = [State::safe, State::other];",
            ),
    );
    let mut two = tied.clone();
    two.model.invariants.clear();
    let only = load(&ORDER.replace("invariants =", "inductive ="));
    let counter = load(&COUNTERS.replace("invariants =", "inductive =").replace("!= 6", "!= 5"));
    for p in [&late, &tied, &two, &only, &counter] {
        let reference = spock_engine::check_on(p, &options(), Backend::Vm);
        assert!(
            matches!(&reference.outcome, Outcome::InvariantViolated {name,..} if name=="State::safe")
        );
        for mode in [packed_cpu::Mode::Auto, packed_cpu::Mode::Require] {
            let run = packed_cpu::check(p, &options(), mode).expect("supported predicate");
            let actual = run.report;
            assert_eq!(actual.outcome, reference.outcome, "{}", run.detail);
            assert_eq!(actual.distinct_by_depth, reference.distinct_by_depth);
            assert_eq!(
                (actual.distinct, actual.generated, actual.depth),
                (reference.distinct, reference.generated, reference.depth)
            );
            assert_eq!(actual.unchecked, reference.unchecked);
            assert_eq!(actual.witnesses, reference.witnesses);
        }
    }
}

#[test]
fn an_unsupported_inductive_predicate_cannot_be_lost_on_promotion() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let p = load(&SETS.replace("invariants =", "inductive =").replace("<= 12", "/ 2 < 5"));
    let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
    assert!(matches!(&reference.outcome, Outcome::InvariantViolated { .. }));
    assert!(packed_cpu::check(&p, &options(), packed_cpu::Mode::Require).is_err());
    for mode in [packed_cpu::Mode::Auto, packed_cpu::Mode::Try] {
        let actual = packed_cpu::check(&p, &options(), mode).unwrap().report;
        assert_eq!(actual.outcome, reference.outcome);
        assert_eq!(actual.distinct_by_depth, reference.distinct_by_depth);
        assert_eq!(
            (actual.distinct, actual.generated, actual.depth),
            (reference.distinct, reference.generated, reference.depth)
        );
    }
}
#[test]
fn maps_of_votes_and_variant_payloads_preserve_counts_and_the_first_late_failure() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source = HAND.replace("{r1, r2, r3}", "{r1,r2,r3,r4,r5}");
    let fail=source.replace("all rm1: RM, rm2: RM { !(self.rm_state[rm1] == Aborted && self.rm_state[rm2] == Committed) }","!(all rm: RM { self.rm_state[rm] == Aborted })");
    for (text, broken) in [(&source, false), (&fail, true)] {
        let p = load(text);
        let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
        assert_eq!(matches!(reference.outcome, Outcome::InvariantViolated { .. }), broken);
        let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Auto).unwrap();
        assert!(run.detail.contains("diagram"), "{}", run.detail);
        let actual = run.report;
        assert_eq!(actual.outcome, reference.outcome);
        assert_eq!(actual.distinct_by_depth, reference.distinct_by_depth);
        assert_eq!(
            (actual.distinct, actual.generated, actual.depth),
            (reference.distinct, reference.generated, reference.depth)
        );
    }
}
const PRODUCT: &str = r#"
type Phase = | Open | Shut | Done
struct State { a: Bool,b: Bool,c: Phase,d: Bool, }
impl State {
 action init() -> State {
    any a:Bool,b:Bool,c:Phase {
        let d:Bool=one_of({true,false,true});
        State {a,b,c,d}
    }
 }
 action next(self) -> State {self}
 fn safe(self) -> Bool {self.d || !self.d}
}
model m {init=State::init;next=State::next;invariants=[State::safe];}
"#;

#[test]
fn initial_choices_can_stream_only_when_all_decisions_are_in_the_identity_state() {
    if Backend::default() == Backend::Vm {
        return;
    }
    for (source, eligible, distinct, generated) in [
        (PRODUCT.to_owned(), true, 24, 48),
        (PRODUCT.replace("State {a,b,c,d}", "require a; State {a,b,c,d}"), true, 12, 24),
        (
            PRODUCT.replace("{true,false,true}", "if a { {true,false} } else { {false} }"),
            true,
            18,
            36,
        ),
        (PRODUCT.replace("State {a,b,c,d}", "require false; State {a,b,c,d}"), false, 0, 0),
        (PRODUCT.replace("State {a,b,c,d}", "State {a,b,c,d: b}"), false, 12, 36),
        (PRODUCT.replace("State {self}", "State {Self {..self,a: !self.a}}"), false, 24, 48),
        (PRODUCT.replace("State {a,b,c,d}", "State {a: b,b: a,c,d}"), true, 24, 48),
    ] {
        let p = load(&source);
        let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
        assert_eq!((reference.distinct, reference.generated), (distinct, generated));
        let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Auto).unwrap();
        assert_eq!(run.detail.contains("streamed Init"), eligible, "{}", run.detail);
        let actual = run.report;
        assert_eq!(actual.outcome, reference.outcome);
        assert_eq!(actual.distinct_by_depth, reference.distinct_by_depth);
        assert_eq!(
            (actual.distinct, actual.generated, actual.depth),
            (reference.distinct, reference.generated, reference.depth)
        );
    }
}
#[test]
fn an_invalid_initial_value_in_a_product_keeps_ordinary_first_failure_and_counts() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let p = load(
        &PRODUCT.replace("self.d || !self.d", "!(self.a && self.b && self.c == Done && self.d)"),
    );
    let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
    assert!(matches!(reference.outcome, Outcome::InvariantViolated { .. }));
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Auto).unwrap();
    let actual = run.report;
    assert_eq!(actual.outcome, reference.outcome);
    assert_eq!(actual.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (actual.distinct, actual.generated, actual.depth),
        (reference.distinct, reference.generated, reference.depth)
    );
}

#[test]
fn injective_choices_of_subsets_and_strings_preserve_equal_values() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let case = r#"
type Key = | First | Last
struct State { selected:Set<Key>, who:String, enabled:Bool, }
impl State {
    action init() -> State {
        let selected: Set<Key> = one_of({First,Last}.subsets());
        let who: String = one_of({"one","two","one"});
        any enabled: Bool { State {selected,who,enabled} }
    }
    action next(self) -> State { self }
}
model m {init=State::init;next=State::next;}
"#;
    let p = load(case);
    let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
    assert_eq!((reference.distinct, reference.generated), (16, 32));
    let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Auto).unwrap();
    assert!(run.detail.contains("streamed Init"), "{}", run.detail);
    assert_eq!(run.report.outcome, reference.outcome);
    assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(
        (run.report.distinct, run.report.generated, run.report.depth),
        (reference.distinct, reference.generated, reference.depth)
    );
}

#[test]
fn product_promotion_counts_each_initial_state_once_and_obeys_assumptions() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let case = r#"
struct State { x:Int, y:Int, z:Int, }
fn allowed() -> Bool { true }
impl State {
    action init() -> State {
        let x: Int = one_of(1..=17);
        let y: Int = one_of(1..=17);
        let z: Int = one_of(1..=17);
        State {x,y,z}
    }
    action next(self) -> State { self }
    fn safe(self) -> Bool { self.x + self.y + self.z <= 51 }
}
model m {init=State::init;next=State::next;assumptions=[allowed];invariants=[State::safe];}
"#;
    for (text, ok) in [
        (case.to_owned(), true),
        (case.replace("<= 51", "< 51"), false),
        (case.replace("{ true }", "{ false }"), false),
    ] {
        let p = load(&text);
        let reference = spock_engine::check_on(&p, &options(), Backend::Vm);
        if ok {
            assert_eq!((reference.distinct, reference.generated), (4913, 9826));
        } else if text.contains("{ false }") {
            assert!(matches!(reference.outcome, Outcome::AssumptionViolated { .. }));
        } else {
            assert!(matches!(reference.outcome, Outcome::InvariantViolated { .. }));
            assert_eq!(reference.generated, 4913);
        }
        let run = packed_cpu::check(&p, &options(), packed_cpu::Mode::Auto).unwrap();
        assert_eq!(run.detail.contains("streamed Init"), ok, "{}", run.detail);
        assert_eq!(run.report.outcome, reference.outcome);
        assert_eq!(run.report.distinct_by_depth, reference.distinct_by_depth);
        assert_eq!(
            (run.report.distinct, run.report.generated, run.report.depth),
            (reference.distinct, reference.generated, reference.depth)
        );
    }
}

// A complete warm frontier of 260 states, followed by a level large
// enough to grow the exact table. Two different edges and stutters
// make generated counts sensitive to where the first failure occurs.
const BLOCKS: &str = r#"
struct State { phase:String, n:Int, }
impl State {
    action init() -> State { State { phase:"start", n:0 } }
    action step(self, i:Int) -> State { State { phase:"end", n:self.n * 80 + i } }
    action next(self) -> State {
        any {
            { require self.phase=="start"; any x in 0..=259 { State { phase:"run", n:x } } },
            { require self.phase=="run"; any i in 0..=79 { any { self, self.step(i), self.step(i) } } },
            { require self.phase=="end"; self },
        }
    }
    fn valid(self) -> Bool { self.n < 100000 }
}
model m { init=State::init; next=State::next; invariants=[State::valid]; }
"#;

fn compare_auto(p: &Program) -> packed_cpu::Run {
    let reference = spock_engine::check_on(p, &options(), Backend::Vm);
    let run = packed_cpu::check(p, &options(), packed_cpu::Mode::Auto).unwrap();
    let r = &run.report;
    assert_eq!(r.outcome, reference.outcome, "{}", run.detail);
    assert_eq!(
        (r.distinct, r.generated, r.depth),
        (reference.distinct, reference.generated, reference.depth),
        "{}",
        run.detail
    );
    assert_eq!(r.distinct_by_depth, reference.distinct_by_depth);
    assert_eq!(r.unchecked, reference.unchecked);
    assert_eq!(r.witnesses, reference.witnesses);
    run
}

#[test]
fn batched_emissions_count_duplicate_edges_stutters_and_the_first_problem() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let ok = compare_auto(&load(BLOCKS));
    assert!(ok.detail.contains("block,"), "{}", ok.detail);
    assert_eq!(ok.report.outcome, Outcome::Ok);
    assert_eq!((ok.report.distinct, ok.report.generated, ok.report.depth), (21061, 83461, 3));
    let bad = compare_auto(&load(&BLOCKS.replace("100000", "20217")));
    assert!(bad.detail.contains("confirmed"), "{}", bad.detail);
    assert!(matches!(bad.report.outcome, Outcome::InvariantViolated { .. }));
    let dead = compare_auto(&load(
        &BLOCKS
            .replace("require self.phase==\"run\";", "require self.phase==\"run\" && self.n!=53;"),
    ));
    assert!(dead.detail.contains("confirmed"), "{}", dead.detail);
    assert!(matches!(dead.report.outcome, Outcome::Deadlock { .. }));
    assert_eq!((dead.report.distinct, dead.report.generated, dead.report.depth), (4501, 12981, 3));
}

#[test]
fn block_capacity_limits_drop_all_provisional_counts_and_resume_the_prefix() {
    if Backend::default() == Backend::Vm {
        return;
    }
    // More than 65,536 different slot values, then more than 4,096
    // emissions on a single parent, then a partial operation.
    for case in [
        BLOCKS.replace("* 80", "* 260").replace("0..=79", "0..=259"),
        BLOCKS.replace("0..=79", "0..=1600").replace("100000", "1000"),
        BLOCKS.replace("self.n * 80 + i", "i / (self.n - 31)"),
    ] {
        let run = compare_auto(&load(&case));
        assert!(run.detail.contains("block declined"), "{}", run.detail);
    }
}

#[test]
fn a_declared_symmetry_keeps_the_first_concrete_state_and_action_arguments() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source = r#"
type Worker;
struct State { phase:String, id:Int, active:Set<Worker>, }
impl State {
    action init()->State { State { phase:"init", id:0, active:{} } }
    action start(self, w:Worker)->State {
        require !(w in self.active);
        Self { ..self, active:self.active | {w} }
    }
    action next(self)->State {
        any {
            { require self.phase=="init"; any i in 1..=300 { Self { ..self, phase:"run", id:i } } },
            { require self.phase=="run"; any w:Worker { self.start(w) } },
        }
    }
    fn safe(self)->Bool { self.id!=167 || self.active.len()<3 }
}
model m {
    type Worker = {w1,w2,w3};
    init=State::init;next=State::next;
    invariants=[State::safe];symmetry=[Worker];
}
"#;
    let run = compare_auto(&load(source));
    assert!(run.detail.contains("block,") && run.detail.contains("confirmed"), "{}", run.detail);
    assert!(matches!(run.report.outcome, Outcome::InvariantViolated { .. }));
    let all = compare_auto(&load(&source.replace("self.id!=167", "true")));
    assert!(matches!(all.report.outcome, Outcome::Deadlock { .. }));
    assert_eq!(all.report.distinct, 1201);
    assert!(all.detail.contains("confirmed"), "{}", all.detail);
}

const HISTORIES: &str = r#"
type Item = | A | B | C
struct State {
    hist: Seq<Item>,
    used: Set<Item>,
    count: Map<Item, Int>,
}
impl State {
    action init() -> State {
        State { hist: [], used: {}, count: {k -> 0 for k: Item} }
    }
    action add(self, c: Item) -> State {
        require self.hist.len() < 8;
        Self {
            ..self,
            hist: self.hist.push(c),
            used: self.used | {c},
            count: self.count.update(c, self.count[c] + 1),
        }
    }
    action next(self) -> State {
        any {
            any c: Item { self.add(c), self.add(c) },
            self,
        }
    }
    fn valid(self) -> Bool {
        all t: Item { self.count[t] <= self.hist.len() }
    }
}
model m { init=State::init; next=State::next; invariants=[State::valid]; }
"#;

// The first history with three distinct leading items starts with ABC.
// At length 7, 405 earlier parents have already had all their successors
// counted, including duplicates and stutters. The next emission discovers
// the first failing state at length 8. A deadlock on that same parent
// would leave exactly one fewer distinct and one fewer generated state.
#[test]
fn renaming_preserves_the_partial_level_and_concrete_first_failure() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let early = "self.hist[0] == self.hist[1] || self.hist[1] == self.hist[2] || self.hist[0] == self.hist[2]";
    let ok = compare_auto(&load(HISTORIES));
    assert!(ok.detail.contains("orbit,"), "{}", ok.detail);
    assert_eq!(ok.report.outcome, Outcome::Ok);
    assert_eq!((ok.report.distinct, ok.report.generated, ok.report.depth), (9841, 29522, 9));
    let bad = HISTORIES
        .replace("all t: Item", &format!("(self.hist.len() < 8 || {early}) && all t: Item"));
    let dead = HISTORIES.replace(
        "        any {",
        &format!("        require self.hist.len() < 7 || {early};\n        any {{"),
    );
    let v = compare_auto(&load(&bad));
    let d = compare_auto(&load(&dead));
    for r in [&v, &d] {
        assert!(r.detail.contains("orbit,") && r.detail.contains("confirmed"), "{}", r.detail);
    }
    assert!(matches!(v.report.outcome, Outcome::InvariantViolated { .. }));
    assert_eq!((v.report.distinct, v.report.generated, v.report.depth), (4496, 10488, 9));
    assert!(matches!(d.report.outcome, Outcome::Deadlock { .. }));
    assert_eq!((d.report.distinct, d.report.generated, d.report.depth), (4495, 10487, 9));
}

#[test]
fn a_named_constructor_or_an_order_dependent_choice_keeps_concrete_bfs() {
    if Backend::default() == Backend::Vm {
        return;
    }
    for condition in [
        "self.hist.len() < 8 || self.hist[0] != C",
        "self.hist.len() < 8 || self.hist[0] == (choose t in self.used { true })",
        "self.hist.len() < 8 || self.hist[0] in {A, B}",
    ] {
        let src = HISTORIES.replace("all t: Item", &format!("({condition}) && all t: Item"));
        let run = compare_auto(&load(&src));
        assert!(!run.detail.contains("orbit,"), "{}", run.detail);
        assert!(matches!(run.report.outcome, Outcome::InvariantViolated { .. }));
    }
}

#[test]
fn sequence_after_a_record_and_partial_universal_match_the_vm() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let src = HISTORIES
        .replace("type Item = | A | B | C", "type Item = | A | B | C | D")
        .replace("self.hist.len() < 8", "self.hist.len() < 6")
        .replace("struct State {", "struct Pair { x: Int, y: Int }\nstruct State { pair: Pair,")
        .replace("State { hist: []", "State { pair: Pair {x: 1, y: 2}, hist: []")
        .replace("all t: Item { self.count[t] <= self.hist.len() }",
            "self.pair.x < self.pair.y && self.used == self.hist.elements() && all t: Item { self.count[t] == 0 || 6 / self.count[t] >= 1 }");
    let ok = compare_auto(&load(&src));
    assert!(ok.detail.contains("orbit,"), "{}", ok.detail);
    assert_eq!(ok.report.outcome, Outcome::Ok);
    assert_eq!(ok.report.distinct, 5461);
    let fault = src.replace("self.count[t] == 0 ||", "self.hist.len() < 6 ||");
    let run = compare_auto(&load(&fault));
    assert!(matches!(run.report.outcome, Outcome::Error { .. }));
    let exists = fault.replace("all t: Item", "exists t: Item");
    let run = compare_auto(&load(&exists));
    assert!(!run.detail.contains("orbit,"), "{}", run.detail);
    assert!(matches!(run.report.outcome, Outcome::Error { .. }));
}

#[test]
fn competing_failures_report_the_earlier_parent() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let model = HISTORIES.replace(
        "all t: Item",
        "(self.hist.len() < 8 || self.hist[0] == self.hist[1]) && all t: Item",
    );
    for (guard, is_dead) in [
        ("self.hist[0] != self.hist[1]", true),
        ("self.hist[0] == self.hist[1] || self.hist[1] != self.hist[2]", false),
    ] {
        let src = model.replace(
            "        any {",
            &format!("        require self.hist.len() < 7 || {guard};\n        any {{"),
        );
        let r = compare_auto(&load(&src));
        assert!(r.detail.contains("orbit,") && r.detail.contains("confirmed"), "{}", r.detail);
        assert_eq!(matches!(r.report.outcome, Outcome::Deadlock { .. }), is_dead);
        assert_eq!(matches!(r.report.outcome, Outcome::InvariantViolated { .. }), !is_dead);
    }
    let many = HISTORIES
        .replace("State { hist: []", "any c: Item { State { hist: [c]")
        .replace("count: {k -> 0 for k: Item} }", "count: {k -> 0 for k: Item} } }");
    let run = compare_auto(&load(&many));
    assert!(!run.detail.contains("orbit,"), "{}", run.detail);
    assert_eq!(run.report.outcome, Outcome::Ok);
}

#[test]
fn successful_invariants_depend_on_every_slot_of_each_read_field() {
    if Backend::default() == Backend::Vm {
        return;
    }
    // A shared prefix of 300 parents repeatedly presents the same map
    // with different ids. Only the second changed slot breaks the check.
    let source = r#"
type Worker;
struct State { phase:String, id:Int, values:Map<Worker,Int>, }
impl State {
    action init()->State {
        State { phase:"init", id:0, values:{w -> 0 for w:Worker} }
    }
    action next(self)->State {
        any {
            { require self.phase=="init";
              any i in 1..=300 { Self { ..self, phase:"run", id:i } } },
            { require self.phase=="run";
              any w:Worker {
                  require self.values[w]<2;
                  Self {..self, values:self.values.update(w,self.values[w]+1)}
              } },
        }
    }
    fn valid(self)->Bool {
        all x:Worker { all y:Worker {
            x==y || self.values[x]+self.values[y]<4
        } }
    }
    fn safe(self)->Bool { self.valid() }
}
model m {
    type Worker={a,b,c};
    init=State::init; next=State::next;
    invariants=[State::safe]; symmetry=[Worker];
}
"#;
    let run = compare_auto(&load(source));
    assert!(run.detail.contains("block,") && run.detail.contains("confirmed"), "{}", run.detail);
    assert!(matches!(run.report.outcome, Outcome::InvariantViolated { .. }));
    let clean = compare_auto(&load(&source.replace("<4", "<5")));
    assert!(matches!(clean.report.outcome, Outcome::Deadlock { .. }));
    assert_eq!(clean.report.distinct, 3001);
}

#[test]
fn a_read_bit_shared_by_several_fields_keeps_the_last_field() {
    if Backend::default() == Backend::Vm {
        return;
    }
    // Keep padding at full width so the compact queue is selected.
    // Both pad62 and n use bit 63. More inputs than cache slots force
    // collisions before a late failing n.
    let fields: String = (0..63).map(|i| format!("pad{i}:Int,")).collect();
    let values: String = (0..63).map(|i| format!("pad{i}:0,")).collect();
    let source = BLOCKS
        .replace("phase:String,", &format!("phase:String,{fields}"))
        .replace("State { phase:\"", &format!("State {{ {values} phase:\""))
        .replace("100000", "4017")
        .replace("0..=79", "0..=19")
        .replace("self.n * 80", "self.n * 20");
    let run = compare_auto(&load(&source));
    assert!(run.detail.contains("confirmed"), "{}", run.detail);
    assert!(matches!(run.report.outcome, Outcome::InvariantViolated { .. }));
}

#[test]
fn partial_maps_keep_concrete_failures_when_dictionary_order_differs() {
    if Backend::default() == Backend::Vm {
        return;
    }
    // Every worker can receive 10 before 1 is interned. Empty slots and
    // the selected concrete worker must survive canonicalization.
    let source = r#"
type Worker;
struct State { id:Int, values:Map<Worker,Int> }
impl State {
    action init()->State { State { id:0, values:{} } }
    action next(self)->State {
        if self.id==0 {
            any i in 1..=300 { Self { ..self, id:i } }
        } else {
            any w:Worker {
                require !self.values.contains_key(w);
                let v = if self.values.len()==0 { 10 } else { 1 };
                Self { ..self, values:self.values.update(w,v) }
            }
        }
    }
    fn valid(self)->Bool { self.values.len()<3 }
}
model m {
    type Worker={a,b,c};
    init=State::init; next=State::next;
    invariants=[State::valid]; symmetry=[Worker];
}
"#;
    let run = compare_auto(&load(source));
    assert!(run.detail.contains("block,") && run.detail.contains("confirmed"), "{}", run.detail);
    assert!(matches!(run.report.outcome, Outcome::InvariantViolated { .. }));
    let error = source.replace("self.values.len()<3", "10 / (3-self.values.len()) > 0");
    let run = compare_auto(&load(&error));
    assert!(matches!(run.report.outcome, Outcome::Error { .. }), "{}", run.detail);
}

#[test]
fn quantified_conjuncts_preserve_the_first_failure_and_demanded_errors() {
    if Backend::default() == Backend::Vm {
        return;
    }
    let source = r#"
type Worker;
struct State { id:Int, values:Map<Worker,Int> }
impl State {
    action init()->State { State { id:0, values:{} } }
    action next(self)->State {
        if self.id==0 {
            any i in 1..=300 { Self { ..self, id:i } }
        } else {
            any w:Worker {
                require !self.values.contains_key(w);
                let v = if self.values.len()==0 { 10 } else { 1 };
                Self { ..self, values:self.values.update(w,v) }
            }
        }
    }
    fn valid(self)->Bool { (all w in self.values.keys() { self.values[w] > 0 })
        && self.values.len()<3
        && 10 / (3-self.values.len()) > 0 }
}
model m {
    type Worker={a,b,c};
    init=State::init; next=State::next;
    invariants=[State::valid]; symmetry=[Worker];
}
"#;
    let fail = compare_auto(&load(source));
    assert!(fail.detail.contains("block,"), "{}", fail.detail);
    assert!(matches!(fail.report.outcome, Outcome::InvariantViolated { .. }));
    let demanded = source.replace("self.values.len()<3", "self.values.len()<=3");
    let error = compare_auto(&load(&demanded));
    assert!(matches!(error.report.outcome, Outcome::Error { .. }));

    // Change only id after the prefix. The quantified clause still holds
    // on the same map, but the next clause must inspect the new id.
    let disjoint = source
        .replace("Self { ..self, values:self.values.update(w,v) }", "Self { ..self, id:self.id+1 }")
        .replace("self.values.len()<3", "self.id<=300");
    let later = compare_auto(&load(&disjoint));
    assert!(later.detail.contains("block,"), "{}", later.detail);
    assert!(matches!(later.report.outcome, Outcome::InvariantViolated { .. }));

    let initial = disjoint.replace("self.id<=300", "self.id>0");
    let wide = initial.replace("self.id>0", &format!("{}self.id>0", "self.id>=0 && ".repeat(16)));
    for src in [initial, wide] {
        let run = compare_auto(&load(&src));
        assert!(matches!(run.report.outcome, Outcome::InvariantViolated { .. }));
    }
}
