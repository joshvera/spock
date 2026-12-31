//! End-to-end tests for the `tracing` and `log` trace collectors (and file emission for
//! `spock trace`).

#![cfg(all(feature = "check", feature = "tracing", feature = "log"))]

use std::{
    sync::{
        Mutex,
        atomic::{AtomicI64, Ordering::SeqCst},
    },
    thread,
};

use serde_json::json;
use spock_trace::{Coverage, CoverageSuite, Matched, Spec, Trace, TraceEvent, check_file};
use tracing_subscriber::layer::SubscriberExt;

const SPEC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/counter.spock");

#[test]
fn tracing_capture_checks_structured_events_and_ignores_unrelated_targets() {
    let run = spock_trace::tracing::capture();

    // Unrelated application logs are ignored by default.
    tracing::info!(target: "my_app::http", status = 200, "request served");

    let empty: Vec<&str> = Vec::new();
    tracing::info!(target: "spock", event = "init", x = 0, done = ?empty);
    tracing::info!(target: "spock::counter", action = "incr", arg = "a", x = 1, "incremented");
    tracing::info!(target: "spock", action = "incr", args = ?["b"], x = 2);

    let matched = run.check(SPEC, Some("two")).unwrap();
    assert_eq!((matched.lines, matched.most), (3, 1));
}

#[test]
fn tracing_capture_catches_lost_update_at_exact_line() {
    let run = spock_trace::tracing::capture();

    tracing::info!(target: "spock", event = "init", x = 0, done = "[]");
    let x = AtomicI64::new(0);
    let (a, b) = (x.load(SeqCst), x.load(SeqCst));
    x.store(a + 1, SeqCst);
    tracing::info!(target: "spock", action = "incr", arg0 = "a", x = a + 1);
    x.store(b + 1, SeqCst);
    tracing::info!(target: "spock", action = "incr", arg0 = "b", x = b + 1);

    let rejected = run.check(SPEC, Some("two")).unwrap_err();
    assert_eq!(rejected.line, Some(3));
    assert!(rejected.to_string().contains("gives x = 2, and the line says x = 1"), "{rejected}");
}

#[test]
fn tracing_layer_composes_into_registry_with_spans_and_custom_mapper() {
    let trace = Trace::new();
    let layer = spock_trace::tracing::Layer::new(trace.clone())
        .with_target("domain::counter")
        .with_mapper(|rec| match rec.message.as_deref() {
            Some("started") => Some(TraceEvent::init(json!({ "x": 0, "done": [] }))),
            Some("incremented") => {
                let proc_id = rec.span_field("proc")?.clone();
                let x = rec.field_i64("value")?;
                Some(TraceEvent::step("incr", [proc_id], json!({ "x": x })))
            }
            _ => None,
        });

    let subscriber = tracing_subscriber::registry().with(layer);
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "domain::counter", "started");
        for (p, next_val) in [("a", 1_i64), ("b", 2_i64)] {
            let span = tracing::info_span!("worker", proc = p);
            let _entered = span.enter();
            tracing::info!(target: "domain::counter", value = next_val, "incremented");
        }
    });

    let matched = trace.check(SPEC, Some("two")).unwrap();
    assert_eq!((matched.lines, matched.most), (3, 1));
}

#[test]
fn tracing_multithreaded_dispatch_and_disk_file_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let trace = Trace::to_dir(dir.path(), "concurrent::counter").unwrap();
    let dispatch = spock_trace::tracing::Layer::new(trace.clone()).into_dispatch();

    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info!(target: "spock", event = "init", x = 0, done = "[]");
    });

    let counter = Mutex::new(0_i64);
    thread::scope(|s| {
        for p in ["a", "b"] {
            let (counter, dispatch) = (&counter, &dispatch);
            s.spawn(move || {
                tracing::dispatcher::with_default(dispatch, || {
                    let mut x = counter.lock().unwrap();
                    *x += 1;
                    tracing::info!(target: "spock", action = "incr", arg = p, x = *x);
                });
            });
        }
    });

    let path = trace.path().expect("backed by file");
    assert!(path.ends_with("concurrent__counter.jsonl"), "{}", path.display());
    assert_eq!(trace.check(SPEC, Some("two")).unwrap().lines, 3);
    assert_eq!(check_file(SPEC, Some("two"), &path).unwrap().lines, 3);
}

