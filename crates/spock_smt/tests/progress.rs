//! Live progress of `prove_with_progress` and `triage_failure_ctis_with_progress`, recorded by
//! in-memory observers over real solver runs: the event stream's invariants hold on the EPR
//! fast path, solver proofs, cache hits, counterexamples, unknowns and early exits, and the
//! report is the one the silent entry points return.

use std::{collections::BTreeMap, sync::Mutex, time::Duration};

use spock_ir::Program;
use spock_smt::{
    CtiReachability, ObligationKind, ObligationOutcome, ObligationPlan, ProofSource, ProveEvent,
    ProveOptions, ProveOutcome, ProvePhase, ProveReport, TriageEvent, TriageOptions, TriageVerdict,
    prove, prove_with_progress, triage_failure_ctis, triage_failure_ctis_with_progress,
};

fn load_inline(source: &str, model: &str) -> Program {
    spock_types::load_all("test.spock", source, Some(model)).expect("valid spec")
}

fn load_inline_abstract(source: &str, model: &str) -> Program {
    spock_types::load_abstract("test.spock", source, Some(model)).expect("valid abstract spec")
}

/// Runs `prove_with_progress` with an observer that records every event in order.
fn prove_recorded(program: &Program, options: &ProveOptions) -> (ProveReport, Vec<ProveEvent>) {
    let events = Mutex::new(Vec::new());
    let report = prove_with_progress(program, options, &|event| {
        events.lock().expect("recorder lock").push(event);
    });
    (report, events.into_inner().expect("recorder lock"))
}

/// The report without its wall-clock time, for comparing runs.
fn timeless(mut report: ProveReport) -> ProveReport {
    report.elapsed = Duration::ZERO;
    report
}

/// What one obligation's events said, keyed by its id.
#[derive(Debug, Default)]
struct ObligationTrace {
    kind: Option<ObligationKind>,
    label: Option<String>,
    decoded_cti: bool,
    outcome: Option<ObligationOutcome>,
}

/// What a whole stream said, after checking the invariants every stream must satisfy.
#[derive(Debug)]
struct Stream {
    phases: Vec<ProvePhase>,
    epr_proved: Option<usize>,
    plan: Option<ObligationPlan>,
    obligations: BTreeMap<usize, ObligationTrace>,
}

impl Stream {
    fn outcomes(&self) -> impl Iterator<Item = &ObligationOutcome> {
        self.obligations.values().filter_map(|o| o.outcome.as_ref())
    }

    fn count(&self, matches: impl Fn(&ObligationOutcome) -> bool) -> usize {
        self.outcomes().filter(|o| matches(o)).count()
    }
}

/// Checks the ordering and counting invariants of one run's events.
fn check_stream(events: &[ProveEvent]) -> Stream {
    let mut stream =
        Stream { phases: Vec::new(), epr_proved: None, plan: None, obligations: BTreeMap::new() };
    let mut finished = 0usize;
    let mut solving_started = false;
    for event in events {
        match event {
            ProveEvent::Phase(phase) => {
                if let Some(last) = stream.phases.last() {
                    assert!(last < phase, "phases out of order or repeated: {events:#?}");
                }
                assert!(stream.epr_proved.is_none(), "phase after EPR proof: {events:#?}");
                solving_started |= *phase == ProvePhase::Solving;
                if *phase == ProvePhase::Solving {
                    assert!(stream.plan.is_some(), "solving before the plan: {events:#?}");
                }
                if *phase == ProvePhase::CacheCommit {
                    let open = stream.obligations.values().filter(|o| o.outcome.is_none()).count();
                    assert_eq!(open, 0, "cache commit with obligations running: {events:#?}");
                }
                stream.phases.push(*phase);
            }
            ProveEvent::EprProved { obligations } => {
                assert_eq!(stream.phases, [ProvePhase::Epr], "{events:#?}");
                assert!(stream.epr_proved.replace(*obligations).is_none(), "{events:#?}");
            }
            ProveEvent::Planned(plan) => {
                assert_eq!(stream.phases.last(), Some(&ProvePhase::Planning), "{events:#?}");
                assert!(stream.plan.replace(*plan).is_none(), "planned twice: {events:#?}");
            }
            ProveEvent::ObligationStarted { id, kind, label } => {
                let plan = stream.plan.expect("an obligation starts after the plan");
                assert!(solving_started, "obligation before solving: {events:#?}");
                assert!(id.index() < plan.queued, "id outside the plan: {events:#?}");
                let trace = stream.obligations.entry(id.index()).or_default();
                assert!(trace.kind.is_none(), "obligation {id:?} started twice: {events:#?}");
                trace.kind = Some(*kind);
                trace.label = Some(label.clone());
            }
            ProveEvent::DecodingCti { id } => {
                let trace = stream.obligations.get_mut(&id.index()).expect("started");
                assert!(trace.outcome.is_none(), "decoding after finish: {events:#?}");
                assert!(!trace.decoded_cti, "decoded twice: {events:#?}");
                trace.decoded_cti = true;
            }
            ProveEvent::ObligationFinished { id, kind, label, outcome, finished: count } => {
                finished += 1;
                assert_eq!(*count, finished, "finished count must rise by one: {events:#?}");
                let trace = stream.obligations.get_mut(&id.index()).expect("started");
                assert_eq!(trace.kind, Some(*kind));
                assert_eq!(trace.label.as_ref(), Some(label));
                assert!(trace.outcome.replace(outcome.clone()).is_none(), "finished twice");
                if trace.decoded_cti {
                    assert_eq!(*outcome, ObligationOutcome::Failed, "{events:#?}");
                }
            }
        }
    }
    stream
}

