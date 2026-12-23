mod common;

use common::{check_both, load};
use spock_engine::{Options, Outcome, check, seqfilter};

fn seq_filter_spec(
    values: &str,
    max_len: i64,
    min_len: i64,
    op: &str,
    decline: bool,
    extra_inv: &str,
) -> String {
    let filter_guard = if decline {
        format!("(all i in 1..=ss.len(), j in 1..=ss.len() {{ i < j ==> ss[i - 1] {op} ss[j - 1] }}) && true")
    } else {
        format!("all i in 1..=ss.len(), j in 1..=ss.len() {{ i < j ==> ss[i - 1] {op} ss[j - 1] }}")
    };
    format!(
        r#"
const MAX_SEQ_LEN: Int;
const VALUES: Set<Int>;

fn _seqs_upto_0(elems: Set<Int>, k: Int) -> Set<Seq<Int>> {{
    if k <= 0 {{
        {{[]}}
    }} else {{
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {{s.push(x) for s in prev, x in elems}}
    }}
}}

fn limited_seq(s: Set<Int>) -> Set<Seq<Int>> {{
    {{_s for _s in _seqs_upto_0(s, MAX_SEQ_LEN) if _s.len() >= {min_len}}}
}}

fn filtered_seqs() -> Set<Seq<Int>> {{
    {{ ss for ss in limited_seq(VALUES) if {filter_guard} }}
}}

struct State {{
    seq: Seq<Int>,
}}

impl State {{
    action init() -> State {{
        let seq: Seq<Int> = one_of(filtered_seqs());
        State {{ seq }}
    }}

    action next(self) -> State {{
        self
    }}

    fn inv(self) -> Bool {{
        {extra_inv}
    }}
}}

model m {{
    const MAX_SEQ_LEN = {max_len};
    const VALUES = {values};
    init = State::init;
    next = State::next;
    invariants = [State::inv];
}}
"#
    )
}

#[test]
fn the_prefix_form_is_the_filtered_set() {
    let ops = ["<=", "<", ">=", ">", "==", "!="];
    let sets = ["{}", "{1}", "{1, 2}", "{1, 2, 3}", "{1, 2, 3, 4}"];

    for op in ops {
        for (s_idx, values) in sets.iter().enumerate() {
            // Keep K <= 4 when |S| == 4 (4^4 = 256) and K <= 5 for smaller |S| so tests run fast.
            let max_k = if s_idx == 4 { 4 } else { 5 };
            for k in -1..=max_k {
                for l in 0..=2 {
                    let matched_src = seq_filter_spec(values, k, l, op, false, "true");
                    let declined_src = seq_filter_spec(values, k, l, op, true, "true");

                    let matched_prog = load(&matched_src, "m");
                    let declined_prog = load(&declined_src, "m");

                    let rewritten = seqfilter::rewrite(&matched_prog).unwrap_or_else(|| {
                        panic!("expected rewrite for op={op}, values={values}, k={k}, l={l}")
                    });
                    assert_eq!(rewritten.validate(), Ok(()));
                    assert!(
                        seqfilter::rewrite(&declined_prog).is_none(),
                        "expected declined form not to rewrite"
                    );

                    // Check both with 1 and 4 workers and compare exact distinct/generated counts.
                    let r_fast = check_both(&matched_prog);
                    let r_ref = check_both(&declined_prog);
                    assert_eq!(
                        (r_fast.distinct, r_fast.generated, r_fast.depth, r_fast.outcome),
                        (r_ref.distinct, r_ref.generated, r_ref.depth, r_ref.outcome),
                        "mismatch for op={op}, values={values}, k={k}, l={l}"
                    );
                }
            }
        }
    }

    // Explicit negative-control checks:
    // (a) `!=` is non-transitive: [1, 2, 1] must be excluded (only [], [1], [2], [1,2], [2,1] = 5).
    let ne_prog = load(&seq_filter_spec("{1, 2}", 3, 0, "!=", false, "true"), "m");
    assert!(seqfilter::rewrite(&ne_prog).is_some());
    let ne_report = check_both(&ne_prog);
    assert_eq!(ne_report.outcome, Outcome::Ok);
    assert_eq!(ne_report.distinct, 5, "!= must exclude [1, 2, 1]");

    // (b) L must be applied at the end, not to `prev`: with S={1,2}, K=3, L=2, `<=` has
    // [1,1], [1,2], [2,2], [1,1,1], [1,1,2], [1,2,2], [2,2,2] = 7 sequences (non-empty).
    let l2_prog = load(&seq_filter_spec("{1, 2}", 3, 2, "<=", false, "true"), "m");
    assert!(seqfilter::rewrite(&l2_prog).is_some());
    let l2_report = check_both(&l2_prog);
    assert_eq!(l2_report.outcome, Outcome::Ok);
    assert_eq!(l2_report.distinct, 7, "L=2 must be applied after prefix growth");

    // (c) L > K yields 0 initial states (matching original).
    let empty_prog = load(&seq_filter_spec("{1, 2}", 1, 2, "<=", false, "true"), "m");
    assert!(seqfilter::rewrite(&empty_prog).is_some());
    let empty_report = check_both(&empty_prog);
    assert_eq!(empty_report.outcome, Outcome::Ok);
    assert_eq!(empty_report.distinct, 0);
}

