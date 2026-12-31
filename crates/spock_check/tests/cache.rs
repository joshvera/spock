//! The cache answers a run only with the report of the same build on the same program and
//! options (RFD0002): every edit that can change the answer misses, and nothing else does.

use spock_check::{
    Backend, Cache, Checked, Source, cached_in, cached_in_for, check, remember, remember_for,
};
use spock_engine::{Options, Outcome, Report};
use spock_ir::Program;

/// A counter with two models: `a` violates `small` after 4 states, `b` stops at 2.
const SPEC: &str = "const N: Int;
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State {
        require self.x < N;
        Self { ..self, x: self.x + 1 }
    }
    fn small(self) -> Bool { self.x < 3 }
}
model a { const N = 5; init = State::init; next = State::next; invariants = [State::small]; }
model b { const N = 2; init = State::init; next = State::next; deadlock = false; }
";

fn load(source: &str, model: &str) -> Program {
    spock_types::load("test.spock", source, Some(model))
        .unwrap_or_else(|d| panic!("{}", d.render("test.spock", source)))
}

fn options(workers: usize) -> Options {
    Options { workers, progress: false, max_distinct: None, ..Options::default() }
}

/// What a report says, without how long the run took.
fn answer(report: &Report) -> (u64, u64, u32, Outcome, Vec<String>) {
    let r = report;
    (r.distinct, r.generated, r.depth, r.outcome.clone(), r.unchecked.clone())
}

fn cached(checked: &Checked) -> bool {
    matches!(checked.source, Source::Cache { .. })
}

struct Fixture {
    _dir: tempfile::TempDir,
    cache: Cache,
}

fn cache() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).expect("a cache in a fresh directory");
    Fixture { _dir: dir, cache }
}

#[test]
fn a_second_run_is_answered_with_the_first_runs_report() {
    let f = cache();
    let program = load(SPEC, "a");
    let first = check(&program, &options(1), Some(&f.cache));
    assert!(!cached(&first));
    assert!(matches!(first.report.outcome, Outcome::InvariantViolated { .. }));
    let second = check(&program, &options(1), Some(&f.cache));
    assert!(cached(&second));
    assert_eq!(answer(&second.report), answer(&first.report));
    assert_eq!(second.report.elapsed, first.report.elapsed, "the time is the first run's");
    let fresh = check(&program, &options(1), None);
    assert!(!cached(&fresh));
    assert_eq!(answer(&fresh.report), answer(&first.report));
}

#[test]
fn a_remembered_report_is_the_next_sessions_hit() {
    let f = cache();
    let program = load(SPEC, "a");
    let first = check(&program, &options(1), None);
    let session = f.cache.session();
    remember(&program, &options(1), &session, &first.report);
    session.commit();
    let session = f.cache.session();
    let hit = cached_in(&program, &options(1), &session).expect("stored report");
    assert!(cached(&hit));
    assert_eq!(hit.report.elapsed, first.report.elapsed);
    assert_eq!(answer(&hit.report), answer(&first.report));
}

#[test]
fn the_worker_count_isnt_in_the_key() {
    let f = cache();
    let program = load(SPEC, "a");
    check(&program, &options(1), Some(&f.cache));
    let four = check(&program, &options(4), Some(&f.cache));
    assert!(cached(&four));
}

#[test]
fn every_edit_that_can_change_the_answer_misses() {
    let edits = [
        ("a constant", "model a { const N = 5;", "model a { const N = 6;"),
        ("an invariant", "self.x < 3 }", "self.x < 4 }"),
        ("next", "x: self.x + 1", "x: self.x + 2"),
        ("a span", "struct State", "\nstruct State"),
    ];
    for (what, old, new) in edits {
        let f = cache();
        check(&load(SPEC, "a"), &options(1), Some(&f.cache));
        assert_eq!(SPEC.matches(old).count(), 1, "{what}");
        let edited = check(&load(&SPEC.replace(old, new), "a"), &options(1), Some(&f.cache));
        assert!(!cached(&edited), "editing {what} misses");
    }
    let f = cache();
    let program = load(SPEC, "a");
    check(&program, &options(1), Some(&f.cache));
    let capped = Options { max_distinct: Some(2), ..options(1) };
    let first = check(&program, &capped, Some(&f.cache));
    assert!(!cached(&first), "another --max-distinct misses");
    assert!(matches!(first.report.outcome, Outcome::Error { .. }));
    assert!(cached(&check(&program, &capped, Some(&f.cache))), "and is kept under its own key");
}