/// Checks that a stream which ran its whole plan tells the same story as the report.
fn check_against_report(stream: &Stream, report: &ProveReport) {
    let plan = stream.plan.expect("a plan");
    assert_eq!(plan.obligations(), report.obligations, "{stream:#?}\n{report:#?}");
    assert_eq!(stream.obligations.len(), plan.queued, "every queued obligation starts");
    assert!(stream.obligations.values().all(|o| o.outcome.is_some()), "and finishes");
    let proved = stream.count(|o| matches!(o, ObligationOutcome::Proved(_)));
    assert_eq!(plan.statically_proved + proved, report.proved, "{stream:#?}\n{report:#?}");
    assert_eq!(stream.count(|o| *o == ObligationOutcome::Failed), report.failed);
    assert_eq!(stream.count(|o| matches!(o, ObligationOutcome::Unknown { .. })), report.unknown);
    assert_eq!(stream.count(|o| matches!(o, ObligationOutcome::Error { .. })), 0);

    for unknown in &report.unknowns {
        let reported = stream.obligations.values().any(|o| {
            o.label.as_ref() == Some(&unknown.label)
                && o.outcome == Some(ObligationOutcome::Unknown { reason: unknown.reason.clone() })
        });
        assert!(reported, "unknown {unknown:?} missing from {stream:#?}");
    }
    if let ProveOutcome::Failed { failures } = &report.outcome {
        for failure in failures {
            let decoded = failure.cti.pre.is_some() || failure.cti.post.is_some();
            let reported = stream.obligations.values().any(|o| {
                o.label.as_ref() == Some(&failure.label)
                    && o.kind == Some(failure.kind)
                    && o.outcome == Some(ObligationOutcome::Failed)
                    && (o.decoded_cti || !decoded)
            });
            assert!(reported, "failure {} missing from {stream:#?}", failure.label);
        }
    }
}

const COUNTER: &str = r#"
struct State { x: Int, y: Int }
impl State {
    action init() -> State { State { x: 0, y: 0 } }
    action step(self) -> State {
        require self.x < 5;
        Self { x: self.x + 1, y: self.y + 2 }
    }
    fn bounded(self) -> Bool { self.x >= 0 && self.x <= 5 }
    fn doubled(self) -> Bool { self.y == 2 * self.x }
}
model m {
    init = State::init;
    next = State::step;
    deadlock = false;
    invariants = [State::bounded, State::doubled];
}
"#;