#[test]
fn a_filter_that_isnt_prefix_closed_is_left_alone() {
    let base = |filter: &str| {
        format!(
            r#"
const MAX_SEQ_LEN: Int;
const VALUES: Set<Int>;

fn _seqs_upto_0(elems: Set<Int>, k: Int) -> Set<Seq<Int>> {{
    if k <= 0 {{
        {{[]}}
    }} else {{
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {{s.push(x) for s in prev, x in elems}}
    }}
}}

struct State {{ seq: Seq<Int> }}

impl State {{
    action init() -> State {{
        let seq: Seq<Int> = one_of({{ ss for ss in _seqs_upto_0(VALUES, MAX_SEQ_LEN) if {filter} }});
        State {{ seq }}
    }}
    action next(self) -> State {{ self }}
}}

model m {{
    const MAX_SEQ_LEN = 3;
    const VALUES = {{1, 2}};
    init = State::init;
    next = State::next;
}}
"#
        )
    };

    let cases = [
        // exists instead of all
        "exists i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> ss[i - 1] <= ss[j - 1] }",
        // arithmetic sum instead of pure comparison
        "all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> ss[i - 1] + ss[j - 1] <= 3 }",
        // predicate on len()
        "ss.len() == 2",
        // non-matching index form
        "all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> ss[0] <= ss[j - 1] }",
        // non-strict index order i <= j
        "all i in 1..=ss.len(), j in 1..=ss.len() { i <= j ==> ss[i - 1] <= ss[j - 1] }",
        // same index on both sides
        "all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> ss[i - 1] <= ss[i - 1] }",
    ];

    for filter in cases {
        let prog = load(&base(filter), "m");
        assert!(
            seqfilter::rewrite(&prog).is_none(),
            "expected filter to be declined: {filter}"
        );
    }

    // Outer local in S or K must be declined.
    let outer_local_src = r#"
fn _seqs_upto_0(elems: Set<Int>, k: Int) -> Set<Seq<Int>> {
    if k <= 0 { {[]} } else {
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {s.push(x) for s in prev, x in elems}
    }
}
struct State { seq: Seq<Int> }
impl State {
    action init() -> State {
        let k = one_of({1, 2});
        let seq = one_of({
            ss for ss in _seqs_upto_0({1, 2}, k)
            if all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> ss[i - 1] <= ss[j - 1] }
        });
        State { seq }
    }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; }
"#;
    let outer_local = load(outer_local_src, "m");
    assert!(seqfilter::rewrite(&outer_local).is_none(), "outer local in K must be declined");

    // Non-integer element type (Bool) with == must be declined.
    let bool_src = r#"