#[test]
fn log_capture_checks_kv_json_and_text_formats_and_isolates_parallel_threads() {
    // Run 8 concurrent threads each capturing its own `log::info!` trace to verify
    // thread-local isolation under parallel `cargo test`.
    thread::scope(|s| {
        for i in 0..8 {
            s.spawn(move || {
                let run = spock_trace::log::capture();
                log::info!(target: "unrelated", "noise from thread {i}");
                match i % 3 {
                    0 => {
                        // Structured `log::kv` fields.
                        log::info!(target: "spock", event = "init", x = 0, done = "[]"; "");
                        log::info!(target: "spock", action = "incr", arg = "a", x = 1; "step a");
                        log::info!(target: "spock", action = "incr", arg = "b", x = 2; "step b");
                    }
                    1 => {
                        // Raw JSON lines.
                        log::info!(target: "spock", r#"{{"state":{{"x":0,"done":[]}}}}"#);
                        log::info!(target: "spock", r#"{{"action":"incr","args":["b"],"state":{{"x":1}}}}"#);
                        log::info!(target: "spock", r#"{{"action":"incr","args":["a"],"state":{{"x":2}}}}"#);
                    }
                    _ => {
                        // Plain `key=value` message syntax (works without `log`'s `kv` feature).
                        log::info!(target: "spock", "event=init x=0 done=[]");
                        log::info!(target: "spock", "action=incr args=[\"a\"] x=1");
                        log::info!(target: "spock", "action=incr args=[\"b\"] x=2");
                    }
                }
                let matched = run.check(SPEC, Some("two")).unwrap();
                assert_eq!((matched.lines, matched.most), (3, 1));
            });
        }
    });
}

#[test]
fn log_capture_with_custom_mapper_catches_divergence() {
    let run = spock_trace::log::Logger::new(Trace::new())
        .with_target("my_service")
        .with_mapper(|rec| match rec.message.as_deref() {
            Some("init") => Some(TraceEvent::init(json!({ "x": 0, "done": [] }))),
            Some("bump") => {
                let who = rec.field_str("who")?;
                let val = rec.field_i64("val")?;
                Some(TraceEvent::step("incr", who, json!({ "x": val })))
            }
            _ => None,
        })
        .install_thread();

    log::info!(target: "my_service", "init");
    log::info!(target: "my_service", who = "a", val = 1; "bump");
    log::info!(target: "my_service", who = "b", val = 1; "bump"); // lost update!

    let rejected = run.check(SPEC, Some("two")).unwrap_err();
    assert_eq!(rejected.line, Some(3));
}

#[test]
fn log_global_guard_captures_multithreaded_counter_and_writes_jsonl() {
    let dir = tempfile::tempdir().unwrap();
    let out_path = dir.path().join("mt_log_counter.jsonl");
    let run = spock_trace::log::Logger::new(Trace::new())
        .with_target("spock::mt_global_test")
        .install_global();

    log::info!(target: "spock::mt_global_test", event = "init", x = 0, done = "[]"; "");
    let counter = Mutex::new(0_i64);
    thread::scope(|s| {
        for p in ["a", "b"] {
            let counter = &counter;
            s.spawn(move || {
                let mut x = counter.lock().unwrap();
                *x += 1;
                log::info!(target: "spock::mt_global_test", action = "incr", arg = p, x = *x; "");
            });
        }
    });

    run.trace().write_to(&out_path).unwrap();
    assert_eq!(run.check(SPEC, Some("two")).unwrap().lines, 3);
    assert_eq!(check_file(SPEC, Some("two"), &out_path).unwrap().lines, 3);
}

#[test]
fn spec_const_macros_coverage_workspace_paths_and_model_check() {
    // Workspace-relative path resolves cleanly whether run from workspace root or crate dir.
    const COUNTER: spock_trace::Spec<'static> =
        spock_trace::Spec::new("crates/spock_trace/tests/counter.spock", Some("two"));

    let model_report = COUNTER.assert_model_ok();
    assert_eq!(model_report.distinct, 4);

    let trace = Trace::new();
    trace.init(json!({ "x": 0, "done": [] }));
    trace.step("incr", ["a"], json!({ "x": 1 }));
    let matched = spock_trace::assert_conforms!(trace, COUNTER.path, "two");
    assert_eq!(matched.lines, 2);
    assert!(matched.actions.contains("State::incr"), "actions: {:?}", matched.actions);
    assert!(matched.spec_actions.iter().any(|a| a == "State::incr"));

    let bad = Trace::new();
    bad.init(json!({ "x": 0 }));
    bad.step("incr", ["a"], json!({ "x": 99 }));
    let rejected = spock_trace::assert_diverges!(bad, COUNTER.path, "two");
    assert_eq!(rejected.line, Some(2));
}

#[test]
fn tracing_global_guard_captures_spawned_threads_and_check_dir_validates_batch() {
    let dir = tempfile::tempdir().unwrap();
    let run = spock_trace::tracing::Layer::new(Trace::to_dir(dir.path(), "mt_tracing").unwrap())
        .with_target("spock::mt_tracing_global")
        .install_global();

    tracing::info!(target: "spock::mt_tracing_global", event = "init", x = 0, done = "[]");
    let counter = Mutex::new(0_i64);
    thread::scope(|s| {
        for p in ["a", "b"] {
            let counter = &counter;
            s.spawn(move || {
                let mut x = counter.lock().unwrap();
                *x += 1;
                tracing::info!(target: "spock::mt_tracing_global", action = "incr", arg = p, x = *x);
            });
        }
    });

    let matched = run.assert_conforms(SPEC, Some("two"));
    assert_eq!(matched.lines, 3);
    assert!(matched.actions.contains("State::incr"));

    // Add a second trace file and validate the whole directory in one batch call.
    let second = Trace::to_dir(dir.path(), "second_run").unwrap();
    second.init(json!({ "x": 0, "done": [] }));
    second.step("incr", ["b"], json!({ "x": 1 }));

    let summary = spock_trace::check_dir(SPEC, Some("two"), dir.path()).unwrap();
    assert_eq!(summary.files, 2);
    assert_eq!(summary.lines, 5);
    assert!(summary.actions.contains("State::incr"));
}

#[test]
fn raii_expect_guards_validate_on_drop_and_skip_double_panic() {
    // 1. Conforming tracing run passes silently on drop.
    {
        let _guard = spock_trace::tracing::expect(SPEC, Some("two"));
        tracing::info!(target: "spock", event = "init", x = 0, done = "[]");
        tracing::info!(target: "spock", action = "incr", arg = "a", x = 1);
    }

    // 2. Diverging tracing run panics on drop with spock's report.
    let failed = std::panic::catch_unwind(|| {
        let _guard = spock_trace::tracing::expect(SPEC, Some("two"));
        tracing::info!(target: "spock", event = "init", x = 0, done = "[]");
        tracing::info!(target: "spock", action = "incr", arg = "a", x = 7);
    });
    assert!(failed.is_err(), "diverging tracing::expect guard must panic on drop");

    // 3. Conforming log run passes on drop via Spec::expect_log().
    const COUNTER: spock_trace::Spec<'static> = spock_trace::Spec::new(SPEC, Some("two"));
    {
        let guard = COUNTER.expect_log();
        log::info!(target: "spock", event = "init", x = 0, done = "[]"; "");
        log::info!(target: "spock", action = "incr", arg = "a", x = 1; "");
        let matched = guard.finish().unwrap();
        assert_eq!(matched.lines, 2);
    }

    // 4. An earlier test panic is preserved without double-panicking in Drop.
    let preserved = std::panic::catch_unwind(|| {
        let _guard = spock_trace::tracing::expect(SPEC, Some("two"));
        tracing::info!(target: "spock", event = "init", x = 0, done = "[]");
        tracing::info!(target: "spock", action = "incr", arg = "a", x = 999);
        panic!("original assertion failure");
    });
    let payload = preserved.unwrap_err();
    let msg = payload.downcast_ref::<&str>().copied().unwrap_or_default();
    assert_eq!(msg, "original assertion failure");
}

fn counter_matches() -> (Matched, Matched) {
    const COUNTER: Spec<'static> = Spec::new("crates/spock_trace/tests/counter.spock", Some("two"));

    // Trivial trace: init + stutter (no action fired, `done` never observed).
    let trivial = Trace::new();
    trivial.init(json!({ "x": 0 }));
    trivial.saw(json!({ "x": 0 }));

    let full = Trace::new();
    full.init(json!({ "x": 0, "done": [] }));
    full.step("incr", ["a"], json!({ "x": 1 }));
    (COUNTER.assert_conforms(&trivial), COUNTER.assert_conforms(&full))
}

fn tcommit_matches() -> (Matched, Matched) {
    const TCOMMIT: Spec<'static> = Spec::new("specs/tcommit.spock", Some("three_rms"));
    let prepare = Trace::new();
    prepare.init(json!({ "rm_state": { "r1": "Working", "r2": "Working", "r3": "Working" } }));
    prepare.step("prepare", ["r1"], json!({ "rm_state[r1]": "Prepared" }));

    let abort = Trace::new();
    abort.init(json!({ "rm_state": { "r1": "Working", "r2": "Working", "r3": "Working" } }));
    abort.step("decide", ["r1"], json!({ "rm_state[r1]": "Aborted" }));
    (TCOMMIT.assert_conforms(&prepare), TCOMMIT.assert_conforms(&abort))
}

#[test]
fn coverage_gate_catches_missing_actions_fields_and_stutters() {
    let (m_trivial, m_full) = counter_matches();
    assert_eq!(m_trivial.leaf_actions, vec!["State::incr"]);
    assert_eq!(m_trivial.spec_fields, vec!["x", "done"]);
    assert_eq!(m_trivial.action_coverage(), (0, 1));
    assert_eq!(m_trivial.field_coverage(), (1, 2));
    assert_eq!(m_trivial.stutters, 1);

    let err = m_trivial
        .check_coverage(&Coverage::new().require_all_actions().require_all_fields().max_stutters(0))
        .unwrap_err();
    assert_eq!(err.missing_actions, vec!["State::incr"]);
    assert_eq!(err.missing_fields, vec!["done"]);
    assert_eq!(err.stutters, 1);
    assert!(err.to_string().contains("State::incr"), "{err}");
    assert!(err.to_string().contains("done"), "{err}");
    assert!(err.to_string().contains("stutters 1"), "{err}");

    // Complete trace satisfies every gate (including short action name `"incr"`).
    assert_eq!(m_full.stutters, 0);
    m_full.assert_coverage(
        &Coverage::new()
            .require_all_actions()
            .require_actions(["incr"])
            .require_all_fields()
            .max_stutters(0),
    );

    let (m1, m2) = tcommit_matches();
    assert_eq!(m1.leaf_actions, vec!["State::prepare", "State::decide"]);
    assert_eq!(m1.missing_actions(), vec!["State::decide"]);

    assert_eq!(m2.missing_actions(), vec!["State::prepare"]);

    let mut suite = CoverageSuite::new();
    suite.record(&m1);
    assert!(suite.check_coverage(&Coverage::new().require_all_actions()).is_err());
    suite.record(&m2);
    assert_eq!(suite.action_coverage(), (2, 2));
    assert_eq!(suite.field_coverage(), (1, 1));
    suite.assert_coverage(
        &Coverage::new().require_all_actions().require_all_fields().max_stutters(0),
    );
}

fn coverage_suite<'a>(matches: impl IntoIterator<Item = &'a Matched>) -> CoverageSuite {
    let mut suite = CoverageSuite::new();
    for matched in matches {
        suite.record(matched);
    }
    suite
}

#[test]
fn suite_coverage_requires_actions_from_both_specs_in_either_order() {
    let (_, full) = counter_matches();
    let (prepare, abort) = tcommit_matches();
    let gate = Coverage::new().require_all_actions();
    let counter_first = coverage_suite([&full, &prepare]);
    let tcommit_first = coverage_suite([&prepare, &full]);
    assert_eq!(counter_first.check_coverage(&gate), tcommit_first.check_coverage(&gate));
    assert_eq!(counter_first.leaf_actions, ["State::incr", "State::prepare", "State::decide"]);
    assert_eq!(tcommit_first.leaf_actions, ["State::prepare", "State::decide", "State::incr"]);
    for mut suite in [counter_first, tcommit_first] {
        assert_eq!(suite.check_coverage(&gate).unwrap_err().missing_actions, ["State::decide"]);
        assert_eq!(suite.action_coverage(), (2, 3));
        suite.record(&abort);
        assert_eq!(suite.action_coverage(), (3, 3));
        suite.assert_coverage(&gate);
    }
}

#[test]
fn suite_coverage_requires_fields_from_both_specs_in_either_order() {
    let (trivial, full) = counter_matches();
    let (prepare, abort) = tcommit_matches();
    let gate = Coverage::new().require_all_fields();
    let counter_first = coverage_suite([&trivial, &prepare, &abort]);
    let tcommit_first = coverage_suite([&prepare, &abort, &trivial]);
    assert_eq!(counter_first.check_coverage(&gate), tcommit_first.check_coverage(&gate));
    assert_eq!(counter_first.spec_fields, ["x", "done", "rm_state"]);
    assert_eq!(tcommit_first.spec_fields, ["rm_state", "x", "done"]);
    for mut suite in [counter_first, tcommit_first] {
        assert_eq!(suite.check_coverage(&gate).unwrap_err().missing_fields, ["done"]);
        assert_eq!(suite.field_coverage(), (2, 3));
        suite.record(&full);
        assert_eq!(suite.field_coverage(), (3, 3));
        suite.assert_coverage(&gate);
    }
}

#[test]
fn zero_instrumentation_json_logs_and_otlp_adapters() {
    use spock_trace::{from_json_logs_default, from_otel_json_default};

    const COUNTER: Spec<'static> = Spec::new("crates/spock_trace/tests/counter.spock", Some("two"));

    // 1. Existing tracing-subscriber JSON format + noisy app logs (zero manual spock calls).
    let json_logs = r#"
not even json — ignored cleanly
{"timestamp":"2026-12-02T00:00:00Z","level":"INFO","target":"app::boot","fields":{"message":"server ready"}}
{"timestamp":"2026-12-02T00:00:01Z","level":"INFO","target":"counter","fields":{"event":"init","x":0,"done":"[]"}}
{"timestamp":"2026-12-02T00:00:02Z","level":"INFO","target":"counter","fields":{"action":"incr","arg":"a","x":1}}
{"timestamp":"2026-12-02T00:00:03Z","level":"INFO","target":"counter","fields":{"action":"incr","args":["b"],"x":2}}
"#;
    let trace = from_json_logs_default(json_logs);
    let matched = COUNTER.assert_conforms(&trace);
    matched.assert_coverage(
        &Coverage::new().require_all_actions().require_all_fields().max_stutters(0),
    );

    // 2. Standard OpenTelemetry OTLP/JSON export (spans sorted by timestamp, unrelated spans skipped).
    let otlp = r#"{
      "resourceSpans": [{
        "scopeSpans": [{
          "spans": [
            {
              "name": "incr",
              "startTimeUnixNano": "200",
              "endTimeUnixNano": "210",
              "attributes": [
                {"key": "spock.arg", "value": {"stringValue": "a"}},
                {"key": "state.x", "value": {"intValue": "1"}}
              ]
            },
            {
              "name": "http.request",
              "startTimeUnixNano": "150",
              "endTimeUnixNano": "160",
              "attributes": [
                {"key": "http.method", "value": {"stringValue": "GET"}}
              ]
            },
            {
              "name": "init",
              "startTimeUnixNano": "100",
              "endTimeUnixNano": "110",
              "attributes": [
                {"key": "state.x", "value": {"intValue": "0"}},
                {"key": "state.done", "value": {"stringValue": "[]"}}
              ]
            }
          ]
        }]
      }]
    }"#;
    let otel_trace = from_otel_json_default(otlp).unwrap();
    let otel_matched = COUNTER.assert_conforms(&otel_trace);
    otel_matched.assert_coverage(
        &Coverage::new().require_all_actions().require_all_fields().max_stutters(0),
    );
}

#[test]
fn p2z_coverage_uses_compiled_tail_step_sites() {
    use std::path::Path;

    use spock_trace::{check_dir, check_file};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let spec = root.join("redteam/repros/trace/p2z_coverage_leaf_actions.spock");

    // `nontail`: `wrap` calls `incr` in non-tail position, so the real step actions are
    // `State::wrap` and `State::next_nontail` (never `State::incr`).
    let matched =
        check_file(&spec, Some("nontail"), root.join("redteam/repros/trace/p2z_nontail.jsonl"))
            .expect("nontail trace must conform");
    assert_eq!(matched.leaf_actions, vec!["State::wrap", "State::next_nontail"]);
    matched.assert_coverage(&Coverage::new().require_all_actions());

    // `inline`: `next_inline` both dispatches and yields a branch of its own, so all 4
    // step actions are required; missing `State::next_inline` must fail the gate.
    let dir = check_dir(&spec, Some("inline"), root.join("redteam/repros/trace/p2z_inline"))
        .expect("inline dir must conform");
    assert_eq!(
        dir.leaf_actions,
        vec!["State::incr", "State::bump", "State::direct", "State::next_inline"]
    );
    let err = dir
        .check_coverage(&Coverage::new().require_all_actions())
        .expect_err("missing next_inline's own branch must fail coverage gate");
    assert!(
        err.missing_actions.iter().any(|a| a == "State::next_inline"),
        "expected State::next_inline in missing_actions: {err:?}"
    );
}

#[test]
fn p0o_tracing_collector_rejects_nan_and_infinity_f64_fields() {
    let run = spock_trace::tracing::capture();
    tracing::info!(target: "spock", event = "init", x = 0, done = "[]");
    tracing::info!(target: "spock", action = "incr", arg = "a", x = f64::NAN);
    let err = run
        .check("crates/spock_trace/tests/counter.spock", Some("two"))
        .expect_err("NaN f64 must NOT be silently dropped into wildcard");
    let msg = err.to_string();
    assert!(msg.contains("NaN"), "expected error mentioning NaN, got:\n{msg}");

    let run_inf = spock_trace::tracing::capture();
    tracing::info!(target: "spock", event = "init", x = 0, done = "[]");
    tracing::info!(target: "spock", action = "incr", arg = "a", x = f64::INFINITY);
    let err_inf = run_inf
        .check("crates/spock_trace/tests/counter.spock", Some("two"))
        .expect_err("Infinity f64 must NOT be silently dropped into wildcard");
    let msg_inf = err_inf.to_string();
    assert!(msg_inf.contains("inf"), "expected error mentioning inf, got:\n{msg_inf}");
}
