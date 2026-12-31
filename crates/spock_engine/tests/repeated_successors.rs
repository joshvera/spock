//! Compare the duplicate shortcut with the regular lookup path. A large
//! unexhausted budget selects the latter without changing the expected answer.
use spock_engine::{Backend, Options, Outcome, Report, check_on};

fn compare(body: &str, extra: &str) -> Report {
    let source = format!(
        r#"
struct State {{ x: Int, flag: Bool }}
impl State {{
    action init() -> State {{
        any i in 0..4096 {{
            State {{ x: 2 * i, flag: false }},
            State {{ x: 2 * i, flag: true }}
        }}
    }}
    action next(self) -> State {{ {body} }}
    fn ok(self) -> Bool {{ self.x != 11 }}
    fn rising(self, next: State) -> Bool {{ next.x >= self.x }}
}}
model run {{
    init = State::init;
    next = State::next;
    {extra}
}}"#
    );
    compare_source(&source)
}

fn compare_source(source: &str) -> Report {
    let p = spock_types::load("repeat.spock", source, None)
        .unwrap_or_else(|e| panic!("{}", e.render("repeat.spock", source)));
    let options = Options { workers: 1, max_generated: Some(2_000_000), ..Options::exact() };
    let reference = check_on(&p, &options, Backend::Vm);
    for backend in [Backend::Vm, Backend::MachineCode] {
        for workers in [1, 4] {
            let result = check_on(&p, &Options { workers, ..Options::exact() }, backend);
            assert_eq!(result.outcome, reference.outcome);
            assert_eq!(result.distinct, reference.distinct);
            assert_eq!(result.generated, reference.generated);
            assert_eq!(result.depth, reference.depth);
            assert_eq!(result.distinct_by_depth, reference.distinct_by_depth);
            assert_eq!(result.unchecked, reference.unchecked);
        }
    }
    reference
}

#[test]
fn repeated_values_across_workers_and_batches_keep_all_counts() {
    let report = compare(
        r#"any i in 0..17 {
            Self { ..self, x: self.x - self.x % 2 + 1 }
        }"#,
        "",
    );
    // Every odd state, including the last one beyond the frontier's sampled
    // maximum, is reached exactly once and emits 17 self loops.
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.distinct_by_depth, [8192, 16384]);
    assert_eq!(report.generated, 8192 + 16384 * 17);
}

#[test]
fn first_violation_and_trace_survive_repeated_candidates() {
    let report = compare(
        r#"any { self, self, Self { ..self, x: self.x + 1 }, Self { ..self, x: self.x + 1 } }"#,
        "invariants = [State::ok];",
    );
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
    assert_eq!(report.depth, 2);
}

#[test]
fn later_step_to_the_same_target_still_checks_its_source() {
    let report = compare(r#"Self { ..self, x: 4 }"#, "step_properties = [State::rising];");
    assert!(matches!(report.outcome, Outcome::PropertyViolated { .. }));
}

#[test]
fn successor_error_after_duplicates_is_not_lost() {
    let report = compare(r#"any { self, self, Self { ..self, x: 1 / (10 - self.x) } }"#, "");
    assert!(matches!(report.outcome, Outcome::Error { .. }));
}

// The empty and nonempty sets have different tags, so their raw ranges
// cannot fit a bitmap. The complete state still packs into one word.
fn packed(body: &str, extra: &str) -> Report {
    compare_source(&format!(
        r#"
type V = | A | B | C | D;
struct State {{ a: Set<V>, b: Set<V>, c: Set<V>, ready: Bool }}
impl State {{
    action init() -> State {{
        any a in {{A, B, C, D}}.subsets(),
            b in {{A, B, C, D}}.subsets(),
            c in {{A, B, C, D}}.subsets() {{
            State {{ a, b, c, ready: false }}
        }}
    }}
    action next(self) -> State {{ {body} }}
    fn ok(self) -> Bool {{ !self.ready }}
}}
model run {{
    init = State::init;
    next = State::next;
    {extra}
}}"#
    ))
}

#[test]
fn adjacent_packed_duplicates_cross_flushes_without_losing_counts() {
    let r = packed("any i in 0..17 { Self { ..self, ready: true } }", "");
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct_by_depth, [4096, 8192]);
    assert_eq!(r.generated, 4096 + 8192 * 17);
}

#[test]
fn adjacent_packed_duplicates_preserve_error_order_and_witness() {
    let body = "any i in 0..19 {
        require i != 18 || 1 / (18 - i) == 1;
        Self { ..self, ready: i == 17 }
    }";
    let r = packed(body, "invariants = [State::ok];");
    assert!(matches!(r.outcome, Outcome::InvariantViolated { .. }));
    assert_eq!(r.generated, 4096 + 18);
    let r = packed(body, "");
    assert!(matches!(r.outcome, Outcome::Error { .. }));
}