fn _seqs_upto_0(elems: Set<Bool>, k: Int) -> Set<Seq<Bool>> {
    if k <= 0 { {[]} } else {
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {s.push(x) for s in prev, x in elems}
    }
}
struct State { seq: Seq<Bool> }
impl State {
    action init() -> State {
        let seq = one_of({
            ss for ss in _seqs_upto_0({false, true}, 2)
            if all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> ss[i - 1] == ss[j - 1] }
        });
        State { seq }
    }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; }
"#;
    let bool_prog = load(bool_src, "m");
    assert!(seqfilter::rewrite(&bool_prog).is_none(), "non-integer elements must be declined");
}

#[test]
fn a_set_past_the_limit_is_still_an_error() {
    // 1 + 5000 + 25_000_000 = 25_005_001 > MAX_ELEMENTS (16_777_216).
    let comp_over = load(&seq_filter_spec("1..=5000", 2, 1, "<=", false, "true"), "m");
    assert!(
        seqfilter::rewrite(&comp_over).is_none(),
        "rewrite must decline when sum |S|^k exceeds MAX_ELEMENTS"
    );

    // 5^11 > MAX_ELEMENTS, 2^25 - 1 > MAX_ELEMENTS, and 2^100 saturates without overflow.
    let five_11 = load(&seq_filter_spec("{1, 2, 3, 4, 5}", 11, 1, "<=", false, "true"), "m");
    assert!(seqfilter::rewrite(&five_11).is_none());

    let two_24 = load(&seq_filter_spec("{1, 2}", 24, 1, "<=", false, "true"), "m");
    assert!(seqfilter::rewrite(&two_24).is_none());

    let overflow_k = load(&seq_filter_spec("{1, 2}", 100, 1, "<=", false, "true"), "m");
    assert!(seqfilter::rewrite(&overflow_k).is_none());

    // |S| > MAX_ELEMENTS also declines and preserves the runtime limit error quickly in debug & release.
    let range_over = load(&seq_filter_spec("1..=16777217", 2, 1, "<=", false, "true"), "m");
    assert!(seqfilter::rewrite(&range_over).is_none());
    let report = check(&range_over, &Options { workers: 1, progress: false, ..Options::default() });
    assert!(
        matches!(report.outcome, Outcome::Error { .. }),
        "expected limit error, got {:?}",
        report.outcome
    );

    // Full 25M-element comprehension limit check (runs fast in release; slow in debug builds).
    if !cfg!(debug_assertions) {
        let report =
            check(&comp_over, &Options { workers: 1, progress: false, ..Options::default() });
        assert!(
            matches!(report.outcome, Outcome::Error { .. }),
            "expected comprehension limit error, got {:?}",
            report.outcome
        );
    }
}

#[test]
fn the_first_initial_violation_is_the_same_with_1_and_4_workers() {
    // Violate on a specific sorted sequence [1, 2, 3] so init order & split positions are tested.
    let inv = "!(self.seq.len() == 3 && self.seq[0] == 1 && self.seq[1] == 2 && self.seq[2] == 3)";
    let matched_prog = load(&seq_filter_spec("{1, 2, 3, 4}", 4, 1, "<=", false, inv), "m");
    let declined_prog = load(&seq_filter_spec("{1, 2, 3, 4}", 4, 1, "<=", true, inv), "m");

    assert!(seqfilter::rewrite(&matched_prog).is_some());
    assert!(seqfilter::rewrite(&declined_prog).is_none());

    let r_fast_1 = check(&matched_prog, &Options { workers: 1, progress: false, ..Options::default() });
    let r_fast_4 = check(&matched_prog, &Options { workers: 4, progress: false, ..Options::default() });
    let r_ref_1 = check(&declined_prog, &Options { workers: 1, progress: false, ..Options::default() });
    let r_ref_4 = check(&declined_prog, &Options { workers: 4, progress: false, ..Options::default() });

    assert!(matches!(r_fast_1.outcome, Outcome::InvariantViolated { .. }));
    assert_eq!(r_fast_1.outcome, r_ref_1.outcome);
    assert_eq!(r_fast_4.outcome, r_ref_4.outcome);
    assert_eq!(r_fast_1.outcome, r_fast_4.outcome);
    assert_eq!(r_fast_1.distinct, r_ref_1.distinct);
    assert_eq!(r_fast_4.distinct, r_ref_4.distinct);
}

