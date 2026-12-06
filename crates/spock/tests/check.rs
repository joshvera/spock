//! `spock check` as people and the oracle run it: its text, its JSON report (RFD0003) and its
//! exit codes (TLC's).

use std::{path::PathBuf, process::Command, sync::OnceLock};

use serde_json::{Value, json};

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// A cache of these tests' own, so they neither read nor fill the user's.
fn cache() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| tempfile::tempdir().expect("a temporary directory").keep())
}

fn spock(args: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .env("SPOCK_CACHE_DIR", cache())
        .args(args)
        .args(["--workers", "2"])
        .output()
        .expect("spock runs");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn json(args: &[&str]) -> (i32, Value) {
    let run = spock(&[args, &["--json"]].concat());
    let report =
        serde_json::from_str(&run.stdout).unwrap_or_else(|e| panic!("{e}: {}", run.stdout));
    (run.code, report)
}

/// The JSON report counts the distinct states of each depth or less, so two runs compare
/// at equal depth, and says how the seen set stored them; a budget stop still has both.
#[test]
fn a_report_counts_the_states_of_each_depth() {
    let (code, full) = json(&["check", "specs/two_phase.spock"]);
    assert_eq!(code, 0, "{full}");
    let by_depth: Vec<u64> = serde_json::from_value(full["distinct_by_depth"].clone()).unwrap();
    assert_eq!(by_depth.len() as u64, full["depth"].as_u64().unwrap(), "{full}");
    assert_eq!(by_depth.last().copied(), full["distinct"].as_u64(), "{full}");
    assert!(by_depth.windows(2).all(|w| w[0] < w[1]), "{by_depth:?}");
    assert!(["plain", "packed"].contains(&full["seen_set"].as_str().unwrap()), "{full}");
    let (_, cut) = json(&["check", "specs/two_phase.spock", "--max-distinct", "100"]);
    let cut_by_depth: Vec<u64> = serde_json::from_value(cut["distinct_by_depth"].clone()).unwrap();
    assert!(!cut_by_depth.is_empty() && cut_by_depth.len() < by_depth.len(), "{cut}");
    assert_eq!(cut_by_depth[..], by_depth[..cut_by_depth.len()], "the same levels, cut short");
}

#[test]
fn a_complete_run_says_how_much_it_explored() {
    let run = spock(&["check", "specs/two_phase.spock"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.starts_with("three_rms: ok, 288 distinct states, depth 11 ("),
        "{}",
        run.stdout
    );
}

#[test]
fn a_violation_shows_a_shortest_behavior_as_updates() {
    let run = spock(&["check", "specs/lost_update.spock", "--model", "two_procs"]);
    assert_eq!(run.code, 12);
    let expected = "\
error: invariant State::no_lost_update is violated
  --> specs/lost_update.spock:39:8
   |
39 |     fn no_lost_update(self) -> Bool {
   |        ^^^^^^^^^^^^^^
a shortest behavior to a state that violates it, 5 states:
  1  State::init
       x = 0
       pc = {a -> Read, b -> Read}
       reg = {a -> 0, b -> 0}
";
    assert!(run.stdout.starts_with(expected), "{}", run.stdout);
    let rest = "\
  2  State::read(a)
       pc[a] = Write
  3  State::read(b)
       pc[b] = Write
  4  State::write(a)
       x = 1
       pc[a] = Done
  5  State::write(b)
       pc[b] = Done
";
    assert!(run.stdout.contains(rest), "{}", run.stdout);
}

#[test]
fn values_print_as_spock_writes_them() {
    let run = spock(&["check", "crates/spock/tests/fixtures/values.spock"]);
    assert_eq!(run.code, 12);
    let first = "\
  1  State::init
       o = None
       t = (1, true)
       s = []
       m = {Ping}
       inner = Inner { a: 0, b: false }
       k = {a -> 0, b -> 0}
  2  State::next
       o = Some(3)
       s = [7]
       m = {Ping, Data { from: a, n: 2 }, Pair(1, false)}
       inner.a = 1
       k[a] = 5
";
    assert!(run.stdout.contains(first), "{}", run.stdout);
}

#[test]
fn a_legacy_inline_integer_range_loads_and_checks() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("legacy-range.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { x: 0..=2 }
        impl State {
            action init() -> State { State { x: 0 } }
            action next(self) -> State {
                require self.x < 2;
                State { x: self.x + 1 }
            }
        }
        model m { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    // This invokes the selected profile's CLI, also in cargo test --release.
    let run = spock(&["check", spec.to_str().unwrap(), "--no-cache"]);
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    assert!(run.stdout.starts_with("m: ok, 3 distinct states, depth 3 ("), "{}", run.stdout);
}

#[test]
fn a_range_check_points_at_the_field() {
    let run = spock(&["check", "crates/spock/tests/fixtures/range.spock"]);
    assert_eq!(run.code, 12);
    let expected = "\
error: invariant State.x: 0..=2 is violated
 --> crates/spock/tests/fixtures/range.spock:4:5
  |
4 |     x: 0..3,
  |     ^^^^^^^
a shortest behavior to a state that violates it, 4 states:
";
    assert!(run.stdout.starts_with(expected), "{}", run.stdout);
}

#[test]
fn the_json_report_writes_values_as_serde_does() {
    let (code, report) = json(&["check", "crates/spock/tests/fixtures/values.spock"]);
    assert_eq!(code, 12);
    assert_eq!(report["version"], 1);
    assert_eq!(report["model"], "m");
    assert_eq!(report["outcome"], json!({ "kind": "invariant", "name": "State::small" }));
    let state = &report["trace"][1]["state"];
    let first = &report["trace"][0];
    assert_eq!((&first["action"], &first["args"]), (&Value::Null, &json!([])));
    assert_eq!(report["trace"][1]["action"], "State::next");
    assert_eq!(state["o"], json!({ "Some": 3 }));
    assert_eq!(state["t"], json!([1, true]));
    assert_eq!(
        state["m"],
        json!(["Ping", { "Data": { "from": "a", "n": 2 } }, { "Pair": [1, false] }])
    );
    assert_eq!(state["inner"], json!({ "a": 1, "b": false }));
    assert_eq!(state["k"], json!([["a", 5], ["b", 0]]));
    // Fields keep the order the state struct declares.
    let run = spock(&["check", "crates/spock/tests/fixtures/values.spock", "--json"]);
    assert!(run.stdout.contains(r#""state":{"o":"#), "{}", run.stdout);
}

#[test]
fn steps_to_says_which_action_a_step_is() {
    let fixture = "crates/spock/tests/fixtures/steps.spock";
    let run = spock(&["check", fixture, "--model", "either"]);
    assert_eq!(run.code, 0, "{}", run.stdout);
    assert!(run.stdout.starts_with("either: ok, 4 distinct states, depth 4 ("), "{}", run.stdout);
    let (code, report) = json(&["check", fixture, "--model", "up_only"]);
    assert_eq!(code, 13);
    assert_eq!(report["outcome"], json!({ "kind": "step_property", "name": "State::counts" }));
    let actions: Vec<&Value> =
        report["trace"].as_array().unwrap().iter().map(|s| &s["action"]).collect();
    assert_eq!(actions, [&Value::Null, &json!("State::up"), &json!("State::reset")]);
}

#[test]
fn a_temporal_property_false_of_an_initial_state_is_reported_as_a_property() {
    let (code, report) = json(&["check", "crates/spock/tests/fixtures/property.spock"]);
    assert_eq!(code, 13);
    assert_eq!(report["outcome"], json!({ "kind": "property", "name": "State::starts_at_zero" }));
    assert_eq!(report["trace"], json!([{ "action": null, "args": [], "state": { "x": 1 } }]));
    assert_eq!(report["unchecked"], json!([]));
    assert_eq!(report.get("back_to"), None);
    assert_eq!(report.get("back_step"), None);
    let run = spock(&["check", "crates/spock/tests/fixtures/property.spock"]);
    let expected = "\
error: temporal property State::starts_at_zero is violated
  --> crates/spock/tests/fixtures/property.spock:16:19
   |
16 |     properties = [State::starts_at_zero];
   |                   ^^^^^^^^^^^^^^^^^^^^^
a behavior that violates it, 1 state:
";
    assert!(run.stdout.starts_with(expected), "{}", run.stdout);
}

#[test]
fn a_liveness_violation_is_a_behavior_that_ends_in_a_loop() {
    let fixture = "crates/spock/tests/fixtures/liveness.spock";
    let (code, report) = json(&["check", fixture, "--model", "unfair"]);
    assert_eq!(code, 13);
    assert_eq!(report["outcome"], json!({ "kind": "property", "name": "State::ticks" }));
    assert_eq!(report["trace"], json!([{ "action": null, "args": [], "state": { "hr": 1 } }]));
    assert_eq!(report["back_to"], json!(0));
    assert_eq!(report.get("back_step"), None);
    let run = spock(&["check", fixture, "--model", "unfair"]);
    assert!(
        run.stdout.contains("a behavior that violates it, 1 state, then stutters forever:\n"),
        "{}",
        run.stdout
    );
    let (code, report) = json(&["check", fixture, "--model", "fair"]);
    assert_eq!(code, 13);
    assert_eq!(report["outcome"], json!({ "kind": "property", "name": "State::stops_at_three" }));
    let hours: Vec<_> =
        report["trace"].as_array().unwrap().iter().map(|s| &s["state"]["hr"]).collect();
    assert_eq!(hours, [&json!(1), &json!(2), &json!(3)]);
    assert_eq!(report["back_to"], json!(0));
    assert_eq!(report["back_step"], json!({ "action": "State::next", "args": [] }));
    assert_eq!(report["unchecked"], json!([]));
    let run = spock(&["check", fixture, "--model", "fair"]);
    assert!(
        run.stdout
            .contains("a behavior that violates it, 3 states, then back to state 1 forever:\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("       hr = 3\n  back to 1: State::next\nfair: "),
        "{}",
        run.stdout
    );
}

#[test]
fn a_false_assumption_stops_the_check_before_any_state() {
    let fixture = "crates/spock/tests/fixtures/assumptions.spock";
    let run = spock(&["check", fixture, "--model", "two"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.starts_with("two: ok, 0 distinct states, depth 0 ("), "{}", run.stdout);
    let run = spock(&["check", fixture, "--model", "three"]);
    assert_eq!(run.code, 10);
    let expected = "\
error: assumption even is false
 --> crates/spock/tests/fixtures/assumptions.spock:9:4
  |
9 | fn even() -> Bool {
  |    ^^^^
three: 0 distinct states, depth 0 (";
    assert!(run.stdout.starts_with(expected), "{}", run.stdout);
    let (code, report) = json(&["check", fixture, "--model", "three"]);
    assert_eq!(code, 10);
    assert_eq!(report["outcome"], json!({ "kind": "assumption", "name": "even" }));
    assert_eq!((&report["distinct"], &report["depth"]), (&json!(0), &json!(0)));
    assert_eq!(report["trace"], json!([]));
}

#[test]
fn the_json_report_has_the_counts_of_a_complete_run() {
    let (code, report) = json(&["check", "specs/ewd840.spock", "--model", "ring_of_3"]);
    assert_eq!(code, 0);
    assert_eq!(
        (report["outcome"]["kind"].as_str(), &report["distinct"], &report["depth"]),
        (Some("ok"), &json!(302), &json!(9))
    );
    assert_eq!(report["trace"], json!([]));
}

#[test]
fn a_spec_with_an_error_still_gets_a_report() {
    // The file has two models, so it needs --model.
    let (code, report) = json(&["check", "specs/lost_update.spock"]);
    assert_eq!(code, 150);
    assert_eq!(report["outcome"]["kind"], "error");
    assert_eq!(report["outcome"]["location"]["file"], "specs/lost_update.spock");
    let run = spock(&["check", "specs/no_such.spock"]);
    assert_eq!(run.code, 150);
    assert!(run.stderr.starts_with("specs/no_such.spock: "), "{}", run.stderr);
}

#[test]
fn errors_in_different_items_are_reported_together() {
    let run = spock(&["check", "crates/spock/tests/fixtures/errors.spock"]);
    assert_eq!(run.code, 150);
    let errors: Vec<&str> = run.stderr.lines().filter(|l| l.starts_with("error: ")).collect();
    assert_eq!(
        errors,
        [
            "error: expected `Int`, found `Bool`",
            "error: `State` has no field y",
            "error: expected `Bool`, found `Int`",
        ],
        "{}",
        run.stderr
    );
    assert!(run.stderr.ends_with("\n3 errors\n"), "{}", run.stderr);
    // The report's outcome is the first.
    let (_, report) = json(&["check", "crates/spock/tests/fixtures/errors.spock"]);
    assert_eq!(report["outcome"]["location"]["line"], 3);
}

/// The oracle runs `spock check --model` on each pair: the spec must have that model, and it
/// must lower.
#[test]
fn every_pair_names_a_model_that_lowers() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let text = std::fs::read_to_string(format!("{root}/specs/pairs.json")).unwrap();
    let pairs: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!pairs.is_empty());
    for pair in pairs {
        let (spec, model) = (pair["spock"].as_str().unwrap(), pair["model"].as_str().unwrap());
        let path = format!("{root}/{spec}");
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{spec}: {e}"));
        // The path from here, so that the files the spec uses are found next to it.
        if let Err(d) = spock_types::load(&path, &source, Some(model)) {
            panic!("{spec} {model}: {}", d.render(spec, &source));
        }
    }
}

#[test]
fn a_second_run_is_answered_from_the_cache_with_the_same_output() {
    let dir = tempfile::tempdir().unwrap();
    let location = dir.path().to_str().unwrap();
    let args = ["check", "specs/two_phase.spock", "--cache-dir", location];
    let first = spock(&args);
    let second = spock(&args);
    assert_eq!((second.code, &second.stdout), (first.code, &first.stdout));
    assert!(!first.stderr.contains("answered from the cache"), "{}", first.stderr);
    assert!(
        second.stderr.starts_with("spock: answered from the cache (checked "),
        "{}",
        second.stderr
    );
    // The cached run prints the first run's time; a fresh run takes its own.
    let untimed = |stdout: &str| stdout.split(" generated in ").next().unwrap().to_string();
    let uncached = spock(&[&args[..], &["--no-cache"]].concat());
    assert_eq!((uncached.code, untimed(&uncached.stdout)), (first.code, untimed(&first.stdout)));
    assert!(!uncached.stderr.contains("answered from the cache"), "{}", uncached.stderr);
}

#[test]
fn exclusive_range_with_i64_min_is_empty_without_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("min_range.spock");
    std::fs::write(
        &spec,
        "const MINI: Int = -9223372036854775808;
struct State { x: Int }
impl State {
    action init() -> State { State { x: MINI } }
    action next(self) -> State { self }
    fn checks(self) -> Bool {
        (0..self.x).len() == 0
            && (MINI..self.x).len() == 0
            && !(0 in 0..self.x)
            && !(MINI in MINI..self.x)
            && (all k in 0..self.x { false })
            && (all k in MINI..self.x { false })
            && (0..3).len() == 3
            && (2 in 0..3)
            && !(3 in 0..3)
    }
}
model m { init = State::init; next = State::next; invariants = [State::checks]; }",
    )
    .unwrap();
    let run = spock(&["check", spec.to_str().unwrap(), "--no-cache"]);
    assert_eq!(run.code, 0, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
}

#[test]
fn check_gpu_matches_cpu_and_falls_back_when_ineligible() {
    // 1. Eligible model: exact parity on outcome, distinct, generated, depth with CPU.
    let (cpu_code, cpu) = json(&["check", "specs/two_phase.spock", "--no-cache"]);
    let (gpu_code, gpu) = json(&["check", "specs/two_phase.spock", "--gpu"]);
    assert_eq!(cpu_code, 0);
    assert_eq!(gpu_code, 0);
    assert_eq!(gpu["outcome"], cpu["outcome"]);
    assert_eq!(gpu["distinct"], cpu["distinct"]);
    assert_eq!(gpu["generated"], cpu["generated"]);
    assert_eq!(gpu["depth"], cpu["depth"]);

    // 2. Violation on GPU replays on CPU to produce the exact shortest trace and exit 12.
    let (cpu_code, cpu) =
        json(&["check", "specs/hanoi.spock", "--model", "three_disks", "--no-cache"]);
    let (gpu_code, gpu) = json(&["check", "specs/hanoi.spock", "--model", "three_disks", "--gpu"]);
    assert_eq!(cpu_code, 12);
    assert_eq!(gpu_code, 12);
    assert_eq!(gpu["outcome"], cpu["outcome"]);
    assert_eq!(gpu["trace"].as_array().unwrap().len(), cpu["trace"].as_array().unwrap().len());

    // 3. Ineligible model (temporal liveness property): falls back cleanly to CPU engine.
    let run =
        spock(&["check", "specs/flash_with_mutex.spock", "--model", "live", "--gpu", "--no-cache"]);
    assert_eq!(run.code, 0, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("falling back to CPU engine"), "stderr:\n{}", run.stderr);
}

#[test]
fn cover_actions_gives_a_shortest_behavior_for_each_action() {
    let (code, report) =
        json(&["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "actions"]);
    assert_eq!(code, 0, "{report}");
    let coverage = &report["coverage"];
    let actions: Vec<&str> = coverage["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .map(|a| a["action"].as_str().expect("a name"))
        .collect();
    assert_eq!(actions, ["State::phase1a", "State::phase1b", "State::phase2a", "State::phase2b"]);
    assert_eq!(coverage["unreachable"], json!([]));
    assert_eq!(coverage["hidden"], json!([]));
    // Each behavior is in the trace's format: it starts at init and ends in its action.
    for action in coverage["actions"].as_array().expect("actions") {
        let trace = action["trace"].as_array().expect("a trace");
        assert_eq!(trace[0]["action"], Value::Null);
        assert_eq!(trace.last().expect("a step")["action"], action["action"]);
    }
}

#[test]
fn cover_actions_lists_the_models_hidden_actions() {
    // A strict refusal check (a refused input fails when a trace line naming it still
    // matches) is exact only without hidden actions, so the report names them.
    let (code, report) = json(&[
        "check",
        "examples/sensor_trace.spock",
        "--model",
        "hidden_samples",
        "--cover",
        "actions",
    ]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["coverage"]["hidden"], json!(["State::sample"]));
}

#[test]
fn cover_requires_gives_each_require_a_state_where_it_alone_refuses() {
    let (code, report) =
        json(&["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    let requires = report["coverage"]["guards"].as_array().expect("requires");
    let goals: Vec<(&str, u64, usize)> = requires
        .iter()
        .map(|r| {
            let steps = r["trace"].as_array().expect("a trace").len() - 1;
            (r["action"].as_str().expect("a name"), r["require"].as_u64().expect("an index"), steps)
        })
        .collect();
    assert_eq!(
        goals,
        [
            ("State::phase1b", 1, 2),
            ("State::phase2a", 1, 4),
            ("State::phase2a", 2, 0),
            ("State::phase2a", 3, 8),
            ("State::phase2b", 1, 6),
        ]
    );
    for r in requires {
        assert_eq!(r["form"], "unique_cause");
        assert_eq!(r["probe"]["action"], r["action"]);
    }
    // The goal for "a ballot's leader proposes once": a second proposal in ballot 0.
    assert_eq!(requires[1]["probe"]["args"], json!([0, "v1"]));
}

#[test]
fn cover_requires_gives_each_conjunct_of_a_require_its_own_goal() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("gate.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { open: Bool, n: 0..=2 }
        impl State {
            action init() -> State { State { open: false, n: 0 } }
            action toggle(self) -> State { State { ..self, open: !self.open } }
            action add(self) -> State {
                require self.open && self.n < 2;
                State { ..self, n: self.n + 1 }
            }
            action next(self) -> State { any { self.toggle(), self.add() } }
        }
        model gate { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let (code, report) = json(&["check", spec.to_str().unwrap(), "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    let goals: Vec<(u64, Value, &str, usize)> = report["coverage"]["guards"]
        .as_array()
        .expect("requires")
        .iter()
        .map(|r| {
            (
                r["require"].as_u64().expect("an index"),
                r["part"].clone(),
                r["condition"].as_str().expect("a condition"),
                r["trace"].as_array().expect("a trace").len() - 1,
            )
        })
        .collect();
    // Closed with room to add, at the start; then open and full, after toggle, add, add.
    assert_eq!(goals, [(1, json!(1), "self.open", 0), (1, json!(2), "self.n < 2", 3)]);
}

#[test]
fn cover_writes_finds_a_state_that_tells_each_wrong_write_apart() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("best.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { seen: Set<Int>, best: Int }
        impl State {
            action init() -> State { State { seen: {}, best: 0 } }
            action add(self, x: 1..=3) -> State {
                require !(x in self.seen);
                State { ..self, seen: self.seen | {x} }
            }
            action pick(self) -> State {
                require self.seen.len() > 0;
                State { ..self, best: self.seen.max() }
            }
            action next(self) -> State { any { any x: 1..=3 { self.add(x) }, self.pick() } }
        }
        model best { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let pins = dir.path().join("pins");
    let (code, report) = json(&[
        "check",
        spec.to_str().unwrap(),
        "--cover",
        "writes",
        "--pin",
        pins.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{report}");
    let writes: Vec<(&str, &str, &str, Option<usize>)> = report["coverage"]["writes"]
        .as_array()
        .expect("writes")
        .iter()
        .filter(|w| w["action"] == "State::pick")
        .map(|w| {
            (
                w["op"].as_str().expect("an op"),
                w["with"].as_str().expect("a replacement"),
                w["status"].as_str().expect("a status"),
                w["trace"].as_array().map(|t| t.len() - 1),
            )
        })
        .collect();
    assert_eq!(
        writes,
        [
            ("keep-old", "old value kept", "reached", Some(1)),
            // best is set once, then a larger element arrives: add(1), pick, add(2).
            ("keep-old-when-set", "old value kept once set", "reached", Some(3)),
            // min differs from max once two elements are seen.
            ("extremum", "min", "reached", Some(2)),
            // The max of no elements is undefined, so no state tells it apart.
            ("read-init", "its initial value", "unreachable", None),
        ]
    );
    // The case ends in the input the action takes there, and holds no state.
    let case: Value =
        serde_json::from_str(&std::fs::read_to_string(pins.join("pick.write3.json")).unwrap())
            .unwrap();
    assert_eq!(
        case,
        json!([
            {"action": "State::add", "args": [1]},
            {"action": "State::add", "args": [2]},
            {"action": "State::pick", "args": []},
        ])
    );
}

#[test]
fn cover_writes_checks_a_later_domain_under_the_binders_it_uses() {
    // The initial state is a set over two binders, the second ranging over a set built from
    // the first. Comparing `count` with the initial value asks where that set is defined,
    // which has to ask it for each `i`.
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("halves.spock");
    std::fs::write(
        &spec,
        r#"
        fn halves(i: Int) -> Set<Int> { { i / k for k: 1..=2 } }
        struct State { s: Set<Int>, n: Int }
        impl State {
            action init() -> State { State { s: { m for i: 1..=2, m in halves(i) }, n: 0 } }
            action count(self) -> State {
                require self.n < 3;
                State { ..self, n: self.s.len() }
            }
            action next(self) -> State { any { self.count() } }
        }
        model m { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let (code, report) = json(&["check", spec.to_str().unwrap(), "--cover", "writes"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["outcome"]["kind"], "ok", "{report}");
    let ops: Vec<&str> = report["coverage"]["writes"]
        .as_array()
        .expect("writes")
        .iter()
        .map(|w| w["op"].as_str().expect("an op"))
        .collect();
    assert!(ops.contains(&"read-init"), "{ops:?}");
}

#[test]
fn cover_conditions_gives_each_condition_of_an_or_a_pair_of_rows() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("dial.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { x: 0..=2, done: Bool }
        impl State {
            action init() -> State { State { x: 0, done: false } }
            action turn(self) -> State { State { ..self, x: (self.x + 1) % 3 } }
            action stop(self) -> State {
                require !self.done;
                require self.x == 0 || self.x == 1;
                State { ..self, done: true }
            }
            action next(self) -> State { any { self.turn(), self.stop() } }
        }
        model dial { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let (code, report) = json(&["check", spec.to_str().unwrap(), "--cover", "conditions"]);
    assert_eq!(code, 0, "{report}");
    let decisions = report["coverage"]["conditions"].as_array().expect("conditions");
    assert_eq!(decisions.len(), 1, "{report}");
    let d = &decisions[0];
    assert_eq!(d["require"], json!(2));
    assert_eq!(d["conditions"], json!(["self.x == 0", "self.x == 1"]));
    // N+1 rows: x == 0 alone, neither (x == 2), x == 1 alone; both can't hold.
    let rows: Vec<(Value, bool, usize)> = d["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| {
            (
                r["values"].clone(),
                r["outcome"].as_bool().expect("an outcome"),
                r["trace"].as_array().expect("a trace").len() - 1,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (json!([true, false]), true, 0),
            (json!([false, false]), false, 2),
            (json!([false, true]), true, 1)
        ]
    );
    assert_eq!(d["pairs"], json!([[0, 1], [1, 2]]));
    assert_eq!(d["complete"], true);
    assert!(d["rows"].as_array().expect("rows").iter().all(|r| r["status"] == "reached"));
}

/// A row the budget didn't reach is not called unreachable, and nothing replaces it.
#[test]
fn cover_conditions_tells_a_spent_budget_from_an_unreachable_row() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("dial.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { x: 0..=3, done: Bool }
        impl State {
            action init() -> State { State { x: 0, done: false } }
            action turn(self) -> State { State { ..self, x: (self.x + 1) % 4 } }
            action stop(self) -> State {
                require self.x == 2 || self.x == 3;
                State { ..self, done: true }
            }
            action next(self) -> State { any { self.turn(), self.stop() } }
        }
        model dial { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let path = spec.to_str().unwrap();
    let (code, report) = json(&["check", path, "--cover", "conditions", "--max-distinct", "2"]);
    assert_ne!(code, 0, "{report}");
    let d = &report["coverage"]["conditions"][0];
    assert_eq!(d["complete"], false, "{report}");
    let rows = d["rows"].as_array().expect("rows");
    assert!(rows.iter().all(|r| r["status"] != "unreachable"), "{report}");
    assert!(rows.iter().all(|r| r["kind"] != "replacement"), "{report}");
    let short: Vec<&Value> = rows.iter().filter(|r| r["status"] == "budget_exhausted").collect();
    assert!(!short.is_empty(), "{report}");
    assert!(short.iter().all(|r| r["searched_depth"].is_u64()), "{report}");
    assert!(d["unmet"].as_array().expect("unmet").is_empty(), "{report}");
    // The text says the same: nothing is unreachable, nothing lacks a pair for good.
    let run = spock(&["check", path, "--cover", "conditions", "--max-distinct", "2"]);
    for claim in ["unreachable", "no reachable pair", "unreached:"] {
        assert!(!run.stdout.contains(claim), "{claim}: {}", run.stdout);
    }
    assert!(run.stdout.contains("not reached within the budget"), "{}", run.stdout);
}

#[test]
fn cover_conditions_on_a_cut_paxos_claims_nothing_unreachable() {
    let args =
        ["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "conditions"];
    let (code, cut) = json(&[&args[..], &["--max-distinct", "200"]].concat());
    assert_ne!(code, 0, "{cut}");
    let (code, full) = json(&args);
    assert_eq!(code, 0, "{full}");
    let decisions = |r: &Value| r["coverage"]["conditions"].as_array().expect("decisions").clone();
    let (cut, full) = (decisions(&cut), decisions(&full));
    assert_eq!(cut.len(), full.len());
    let mut not_reached = 0;
    for (c, f) in cut.iter().zip(&full) {
        assert_eq!(c["complete"], false, "{c}");
        assert!(c["unmet"].as_array().expect("unmet").is_empty(), "{c}");
        not_reached += c["not_reached_within_budget"].as_array().expect("points").len();
        for row in c["rows"].as_array().expect("rows") {
            assert_ne!(row["status"], "unreachable", "{row}");
            assert_ne!(row["kind"], "replacement", "{row}");
            // A row the cut search reached is one the full search reaches the same way.
            if row["status"] == "reached" {
                let same = f["rows"].as_array().expect("rows").iter().any(|r| {
                    r["values"] == row["values"]
                        && r["outcome"] == row["outcome"]
                        && r["trace"] == row["trace"]
                });
                assert!(same, "{row}");
            }
        }
    }
    assert!(not_reached > 0, "the cut search should leave MUMCUT points open");
}

#[test]
fn cover_requires_pins_cases_and_keeps_existing_ones() {
    let dir = tempfile::tempdir().expect("a temporary directory").keep().join("cases");
    let out = dir.to_str().expect("a path");
    let args = ["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "guards"];
    let pin = |extra: &[&str]| {
        let mut all = args.to_vec();
        all.extend_from_slice(&["--pin", out]);
        all.extend_from_slice(extra);
        spock(&all)
    };
    let first = pin(&[]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let case: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("phase1b.guard1.json")).expect("a case"),
    )
    .expect("JSON");
    // Inputs only: a 1a in ballot 0, a1's promise, then the same promise again.
    assert_eq!(
        case,
        json!([
            { "action": "State::phase1a", "args": [0] },
            { "action": "State::phase1b", "args": ["a1"] },
            { "action": "State::phase1b", "args": ["a1"] },
        ])
    );
    assert_eq!(pin(&[]).code, 0, "an identical rerun keeps the cases");
    std::fs::write(dir.join("phase1a.json"), "[]\n").expect("write");
    let changed = pin(&[]);
    assert_ne!(changed.code, 0);
    assert!(changed.stderr.contains("phase1a.json"), "{}", changed.stderr);
    assert_eq!(std::fs::read_to_string(dir.join("phase1a.json")).expect("kept"), "[]\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cover_guards_tells_a_spent_budget_from_an_unreachable_goal() {
    let (code, report) = json(&[
        "check",
        "specs/paxos.spock",
        "--model",
        "three_acceptors",
        "--cover",
        "guards",
        "--max-distinct",
        "3",
    ]);
    assert_ne!(code, 0, "{report}");
    let coverage = &report["coverage"];
    assert_eq!(coverage["complete"], false, "{report}");
    assert!(coverage["unreachable"].as_array().expect("a list").is_empty());
    let outcomes: Vec<&str> = coverage["guards"]
        .as_array()
        .expect("guards")
        .iter()
        .map(|g| g["status"].as_str().expect("a status"))
        .collect();
    assert!(outcomes.contains(&"budget_exhausted"), "{outcomes:?}");
    assert!(!outcomes.contains(&"unreachable"), "{outcomes:?}");
}

#[test]
fn cover_requires_falls_back_to_short_circuit_goals_when_a_negated_require_is_undefined() {
    // `stop_smoking`'s `choose` finds a smoker only once its require holds, so negating the
    // require makes the action undefined; the goals keep only the requires before each one.
    let (code, report) = json(&["check", "specs/cigarette_smokers.spock", "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    let requires = report["coverage"]["guards"].as_array().expect("requires");
    assert!(!requires.is_empty());
    for r in requires {
        assert_eq!(r["form"], "short_circuit");
        assert!(r["probe"].is_object(), "{r}");
    }
}

#[test]
fn cover_guards_under_a_symmetry_reaches_what_the_plain_model_does_with_real_witnesses() {
    // simplified_paxos's four_replicas has `symmetry = [Replica, Value]`; `plain` is the same
    // model without it. Each goal has the same status in both, and each witness found under the
    // symmetry is a behavior of the plain model, atoms and all.
    let dir = tempfile::tempdir().expect("a temporary directory").keep();
    let spec = dir.join("simplified_paxos.spock");
    let source = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../specs/simplified_paxos.spock"),
    )
    .expect("the spec");
    std::fs::write(
        &spec,
        source + "\nmodel plain {\n    ..four_replicas;\n    symmetry = [];\n}\n",
    )
    .expect("write the spec");
    let spec = spec.to_str().expect("a UTF-8 path");
    let goals = |model: &str| {
        let (code, report) = json(&["check", spec, "--model", model, "--cover", "guards"]);
        assert_eq!(code, 0, "{report}");
        report["coverage"]["guards"].as_array().expect("guards").clone()
    };
    let (symmetric, plain) = (goals("four_replicas"), goals("plain"));
    let key =
        |g: &Value| (g["action"].to_string(), g["require"].to_string(), g["status"].to_string());
    let mut a: Vec<_> = symmetric.iter().map(key).collect();
    let mut b: Vec<_> = plain.iter().map(key).collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    assert!(a.iter().any(|(.., s)| s == "\"reached\""), "{a:?}");
    for goal in symmetric.iter().filter(|g| g["status"] == "reached") {
        let lines: String = goal["trace"]
            .as_array()
            .expect("a witness")
            .iter()
            .map(|s| {
                json!({"action": s["action"], "args": s["args"], "state": s["state"]}).to_string()
                    + "\n"
            })
            .collect();
        let trace = dir.join("witness.jsonl");
        std::fs::write(&trace, lines).expect("write the witness");
        let run = Command::new(env!("CARGO_BIN_EXE_spock"))
            .args(["trace", "--require-all-fields", "--model", "plain", spec])
            .arg(&trace)
            .output()
            .expect("spock trace runs");
        let run = Run {
            code: run.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&run.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&run.stderr).into_owned(),
        };
        assert_eq!(run.code, 0, "{goal}\n{}{}", run.stdout, run.stderr);
    }
}

#[test]
fn cover_under_a_constraint_reports_unreachable_within_it() {
    // `bounded` keeps counter <= 2: jump's step and tick's refusal at 10 lie past it, so a
    // complete search doesn't reach them, but they aren't unreachable in the model (`free`).
    let dir = tempfile::tempdir().expect("a temporary directory").keep();
    let spec = dir.join("counter.spock");
    std::fs::write(&spec, SPEC).expect("write the spec");
    let spec = spec.to_str().expect("a UTF-8 path");
    let (code, report) = json(&["check", spec, "--model", "bounded", "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    let coverage = &report["coverage"];
    assert_eq!(coverage["complete"], true, "{report}");
    assert_eq!(coverage["constrained"], true, "{report}");
    assert_eq!(coverage["unreachable"], json!([]), "{report}");
    assert_eq!(coverage["unreachable_within_constraints"], json!(["State::jump"]), "{report}");
    let status = |action: &str| {
        coverage["guards"]
            .as_array()
            .expect("guards")
            .iter()
            .find(|g| g["action"] == action)
            .map(|g| g["status"].clone())
    };
    assert_eq!(status("State::tick"), Some(json!("unreachable_within_constraints")));
    assert_eq!(status("State::jump"), Some(json!("reached")));
    let (code, report) = json(&["check", spec, "--model", "free", "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["coverage"]["constrained"], false, "{report}");
    assert!(
        report["coverage"]["guards"]
            .as_array()
            .expect("guards")
            .iter()
            .all(|g| g["status"] == "reached")
    );
    const SPEC: &str = r#"// A counter that steps by one, and an action enabled only past 3. The constraint keeps the
// search at counter <= 2, so the jump's guard holds of no state it explores.
struct State {
    counter: Int,
}

impl State {
    action init() -> State {
        State { counter: 0 }
    }

    action tick(self) -> State {
        require self.counter < 10;
        Self { counter: self.counter + 1 }
    }

    action jump(self) -> State {
        require self.counter > 3;
        Self { counter: 0 }
    }

    action next(self) -> State {
        any { self.tick(), self.jump() }
    }

    fn small(self) -> Bool {
        self.counter <= 2
    }
}

model bounded {
    init = State::init;
    next = State::next;
    constraints = [State::small];
    deadlock = false;
}

model free {
    init = State::init;
    next = State::next;
    deadlock = false;
}
"#;
}

#[test]
fn every_cover_criterion_runs_under_a_symmetry_and_constraints() {
    // A symmetry and constraints used to be refused, since they can hide a witness. A
    // symmetry hides none (each kept state is a real successor, and goals don't name atoms);
    // constraints can, so what they leave unreached is unreachable within them.
    let models =
        [("specs/paxos.spock", "one_acceptor", false), ("specs/inner_serial.spock", "mc", true)];
    for (spec, model, constrained) in models {
        for criterion in ["actions", "guards", "conditions"] {
            let (code, report) = json(&["check", spec, "--model", model, "--cover", criterion]);
            assert_eq!(code, 0, "{criterion} on {spec}: {report}");
            let coverage = &report["coverage"];
            assert!(coverage.is_object(), "{report}");
            assert_eq!(coverage["constrained"], constrained, "{criterion} on {spec}: {report}");
            if constrained {
                assert_eq!(coverage["unreachable"], json!([]), "{report}");
            }
        }
    }
}

/// The inputs a goal's witness replays: the trace's steps, and a guard's probe.
fn inputs(goal: &Value) -> Vec<Value> {
    let mut steps: Vec<Value> = goal["trace"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["action"].is_string())
        .map(|s| json!({ "action": s["action"], "args": s["args"] }))
        .collect();
    if goal["probe"].is_object() {
        steps.push(goal["probe"].clone());
    }
    steps
}

#[test]
fn a_spent_budget_bounds_every_missing_witness_by_the_depth_searched() {
    // `--max-distinct` stops only between BFS levels, so a goal the budget didn't reach has
    // no witness of `searched_depth` inputs or fewer, and one it did reach has the witness a
    // full search finds.
    let args = ["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "guards"];
    let (code, full) = json(&args);
    assert_eq!(code, 0, "{full}");
    let goals = |r: &Value| -> Vec<Value> {
        let c = &r["coverage"];
        let mut all: Vec<Value> = c["actions"].as_array().expect("actions").clone();
        all.extend(c["guards"].as_array().expect("guards").iter().cloned());
        all
    };
    let key = |g: &Value| format!("{}/{}/{}", g["action"], g["require"], g["part"]);
    let full: Vec<Value> = goals(&full);
    for cap in ["3", "30", "300"] {
        let (code, cut) = json(&[&args[..], &["--max-distinct", cap]].concat());
        assert_ne!(code, 0, "{cut}");
        let depth = cut["depth"].as_u64().expect("a depth") as usize;
        let mut missed = 0;
        for g in cut["coverage"]["guards"].as_array().expect("guards") {
            let whole = full.iter().find(|f| key(f) == key(g)).expect("the same goal");
            match g["status"].as_str() {
                Some("reached") => assert_eq!(inputs(g), inputs(whole), "cap {cap}: {g}"),
                Some("budget_exhausted") => {
                    missed += 1;
                    assert_eq!(g["searched_depth"].as_u64(), Some(depth as u64), "{g}");
                    assert!(inputs(whole).len() > depth, "cap {cap}: {whole}");
                }
                other => panic!("cap {cap}: {other:?} in {g}"),
            }
        }
        for a in cut["coverage"]["actions"].as_array().expect("actions") {
            let whole = full.iter().find(|f| key(f) == key(a)).expect("the same action");
            assert_eq!(inputs(a), inputs(whole), "cap {cap}: {a}");
        }
        assert!(missed > 0, "cap {cap} should leave a guard unreached");
        // The text says the same bound.
        let run = spock(&[&args[..], &["--max-distinct", cap]].concat());
        let bound = format!("no witness of {depth} inputs or fewer");
        assert!(run.stdout.contains(&bound), "{}", run.stdout);
    }
}

#[test]
fn a_spent_budget_reports_the_same_on_any_number_of_workers() {
    let run = |workers: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_spock"))
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args(["check", "specs/paxos.spock", "--model", "three_acceptors"])
            .args(["--cover", "guards", "--max-distinct", "30", "--json", "--no-cache"])
            .args(["--workers", workers])
            .output()
            .expect("spock runs");
        let mut report: Value = serde_json::from_slice(&output.stdout).expect("a report");
        report.as_object_mut().expect("an object").remove("seconds");
        report["coverage"].as_object_mut().expect("coverage").remove("seconds");
        report
    };
    assert_eq!(run("1"), run("4"));
}

#[test]
fn pinning_after_a_spent_budget_then_topping_up_equals_one_full_pin() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let (cut, full) = (root.path().join("cut"), root.path().join("full"));
    let args = ["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "guards"];
    let pin = |dir: &std::path::Path, extra: &[&str]| {
        let mut all = args.to_vec();
        all.extend_from_slice(&["--pin", dir.to_str().expect("a path")]);
        all.extend_from_slice(extra);
        spock(&all)
    };
    let first = pin(&cut, &["--max-distinct", "30"]);
    assert_ne!(first.code, 0, "{}", first.stderr);
    assert!(first.stderr.contains("not reached within the budget"), "{}", first.stderr);
    let written = std::fs::read_dir(&cut).expect("cases").count();
    assert!(written > 0);
    // The JSON says what --pin did: here every case is already there.
    let (code, report) = json(
        &[&args[..], &["--pin", cut.to_str().expect("a path"), "--max-distinct", "30"]].concat(),
    );
    assert_ne!(code, 0, "{report}");
    let pins = &report["coverage"]["pins"];
    assert_eq!(pins["written"].as_array().expect("written").len(), 0, "{pins}");
    assert_eq!(pins["identical"].as_array().expect("identical").len(), written, "{pins}");
    assert!(pins["conflicts"].as_array().expect("conflicts").is_empty(), "{pins}");
    // A full run adds the rest and keeps what the cut run wrote.
    assert_eq!(pin(&cut, &[]).code, 0);
    assert_eq!(pin(&full, &[]).code, 0);
    let files = |dir: &std::path::Path| {
        let mut all: Vec<(String, String)> = std::fs::read_dir(dir)
            .expect("cases")
            .map(|e| {
                let e = e.expect("an entry");
                let name = e.file_name().to_string_lossy().into_owned();
                (name, std::fs::read_to_string(e.path()).expect("a case"))
            })
            .collect();
        all.sort();
        all
    };
    assert!(files(&cut).len() > written);
    assert_eq!(files(&cut), files(&full));
}

#[test]
fn a_budget_that_hides_a_short_circuit_fallback_pins_no_conflicting_case() {
    // `stop`'s third require divides by zero at x == 4, five steps in. A search the budget
    // stops before then keeps unique-cause goals; a full one falls back to short-circuit
    // goals. The two are different goals with different cases, so neither replaces the other.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let spec = dir.path().join("deep.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { x: 0..=6, done: Bool }
        impl State {
            action init() -> State { State { x: 0, done: false } }
            action inc(self) -> State {
                require self.x < 6;
                State { ..self, x: self.x + 1 }
            }
            action stop(self) -> State {
                require self.x >= 2;
                require self.x != 4;
                require 10 / (4 - self.x) > 2;
                State { ..self, done: true }
            }
            action next(self) -> State { any { self.inc(), self.stop() } }
        }
        model deep { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let cases = dir.path().join("cases");
    let pin = |extra: &[&str]| {
        let mut all = vec!["check", spec.to_str().unwrap(), "--cover", "guards"];
        all.extend_from_slice(&["--pin", cases.to_str().unwrap()]);
        all.extend_from_slice(extra);
        spock(&all)
    };
    let cut = pin(&["--max-distinct", "3"]);
    assert_ne!(cut.code, 0, "{}", cut.stderr);
    assert!(cases.join("stop.guard1.json").exists(), "{}", cut.stderr);
    let full = pin(&[]);
    assert_eq!(full.code, 0, "{}", full.stderr);
    assert!(cases.join("stop.guard1.short.json").exists(), "{}", full.stderr);
    let names: Vec<String> = std::fs::read_dir(&cases)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
}

const VALUES: &str = r#"
    type Mode = | Idle | Busy
    struct State { x: 0..=3, m: Mode, log: Int }
    impl State {
        action init() -> State { State { x: 0, m: Idle, log: 0 } }
        action bump(self) -> State {
            require self.x < 3;
            State { ..self, x: self.x + 1 }
        }
        action take(self, n: 0..=1) -> State {
            let s = self.x + n;
            let busy = s > 2;
            require s <= 3;
            State { ..self, log: s, m: if busy { Busy } else { Idle } }
        }
        action next(self) -> State { any { self.bump(), any n in 0..=1 { self.take(n) } } }
    }
    model m { init = State::init; next = State::next; deadlock = false; }
"#;

/// Each value of a `let` gets the shortest behavior to a state where the action computes
/// it and is taken; a value only a refused input computes has none.
#[test]
fn cover_values_finds_a_state_for_each_value_of_a_let() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("values.spock");
    std::fs::write(&spec, VALUES).unwrap();
    let (code, report) = json(&["check", spec.to_str().unwrap(), "--cover", "values"]);
    assert_eq!(code, 0, "{report}");
    let values: Vec<(&str, &str, &str, usize)> = report["coverage"]["values"]
        .as_array()
        .expect("values")
        .iter()
        .map(|v| {
            (
                v["let"].as_str().unwrap(),
                v["value"].as_str().unwrap(),
                v["status"].as_str().unwrap(),
                v["trace"].as_array().map_or(0, |t| t.len()),
            )
        })
        .collect();
    assert_eq!(
        values,
        [
            ("s", "0", "reached", 1),
            ("s", "1", "reached", 1),
            ("s", "2", "reached", 2),
            ("s", "3", "reached", 3),
            // Only x == 3, n == 1 computes 4, and `require s <= 3` refuses it.
            ("s", "4", "unreachable", 0),
            ("busy", "false", "reached", 1),
            ("busy", "true", "reached", 3),
        ],
        "{report}"
    );
    assert_eq!(
        report["coverage"]["values"][3]["input"],
        json!({"action": "State::take", "args": [1]})
    );
    assert_eq!(report["coverage"]["searches"], json!(2));
    // The coverage's time counts both searches; `seconds` only the model's own.
    let (cover, model) = (&report["coverage"]["seconds"], &report["seconds"]);
    assert!(cover.as_f64().unwrap() >= model.as_f64().unwrap(), "{cover} vs {model}");
}

/// `--cover all` finds every family's goals in one more search, and each family's goals are
/// the ones its own `--cover` gives; the cases pin under one folder.
#[test]
fn cover_all_is_each_family_in_one_search() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("values.spock");
    std::fs::write(&spec, VALUES).unwrap();
    let spec = spec.to_str().unwrap();
    let (code, all) = json(&["check", spec, "--cover", "all"]);
    assert_eq!(code, 0, "{all}");
    assert_eq!(all["coverage"]["searches"], json!(2), "{all}");
    for family in ["guards", "conditions", "writes", "values"] {
        let (_, one) = json(&["check", spec, "--cover", family]);
        assert_eq!(all["coverage"][family], one["coverage"][family], "{family}");
        assert_eq!(all["coverage"]["actions"], one["coverage"]["actions"], "{family}");
    }
    let (_, listed) = json(&["check", spec, "--cover", "guards,values"]);
    assert_eq!(listed["coverage"]["guards"], all["coverage"]["guards"]);
    assert_eq!(listed["coverage"]["values"], all["coverage"]["values"]);
    assert!(listed["coverage"].get("writes").is_none(), "{listed}");

    let pins = dir.path().join("pins");
    let run = spock(&["check", spec, "--cover", "all", "--pin", pins.to_str().unwrap()]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let mut names: Vec<String> = std::fs::read_dir(&pins)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains(".value.") || n.contains(".guard"))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "bump.guard1.json",
            "take.guard1.json",
            "take.value.busy.false.json",
            "take.value.busy.true.json",
            "take.value.s.0.json",
            "take.value.s.1.json",
            "take.value.s.2.json",
            "take.value.s.3.json",
        ]
    );
    let case: Value =
        serde_json::from_str(&std::fs::read_to_string(pins.join("take.value.s.3.json")).unwrap())
            .unwrap();
    assert_eq!(
        case,
        json!([
            {"action": "State::bump", "args": []},
            {"action": "State::bump", "args": []},
            {"action": "State::take", "args": [1]},
        ])
    );
}

/// A guard goal undefined past its failing require (`head` of an empty queue) stops the
/// combined search; it searches again with the short-circuit guards, the goals that
/// `--cover guards` alone gives, not once per family.
#[test]
fn cover_all_takes_each_familys_fallback_in_the_one_search() {
    let (code, all) = json(&["check", "specs/fifo.spock", "--cover", "all"]);
    assert_eq!(code, 0, "{all}");
    let searches = all["coverage"]["searches"].as_u64().unwrap();
    assert!((3..=4).contains(&searches), "{searches}");
    for family in ["guards", "conditions", "writes"] {
        let (_, one) = json(&["check", "specs/fifo.spock", "--cover", family]);
        assert_eq!(all["coverage"][family], one["coverage"][family], "{family}");
    }
    assert!(
        all["coverage"]["guards"].as_array().unwrap().iter().any(|g| g["form"] == "short_circuit"),
        "{all}"
    );
}