#[test]
fn an_edit_to_another_model_keeps_the_key() {
    let f = cache();
    check(&load(SPEC, "a"), &options(1), Some(&f.cache));
    let edited = SPEC.replace("model b { const N = 2;", "model b { const N = 3;");
    assert!(cached(&check(&load(&edited, "a"), &options(1), Some(&f.cache))));
    assert!(!cached(&check(&load(&edited, "b"), &options(1), Some(&f.cache))));
}

#[test]
fn a_corrupt_store_is_a_miss_and_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).unwrap();
    let program = load(SPEC, "b");
    let first = check(&program, &options(1), Some(&cache));
    let store = dir.path().join("v1/store");
    let bytes = std::fs::read(&store).expect("a run writes the store");
    std::fs::write(&store, &bytes[..bytes.len() / 2]).unwrap();
    let again = check(&program, &options(1), Some(&cache));
    assert!(!cached(&again), "a truncated store is a miss");
    assert_eq!(answer(&again.report), answer(&first.report));
    assert!(cached(&check(&program, &options(1), Some(&cache))));
}

#[test]
fn a_cache_that_cant_be_created_isnt_opened() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    assert!(Cache::open(&file.join("cache")).is_none());
}

#[test]
fn a_sweep_of_more_checks_than_the_paired_models_keeps_every_report() {
    let f = cache();
    let models: Vec<Program> = (0..200)
        .map(|n| {
            load(
                &SPEC.replace("model b { const N = 2;", &format!("model b {{ const N = {n};")),
                "b",
            )
        })
        .collect();
    for program in &models {
        assert!(!cached(&check(program, &options(1), Some(&f.cache))));
    }
    for program in &models {
        assert!(cached(&check(program, &options(1), Some(&f.cache))));
    }
}

#[test]
fn session_batches_hits_and_misses_into_one_commit() {
    let f = cache();
    let models: Vec<Program> = (0..16)
        .map(|n| {
            load(
                &SPEC.replace("model b { const N = 2;", &format!("model b {{ const N = {n};")),
                "b",
            )
        })
        .collect();
    // Cold session: all misses, single commit populates the store.
    {
        let session = f.cache.session();
        for program in &models {
            assert!(!cached(&spock_check::check_in(program, &options(1), Some(&session))));
        }
        session.commit();
    }
    // Warm session: all hits answered from the single snapshot.
    {
        let session = f.cache.session();
        for program in &models {
            let hit = spock_check::check_in(program, &options(1), Some(&session));
            assert!(cached(&hit));
            assert_eq!(hit.report.outcome, Outcome::Ok);
        }
        session.commit();
    }
}