const MC_BINARY_SEARCH_SOURCE: &str = r#"
const MAX_SEQ_LEN: Int;
const VALUES: Set<Int>;

type Pc =
    | A
    | Done

fn val_assump() -> Bool {
    true
}

fn assumption_2() -> Bool {
    MAX_SEQ_LEN >= 0
}

fn sorted_seqs() -> Set<Seq<Int>> {
    {
        ss for ss in limited_seq(VALUES) if all i in 1..=ss.len(),
        j in 1..=ss.len() {
            i < j ==> ss[i - 1] <= ss[j - 1]
        }
    }
}

fn limited_seq(s: Set<Int>) -> Set<Seq<Int>> {
    {_s for _s in _seqs_upto_0(s, MAX_SEQ_LEN) if _s.len() >= 1}
}

struct State {
    seq: Seq<Int>,
    val: Int,
    low: Int,
    high: Int,
    result: Int,
    pc: Pc,
}

impl State {
    action init() -> State {
        let seq: Seq<Int> = one_of(sorted_seqs());
        let val: Int = one_of(VALUES);
        State { seq, val, low: 1, high: seq.len(), result: 0, pc: A }
    }

    action a(self) -> State {
        require self.pc == A;
        if self.low <= self.high && self.result == 0 {
            let mid = (self.low + self.high) / 2;
            let mval = self.seq[mid - 1];
            if mval == self.val {
                Self { ..self, result: mid, pc: A }
            } else {
                if self.val < mval {
                    Self { ..self, high: mid - 1, pc: A }
                } else {
                    Self { ..self, low: mid + 1, pc: A }
                }
            }
        } else {
            Self { ..self, pc: Done }
        }
    }

    action terminating(self) -> State {
        require self.pc == Done;
        self
    }

    action next(self) -> State {
        any { self.a(), self.terminating() }
    }

    fn termination() -> Temporal {
        eventually(fn(st: State) { st.pc == Done })
    }

    fn result_correct(self) -> Bool {
        self.pc == Done
        ==> (
            if exists i in 1..=self.seq.len() {
                self.seq[i - 1] == self.val
            } {
                self.seq[self.result - 1] == self.val
            } else {
                self.result == 0
            }
        )
    }

    fn type_ok(self) -> Bool {
        (1 <= self.seq.len() && self.seq.len() <= 8)
        && all _t1 in self.seq.elements() {
            (1 <= _t1 && _t1 <= 5)
        }
        && (
            all i in 1..=self.seq.len(),
            j in 1..=self.seq.len() {
                i < j ==> self.seq[i - 1] <= self.seq[j - 1]
            }
        )
        && (1 <= self.val && self.val <= 5)
        && 1 <= self.low
        && self.low <= self.seq.len() + 1
        && 0 <= self.high
        && self.high <= self.seq.len()
        && 0 <= self.result
        && self.result <= self.seq.len()
    }

    fn inv(self) -> Bool {
        self.type_ok()
        && (self.result != 0 ==> self.seq.len() > 0 && self.seq[self.result - 1] == self.val)
        && (
            self.pc == A
            ==> (
                if exists i in 1..=self.seq.len() {
                    self.seq[i - 1] == self.val
                } {
                    exists i in self.low..=self.high {
                        self.seq[i - 1] == self.val
                    }
                } else {
                    self.result == 0
                }
            )
        )
        && (
            self.pc == Done
            ==> self.result != 0
            || all i in 1..=self.seq.len() {
                self.seq[i - 1] != self.val
            }
        )
    }
}