const TCOMMIT: &str = r#"
type RM;
type RMState = | Working | Prepared | Committed | Aborted
struct State { rm_state: Map<RM, RMState> }
impl State {
    action init() -> State { State { rm_state: { rm -> Working for rm: RM } } }
    fn can_commit(self) -> Bool {
        all rm: RM { self.rm_state[rm] == Prepared || self.rm_state[rm] == Committed }
    }
    fn not_committed(self) -> Bool { all rm: RM { self.rm_state[rm] != Committed } }
    action prepare(self, rm: RM) -> State {
        require self.rm_state[rm] == Working;
        Self { ..self, rm_state: self.rm_state.update(rm, Prepared) }
    }
    action decide(self, rm: RM) -> State {
        any {
            { require self.rm_state[rm] == Prepared && self.can_commit();
              Self { ..self, rm_state: self.rm_state.update(rm, Committed) } },
            { require self.rm_state[rm] in {Working, Prepared} && ABORT_GUARD;
              Self { ..self, rm_state: self.rm_state.update(rm, Aborted) } },
        }
    }
    action next(self) -> State { any rm: RM { any { self.prepare(rm), self.decide(rm) } } }
    fn consistent(self) -> Bool {
        all r1: RM, r2: RM { !(self.rm_state[r1] == Aborted && self.rm_state[r2] == Committed) }
    }
    fn committed_implies_can_commit(self) -> Bool {
        all r: RM { self.rm_state[r] == Committed ==> self.can_commit() }
    }
}
model unbounded {
    init = State::init;
    next = State::next;
    deadlock = false;
    invariants = [State::consistent];
    inductive = [State::consistent, State::committed_implies_can_commit];
}
"#;

#[test]
fn epr_fast_path_reports_one_in_process_proof_and_no_plan() {
    let program =
        load_inline_abstract(&TCOMMIT.replace("ABORT_GUARD", "self.not_committed()"), "unbounded");
    let options = ProveOptions { no_cache: true, ..ProveOptions::default() };
    let (report, events) = prove_recorded(&program, &options);
    assert_eq!(report.outcome, ProveOutcome::Proved, "{report:#?}");
    assert_eq!(
        events,
        [
            ProveEvent::Phase(ProvePhase::Epr),
            ProveEvent::EprProved { obligations: report.obligations }
        ]
    );
    check_stream(&events);
}