#[test]
fn search_limits_and_reductions_separate_single_and_suite_reports() {
    let f = cache();
    let program = load(SPEC, "b");
    let full = options(1);
    let first = check(&program, &full, Some(&f.cache));
    assert_eq!(first.report.outcome, Outcome::Ok);
    let capped = Options { max_generated: Some(1), ..full };
    let session = f.cache.session();
    let limited = spock_check::check_in(&program, &capped, Some(&session));
    assert!(!cached(&limited));
    assert!(matches!(limited.report.outcome, Outcome::Error { .. }));
    let bounded = Options { max_memory_bytes: Some(u64::MAX), ..full };
    assert!(!cached(&spock_check::check_in(&program, &bounded, Some(&session))));
    session.commit();
    for opts in [&capped, &bounded, &full] {
        let hit = check(&program, opts, Some(&f.cache));
        assert!(cached(&hit));
        assert_eq!(answer(&hit.report), answer(&check(&program, opts, None).report));
    }

    let program = load(
        r#"
        type Node;
        struct State { active: Set<Node> }
        impl State {
            action init() -> State { State { active: {} } }
            action next(self) -> State { any n: Node { State { active: self.active | {n} } } }
            fn ok(self) -> Bool { self.active.len() <= 4 }
        }
        model m {
            type Node = {n1, n2, n3, n4};
            init = State::init; next = State::next;
            invariants = [State::ok];
        }
    "#,
        "m",
    );
    let plain = Options { max_distinct: Some(5), ..full };
    let reduced = Options { auto_symmetry: true, ..plain };
    let session = f.cache.session();
    let orbits = spock_check::check_in(&program, &reduced, Some(&session));
    assert_eq!(orbits.report.outcome, Outcome::Ok);
    assert_eq!(orbits.report.distinct, 5);
    session.commit();
    let concrete = check(&program, &plain, Some(&f.cache));
    assert!(!cached(&concrete));
    assert!(matches!(concrete.report.outcome, Outcome::Error { .. }));
    let session = f.cache.session();
    for opts in [&plain, &reduced] {
        let hit = spock_check::check_in(&program, opts, Some(&session));
        assert!(cached(&hit));
        assert_eq!(answer(&hit.report), answer(&check(&program, opts, None).report));
    }
}

#[test]
fn cpu_and_gpu_backends_do_not_share_cache_entries() {
    let program = load(SPEC, "a");
    for opts in [
        Options { por: true, ..options(1) },
        Options { por: true, max_distinct: Some(2), ..options(1) },
    ] {
        let cpu_report = check(&program, &opts, None).report;
        let mut gpu_report = check(&program, &opts, None).report;
        gpu_report.distinct += 7;
        gpu_report.generated += 11;
        gpu_report.distinct_by_depth.clear();

        // Order 1: CPU stored first -> GPU lookup must miss; storing GPU keeps both distinct.
        let f1 = cache();
        let s = f1.cache.session();
        remember_for(&program, &opts, Backend::Cpu, &s, &cpu_report);
        s.commit();
        let s = f1.cache.session();
        assert!(cached_in_for(&program, &opts, Backend::Gpu, &s).is_none());
        assert_eq!(
            answer(&cached_in_for(&program, &opts, Backend::Cpu, &s).unwrap().report),
            answer(&cpu_report)
        );
        remember_for(&program, &opts, Backend::Gpu, &s, &gpu_report);
        s.commit();
        let s = f1.cache.session();
        assert_eq!(
            answer(&cached_in_for(&program, &opts, Backend::Cpu, &s).unwrap().report),
            answer(&cpu_report)
        );
        assert_eq!(
            answer(&cached_in_for(&program, &opts, Backend::Gpu, &s).unwrap().report),
            answer(&gpu_report)
        );

        // Order 2: GPU stored first -> CPU lookup must miss; storing CPU keeps both distinct.
        let f2 = cache();
        let s = f2.cache.session();
        remember_for(&program, &opts, Backend::Gpu, &s, &gpu_report);
        s.commit();
        let s = f2.cache.session();
        assert!(cached_in_for(&program, &opts, Backend::Cpu, &s).is_none());
        assert_eq!(
            answer(&cached_in_for(&program, &opts, Backend::Gpu, &s).unwrap().report),
            answer(&gpu_report)
        );
        remember_for(&program, &opts, Backend::Cpu, &s, &cpu_report);
        s.commit();
        let s = f2.cache.session();
        assert_eq!(
            answer(&cached_in_for(&program, &opts, Backend::Cpu, &s).unwrap().report),
            answer(&cpu_report)
        );
        assert_eq!(
            answer(&cached_in_for(&program, &opts, Backend::Gpu, &s).unwrap().report),
            answer(&gpu_report)
        );
    }
}