fn _seqs_upto_0(elems: Set<Int>, k: Int) -> Set<Seq<Int>> {
    if k <= 0 {
        {[]}
    } else {
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {s.push(x) for s in prev, x in elems}
    }
}

model binary_search {
    const MAX_SEQ_LEN = 8;
    const VALUES = {1, 2, 3, 4, 5};
    init = State::init;
    next = State::next;
    assumptions = [val_assump, assumption_2];
    invariants = [State::result_correct, State::type_ok, State::inv];
    fairness = [weakly_fair(State::next)];
    properties = [State::termination];
}
"#;

#[test]
fn matcher_accepts_migrated_mc_binary_search_and_preserves_counts() {
    let prog = load(MC_BINARY_SEARCH_SOURCE, "binary_search");
    let rewritten = seqfilter::rewrite(&prog)
        .expect("seqfilter::rewrite must accept the real migrated MCBinarySearch");
    assert_eq!(rewritten.validate(), Ok(()));
    assert_eq!(rewritten.fns.len(), prog.fns.len() + 1);
    // Existing FnIds and spans must not move.
    for (orig, after) in prog.fns.iter().zip(rewritten.fns.iter()) {
        assert_eq!(orig.name, after.name);
        assert_eq!(orig.span, after.span);
    }

    let report = check_both(&prog);
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.distinct, 27_953);
    assert_eq!(report.generated, 34_383);
}

#[test]
fn off_by_one_binary_search_violation_and_trace_match_unrewritten() {
    // Negative control (c): introduce an off-by-one bug (`high: mid` instead of `high: mid - 1`
    // or `low: mid` instead of `low: mid + 1`) on a smaller bound so the unrewritten reference
    // runs fast, and verify the exact violation and trace match.
    let buggy = MC_BINARY_SEARCH_SOURCE
        .replace("const MAX_SEQ_LEN = 8;", "const MAX_SEQ_LEN = 4;")
        .replace("const VALUES = {1, 2, 3, 4, 5};", "const VALUES = {1, 2, 3};")
        .replace("high: mid - 1,", "high: mid - 2,");
    let buggy_declined = buggy.replace(
        "i < j ==> ss[i - 1] <= ss[j - 1]",
        "i < j ==> ss[i - 1] <= ss[j - 1] && true",
    );

    let p_fast = load(&buggy, "binary_search");
    let p_ref = load(&buggy_declined, "binary_search");
    assert!(seqfilter::rewrite(&p_fast).is_some());
    assert!(seqfilter::rewrite(&p_ref).is_none());

    let r_fast = check_both(&p_fast);
    let r_ref = check_both(&p_ref);
    assert!(matches!(r_fast.outcome, Outcome::InvariantViolated { .. }));
    assert_eq!(r_fast.outcome, r_ref.outcome);
    assert_eq!(r_fast.distinct, r_ref.distinct);
    assert_eq!(r_fast.generated, r_ref.generated);
    assert_eq!(r_fast.depth, r_ref.depth);
}