#[test]
fn solver_proofs_then_cache_hits_are_reported_per_obligation() {
    let program = load_inline(COUNTER, "m");
    let cache_dir =
        std::env::temp_dir().join(format!("spock-smt-progress-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache_dir);
    let options = ProveOptions { cache_dir: Some(cache_dir.clone()), ..ProveOptions::default() };

    let (first, first_events) = prove_recorded(&program, &options);
    assert_eq!(first.outcome, ProveOutcome::Proved, "{first:#?}");
    let first_stream = check_stream(&first_events);
    check_against_report(&first_stream, &first);
    assert!(first_stream.plan.is_some_and(|plan| plan.queued > 0), "{first_stream:#?}");
    assert!(
        first_stream.outcomes().all(|o| *o == ObligationOutcome::Proved(ProofSource::Solver)),
        "{first_stream:#?}"
    );
    assert_eq!(
        first_stream.phases,
        [
            ProvePhase::Epr,
            ProvePhase::Encoding,
            ProvePhase::CacheLoad,
            ProvePhase::Planning,
            ProvePhase::Solving,
            ProvePhase::CacheCommit,
        ]
    );

    let (second, second_events) = prove_recorded(&program, &options);
    let second_stream = check_stream(&second_events);
    check_against_report(&second_stream, &second);
    assert_eq!(second_stream.plan, first_stream.plan);
    assert!(
        second_stream.outcomes().all(|o| *o == ObligationOutcome::Proved(ProofSource::Cache)),
        "{second_stream:#?}"
    );
    assert_eq!(timeless(second), timeless(first.clone()));

    // The silent entry point returns the same report.
    assert_eq!(timeless(prove(&program, &options)), timeless(first));
    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn counterexamples_and_unknowns_are_reported_with_their_verdicts() {
    // `wrong` fails with a CTI; `fermat` is nonlinear and comes back unknown.
    let spec = r#"
struct State { x: Int, y: Int, z: Int }
impl State {
    action init() -> State { State { x: 1, y: 1, z: 1 } }
    action next(self) -> State { Self { x: self.x + 1, y: self.y + 2, z: self.z + 1 } }
    fn small(self) -> Bool { self.x <= 20 }
    fn wrong(self) -> Bool { self.x == 1 }
    fn fermat(self) -> Bool {
        self.x * self.x * self.x + self.y * self.y * self.y != self.z * self.z * self.z
            || self.x * self.y * self.z == 0
    }
}
model both { init = State::init; next = State::next; deadlock = false; constraints = [State::small]; invariants = [State::wrong, State::fermat]; }
"#;
    let program = load_inline(spec, "both");
    let options =
        ProveOptions { timeout: Duration::from_secs(1), no_cache: true, ..ProveOptions::default() };
    let (report, events) = prove_recorded(&program, &options);
    assert!(matches!(report.outcome, ProveOutcome::Failed { .. }), "{report:#?}");
    assert!(report.unknown >= 1, "{report:#?}");
    let stream = check_stream(&events);
    check_against_report(&stream, &report);
    assert!(stream.obligations.values().any(|o| o.decoded_cti), "{stream:#?}");
    assert!(!stream.phases.contains(&ProvePhase::CacheLoad), "no cache was asked for");
}

#[test]
fn dump_smt_skips_the_fast_paths_and_still_reports_each_obligation() {
    let program = load_inline(COUNTER, "m");
    let options = ProveOptions { dump_smt: true, ..ProveOptions::default() };
    let (report, events) = prove_recorded(&program, &options);
    assert_eq!(report.outcome, ProveOutcome::Proved, "{report:#?}");
    let stream = check_stream(&events);
    check_against_report(&stream, &report);
    assert_eq!(stream.phases, [ProvePhase::Encoding, ProvePhase::Planning, ProvePhase::Solving]);
    assert!(
        stream.outcomes().all(|o| *o == ObligationOutcome::Proved(ProofSource::Solver)),
        "{stream:#?}"
    );
}

#[test]
fn early_exits_end_before_any_plan() {
    let vacuous = r#"
const N: Int;
fn bad_assume() -> Bool { N > 5 && N < 3 }
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { self }
    fn impossible(self) -> Bool { self.x == 999 }
}
model m {
    const N = 4;
    init = State::init;
    next = State::next;
    assumptions = [bad_assume];
    invariants = [State::impossible];
}
"#;
    let program = load_inline(vacuous, "m");
    let options = ProveOptions { no_cache: true, ..ProveOptions::default() };
    let (report, events) = prove_recorded(&program, &options);
    assert_eq!(report.outcome.exit_code(), 10, "{report:#?}");
    let stream = check_stream(&events);
    assert_eq!(stream.plan, None);
    assert_eq!(stream.phases.last(), Some(&ProvePhase::Vacuity), "{stream:#?}");

    let recursive = r#"
fn fact(n: Int) -> Int { if n <= 0 { 1 } else { n * fact(n - 1) } }
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { self }
    fn ok(self) -> Bool { fact(self.x) >= 1 }
}
model m { init = State::init; next = State::next; deadlock = false; invariants = [State::ok]; }
"#;
    let program = load_inline(recursive, "m");
    let (report, events) = prove_recorded(&program, &options);
    assert!(matches!(report.outcome, ProveOutcome::Error { .. }), "{report:#?}");
    assert_eq!(
        events,
        [ProveEvent::Phase(ProvePhase::Epr), ProveEvent::Phase(ProvePhase::Encoding)]
    );
}

/// Runs `triage_failure_ctis_with_progress` with a recording observer, checks its stream and
/// that the silent entry point agrees.
fn triage_recorded(
    program: &Program,
    report: &ProveReport,
) -> (Vec<Option<CtiReachability>>, Vec<TriageEvent>) {
    let options = TriageOptions::default();
    let events = Mutex::new(Vec::new());
    let results = triage_failure_ctis_with_progress(program, report, &options, &|event| {
        events.lock().expect("recorder lock").push(event);
    });
    let events = events.into_inner().expect("recorder lock");
    assert_eq!(results, triage_failure_ctis(program, report, &options));

    let ProveOutcome::Failed { failures } = &report.outcome else {
        panic!("triage needs failures: {report:#?}");
    };
    assert_eq!(events.first(), Some(&TriageEvent::Planned { failures: failures.len() }));
    let mut current: Option<usize> = None;
    let mut last_depth: Option<usize> = None;
    let mut finished = Vec::new();
    for event in &events[1..] {
        match event {
            TriageEvent::Planned { .. } => panic!("planned twice: {events:#?}"),
            TriageEvent::CtiStarted { failure, kind, label } => {
                assert_eq!(current, None, "{events:#?}");
                assert_eq!(*failure, finished.len(), "failures are triaged in order");
                assert_eq!((kind, label), (&failures[*failure].kind, &failures[*failure].label));
                current = Some(*failure);
                last_depth = None;
            }
            TriageEvent::DepthStarted { failure, depth, max_depth } => {
                assert_eq!(current, Some(*failure), "{events:#?}");
                assert_eq!(*depth, last_depth.map_or(0, |d| d + 1), "depths rise by one");
                assert_eq!(*max_depth, options.max_depth);
                assert!(depth <= max_depth);
                last_depth = Some(*depth);
            }
            TriageEvent::CtiFinished { failure, verdict } => {
                assert_eq!(current.take(), Some(*failure), "{events:#?}");
                assert_eq!(*verdict, expected_verdict(&results[*failure]));
                if let TriageVerdict::Reachable { depth } = verdict {
                    assert_eq!(last_depth, Some(*depth), "found at the depth last searched");
                }
                finished.push(*verdict);
            }
        }
    }
    assert_eq!(current, None);
    assert_eq!(finished.len(), failures.len());
    (results, events)
}

/// The verdict a test expects for one triage result.
fn expected_verdict(result: &Option<CtiReachability>) -> TriageVerdict {
    match result {
        Some(CtiReachability::Reachable { witness }) => {
            TriageVerdict::Reachable { depth: witness.len() - 1 }
        }
        Some(CtiReachability::Unreachable { depth }) => {
            TriageVerdict::Unreachable { depth: *depth }
        }
        None => TriageVerdict::Undecided,
    }
}

#[test]
fn triage_reports_each_failure_and_every_depth_it_searches() {
    // A real bug: aborting after a commit. Its CTI pre-state is reachable.
    let buggy = load_inline_abstract(&TCOMMIT.replace("ABORT_GUARD", "true"), "unbounded");
    let report = prove(&buggy, &ProveOptions { no_cache: true, ..ProveOptions::default() });
    let (results, _) = triage_recorded(&buggy, &report);
    assert!(matches!(results[0], Some(CtiReachability::Reachable { .. })), "{results:#?}");

    // A true but non-inductive invariant: its CTI pre-state is unreachable at every depth.
    let weak = r#"
struct State { x: Int, y: Int }
impl State {
    action init() -> State { State { x: 0, y: 0 } }
    action step(self) -> State { Self { x: self.x + 1, y: self.y + self.x } }
    fn nonneg_y(self) -> Bool { self.y >= 0 }
}
model m { init = State::init; next = State::step; deadlock = false; invariants = [State::nonneg_y]; }
"#;
    let weak = load_inline(weak, "m");
    let report = prove(&weak, &ProveOptions { no_cache: true, ..ProveOptions::default() });
    let (results, events) = triage_recorded(&weak, &report);
    assert_eq!(results[0], Some(CtiReachability::Unreachable { depth: 6 }));
    let depths = events
        .iter()
        .filter_map(|e| match e {
            TriageEvent::DepthStarted { failure: 0, depth, .. } => Some(*depth),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(depths, (0..=6).collect::<Vec<_>>());
}

#[test]
fn triage_that_cannot_start_reports_nothing() {
    let program = load_inline(COUNTER, "m");
    let report = prove(&program, &ProveOptions { no_cache: true, ..ProveOptions::default() });
    let events = Mutex::new(Vec::new());
    let results =
        triage_failure_ctis_with_progress(&program, &report, &TriageOptions::default(), &|event| {
            events.lock().expect("recorder lock").push(event)
        });
    assert!(results.is_empty());
    assert!(events.into_inner().expect("recorder lock").is_empty());
}

#[test]
fn guarded_init_witness_is_planned_and_reported() {
    for (guard, code) in [("false", 10), ("2 > 1", 0)] {
        let source = COUNTER.replace("State { x: 0,", &format!("require {guard}; State {{ x: 0,"));
        let program = load_inline(&source, "m");
        let (report, events) =
            prove_recorded(&program, &ProveOptions { no_cache: true, ..Default::default() });
        assert_eq!(report.outcome.exit_code(), code, "{report:#?}");
        let stream = check_stream(&events);
        check_against_report(&stream, &report);
        if code == 10 {
            assert!(stream.obligations.values().any(|o| o.kind == Some(ObligationKind::Vacuity)));
        }
    }
}