#[test]
fn unused_wrapper_argument_error_is_preserved() {
    let make_src = |arg: &str| {
        format!(
            r#"
fn _seqs_upto_0(elems: Set<Int>, k: Int) -> Set<Seq<Int>> {{
    if k <= 0 {{
        {{[]}}
    }} else {{
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {{s.push(x) for s in prev, x in elems}}
    }}
}}

fn gen(_unused: Int) -> Set<Seq<Int>> {{
    _seqs_upto_0({{1, 2}}, 2)
}}

struct State {{ seq: Seq<Int> }}

impl State {{
    action init() -> State {{
        let seq = one_of({{
            ss for ss in gen({arg})
            if all i in 1..=ss.len(), j in 1..=ss.len() {{ i < j ==> ss[i - 1] <= ss[j - 1] }}
        }});
        State {{ seq }}
    }}
    action next(self) -> State {{ self }}
}}

model m {{
    init = State::init;
    next = State::next;
}}
"#
        )
    };

    // Fallible unused argument `1 / 0` must not be dropped; division-by-zero must occur on both
    // JIT and VM backends.
    let div0_prog = load(&make_src("1 / 0"), "m");
    assert!(
        seqfilter::rewrite(&div0_prog).is_none(),
        "wrapper with potentially failing unused argument must be declined"
    );
    let report = check_both(&div0_prog);
    assert!(
        matches!(report.outcome, Outcome::Error { ref message, .. } if message.contains("division by zero")),
        "expected division by zero error, got {:?}",
        report.outcome
    );

    // Provably infallible unused argument still rewrites and preserves exact counts.
    let ok_prog = load(&make_src("42"), "m");
    assert!(seqfilter::rewrite(&ok_prog).is_some());
    let ok_report = check_both(&ok_prog);
    assert_eq!(ok_report.outcome, Outcome::Ok);
    assert_eq!(ok_report.distinct, 6);

    // Parameter referenced only in an untaken branch (`if true { 2 } else { n }`) must still
    // preserve eager call-site division by zero on both JIT and VM backends.
    let untaken_branch_src = r#"
fn _seqs_upto_0(elems: Set<Int>, k: Int) -> Set<Seq<Int>> {
    if k <= 0 {
        {[]}
    } else {
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {s.push(x) for s in prev, x in elems}
    }
}

fn gen(n: Int) -> Set<Seq<Int>> {
    _seqs_upto_0({1, 2}, if true { 2 } else { n })
}

struct State { seq: Seq<Int> }

impl State {
    action init() -> State {
        let seq = one_of({
            ss for ss in gen(1 / 0)
            if all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> ss[i - 1] <= ss[j - 1] }
        });
        State { seq }
    }
    action next(self) -> State { self }
}

model m {
    init = State::init;
    next = State::next;
}
"#;
    let untaken_prog = load(untaken_branch_src, "m");
    assert!(
        seqfilter::rewrite(&untaken_prog).is_none(),
        "wrapper with potentially failing arg in untaken branch must be declined"
    );
    let untaken_report = check_both(&untaken_prog);
    assert!(
        matches!(untaken_report.outcome, Outcome::Error { ref message, .. } if message.contains("division by zero")),
        "expected division by zero error, got {:?}",
        untaken_report.outcome
    );
}

#[test]
fn chained_repeated_parameter_wrappers_decline_within_budget() {
    // 8 levels of 16x parameter duplication would expand to 16^8 = 4.3B AST nodes if unbounded.
    let sum16 = vec!["x"; 16].join(" + ");
    let mut fns = String::new();
    for i in 0..8 {
        fns.push_str(&format!(
            "fn g{i}(x: Int) -> Set<Seq<Int>> {{ g{}({sum16}) }}\n",
            i + 1
        ));
    }
    let src = format!(
        r#"
fn _seqs_upto_0(elems: Set<Int>, k: Int) -> Set<Seq<Int>> {{
    if k <= 0 {{
        {{[]}}
    }} else {{
        let prev = _seqs_upto_0(elems, k - 1);
        prev | {{s.push(x) for s in prev, x in elems}}
    }}
}}

{fns}
fn g8(x: Int) -> Set<Seq<Int>> {{
    _seqs_upto_0({{1, 2}}, x)
}}

struct State {{ seq: Seq<Int> }}

impl State {{
    action init() -> State {{
        let seq = one_of({{
            ss for ss in g0(0)
            if all i in 1..=ss.len(), j in 1..=ss.len() {{ i < j ==> ss[i - 1] <= ss[j - 1] }}
        }});
        State {{ seq }}
    }}
    action next(self) -> State {{ self }}
}}

model m {{
    init = State::init;
    next = State::next;
}}
"#
    );

    let prog = load(&src, "m");
    assert!(
        seqfilter::rewrite(&prog).is_none(),
        "exponentially expanding wrapper chain must cleanly decline on node budget"
    );
    let report = check_both(&prog);
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.distinct, 1);
}
