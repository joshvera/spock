//! `spock check` as people and the oracle run it: its text, its JSON report (RFD0003) and its
//! raw exit codes (TLC's). Suite expectation semantics are exercised in suites.rs.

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
        // `spock cases check` grades nothing: only `spock check` takes `--ignore-expect`.
        .args(if args.first() == Some(&"check") { &["--ignore-expect"][..] } else { &[] })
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
    let (code, report) = json(&["check", "crates/spock/tests/fixtures/errors.spock"]);
    assert_eq!(code, 150);
    assert_eq!(report["outcome"]["kind"], "error");
    assert_eq!(report["outcome"]["location"]["file"], "crates/spock/tests/fixtures/errors.spock");
    let run = spock(&["check", "specs/no_such.spock"]);
    assert_eq!(run.code, 150);
    assert!(run.stderr.contains("specs/no_such.spock: "), "{}", run.stderr);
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

/// `SPOCK_PACK=0` changes the report's `seen_set`, so a run without packing must not print a
/// packed run's cached report (found by redteam/engine/cache_fuzz.py).
#[test]
fn a_run_without_packing_is_not_answered_by_a_packed_runs_report() {
    let dir = tempfile::tempdir().unwrap();
    let run = |pack: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_spock"));
        command
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args(["check", "specs/die_hard.spock", "--json", "--workers", "2", "--cache-dir"])
            .arg(dir.path())
            .env_remove("SPOCK_PACK");
        if let Some(pack) = pack {
            command.env("SPOCK_PACK", pack);
        }
        let output = command.output().expect("spock runs");
        let report: Value = serde_json::from_slice(&output.stdout).expect("a JSON report");
        (report["seen_set"].clone(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    let (packed, _) = run(None);
    assert_eq!(packed, "packed");
    let (plain, stderr) = run(Some("0"));
    assert_eq!(plain, "plain", "{stderr}");
    let (again, stderr) = run(Some("0"));
    assert_eq!(again, "plain");
    assert!(stderr.contains("answered from the cache"), "{stderr}");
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
    let cases = dir.path().join("cases");
    let (code, report) = json(&[
        "check",
        spec.to_str().unwrap(),
        "--cover",
        "writes",
        "--cases",
        cases.to_str().unwrap(),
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
    let min = json!({"expression": "self.seen.max()", "with": "min"});
    let case = case_inputs(&cases, "write", "State::pick", Some(&min));
    assert_eq!(
        case,
        Some(json!([
            {"action": "State::add", "args": [1], "expect": "taken"},
            {"action": "State::add", "args": [2], "expect": "taken"},
            {"action": "State::pick", "args": [], "expect": "taken"},
        ]))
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
            // Writes `s`, so its initial value isn't always its value.
            action drain(self) -> State {
                require self.n == 3;
                State { ..self, s: {}, n: 0 }
            }
            action next(self) -> State { any { self.count(), self.drain() } }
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
fn cover_guards_writes_cases_and_keeps_existing_ones() {
    let dir = tempfile::tempdir().expect("a temporary directory").keep().join("cases");
    let out = dir.to_str().expect("a path");
    let args = ["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "guards"];
    let write = |extra: &[&str]| {
        let mut all = args.to_vec();
        all.extend_from_slice(&["--cases", out]);
        all.extend_from_slice(extra);
        spock(&all)
    };
    let first = write(&[]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    // Inputs only: a 1a in ballot 0, a1's promise, then the same promise again, refused.
    assert_eq!(
        case_inputs(&dir, "guard", "State::phase1b", None),
        Some(json!([
            { "action": "State::phase1a", "args": [0], "expect": "taken" },
            { "action": "State::phase1b", "args": ["a1"], "expect": "taken" },
            { "action": "State::phase1b", "args": ["a1"], "expect": "refused" },
        ]))
    );
    assert_eq!(write(&[]).code, 0, "an identical rerun keeps the cases");
    let checked = spock(&["cases", "check", out]);
    assert_eq!(checked.code, 0, "{}{}", checked.stdout, checked.stderr);
    // A case whose goal now gives other inputs is kept, and the run exits 21.
    let id = manifest_goal(&dir, "action", "State::phase1a", None).expect("a goal")["id"]
        .as_str()
        .expect("an id")
        .to_string();
    let path = dir.join(format!("{id}.json"));
    let mut case: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    case["inputs"] = json!([]);
    let text = serde_json::to_string_pretty(&case).unwrap();
    std::fs::write(&path, &text).expect("write");
    let changed = write(&[]);
    assert_eq!(changed.code, 21);
    assert!(changed.stderr.contains(&format!("{id}.json")), "{}", changed.stderr);
    assert_eq!(std::fs::read_to_string(&path).expect("kept"), text);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cases_check_says_which_input_the_spec_now_takes_differently() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("dial.spock");
    let source = r#"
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
        "#;
    std::fs::write(&spec, source).unwrap();
    let cases = dir.path().join("cases");
    let (s, c) = (spec.to_str().unwrap(), cases.to_str().unwrap());
    let run = spock(&["check", s, "--cover", "guards,conditions", "--cases", c]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let (code, agree) = json(&["cases", "check", c]);
    assert_eq!(code, 0, "{agree}");
    assert!(agree["conflicts"].as_array().unwrap().is_empty(), "{agree}");
    // x == 1 no longer lets stop through: the row where it decided alone now conflicts.
    std::fs::write(&spec, source.replace("self.x == 0 || self.x == 1", "self.x == 0")).unwrap();
    let (code, report) = json(&["cases", "check", c]);
    assert_eq!(code, 21, "{report}");
    let conflicts = report["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "{report}");
    assert!(conflicts[0]["why"].as_str().unwrap().contains("the model refuses it"), "{report}");
}

#[test]
fn cases_check_refuses_a_case_file_it_cannot_trust() {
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
                require self.x == 1;
                State { ..self, done: true }
            }
            action next(self) -> State { any { self.turn(), self.stop() } }
        }
        model dial { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let cases = dir.path().join("cases");
    let (s, c) = (spec.to_str().unwrap(), cases.to_str().unwrap());
    let run = spock(&["check", s, "--cover", "guards", "--cases", c]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let manifest_path = cases.join("goals.json");
    let manifest_text = std::fs::read_to_string(&manifest_path).unwrap();
    let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
    let id = manifest["goals"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|g| g["case"].as_str().map(str::to_string))
        .expect("a goal with a case");
    let path = cases.join(&id);
    let original = std::fs::read_to_string(&path).unwrap();
    let case: Value = serde_json::from_str(&original).unwrap();
    type Edit = Box<dyn Fn(&mut Value)>;
    let edits: Vec<(&str, Edit)> = vec![
        ("version 99", Box::new(|c| c["version"] = json!(99))),
        ("no inputs", Box::new(|c| c["inputs"] = json!([]))),
        (
            "inputs missing",
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("inputs");
            }),
        ),
        ("unknown key", Box::new(|c| c["extra"] = json!(true))),
        ("unknown expect", Box::new(|c| c["inputs"][0]["expect"] = json!("maybe"))),
        (
            "input missing args",
            Box::new(|c| {
                c["inputs"][0].as_object_mut().unwrap().remove("args");
            }),
        ),
        ("other model", Box::new(|c| c["model"] = json!("other"))),
        ("other spec", Box::new(|c| c["spec"] = json!("other.spock"))),
    ];
    for (what, edit) in &edits {
        let mut bad = case.clone();
        edit(&mut bad);
        std::fs::write(&path, serde_json::to_string_pretty(&bad).unwrap()).unwrap();
        let checked = spock(&["cases", "check", c]);
        assert_eq!(checked.code, 150, "{what}: {}{}", checked.stdout, checked.stderr);
        assert!(checked.stderr.contains(&id), "{what}: {}", checked.stderr);
        assert!(!checked.stderr.contains("Some("), "{what}: {}", checked.stderr);
    }
    std::fs::write(&path, &original).unwrap();
    let mut bad = manifest.clone();
    bad["version"] = json!(99);
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&bad).unwrap()).unwrap();
    let checked = spock(&["cases", "check", c]);
    assert_eq!(checked.code, 150, "{}", checked.stderr);
    assert!(checked.stderr.contains("version 99"), "{}", checked.stderr);
    std::fs::write(&manifest_path, &manifest_text).unwrap();
    assert_eq!(spock(&["cases", "check", c]).code, 0);
}

#[test]
fn cover_guards_gives_goals_to_the_requires_of_actions_reached_by_tail_calls() {
    // `next` binds only `process`, which calls `step`, which calls `mv`: a trace names the
    // step `mv`, so `mv`'s require is a guard of an input as much as `step`'s is. Found by
    // redteam/testgen/graph_fuzz.py: they had no goal, and no word in the report.
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("calls.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { x: 0..=4 }
        impl State {
            action init() -> State { State { x: 0 } }
            action mv(self, v: 0..=4) -> State {
                require v != 2;
                State { x: v }
            }
            action step(self) -> State {
                require self.x < 4;
                self.mv(self.x + 1)
            }
            action process(self) -> State { any { self.step() } }
            action next(self) -> State { self.process() }
        }
        model calls { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let (code, report) = json(&["check", spec.to_str().unwrap(), "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    let goals: Vec<(&str, &str, &str, Value, usize)> = report["coverage"]["guards"]
        .as_array()
        .expect("guards")
        .iter()
        .map(|g| {
            (
                g["action"].as_str().unwrap(),
                g["condition"].as_str().unwrap(),
                g["status"].as_str().unwrap(),
                g["probe"].clone(),
                g["trace"].as_array().map_or(0, |t| t.len() - 1),
            )
        })
        .collect();
    // `mv(2)` from x = 1, one step in; `step` refused at x = 4 is unreachable, since `mv`
    // never takes 2.
    assert_eq!(
        goals,
        [
            ("State::mv", "v != 2", "reached", json!({"action": "State::mv", "args": [2]}), 1),
            ("State::step", "self.x < 4", "unreachable", Value::Null, 0),
        ]
    );
    // A PlusCal port: `next` binds `process`, whose labels hold every require.
    let (code, report) =
        json(&["check", "specs/dijkstra_mutex.spock", "--model", "three", "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    let guards = report["coverage"]["guards"].as_array().expect("guards");
    assert_eq!(guards.len(), 13, "{guards:?}");
    assert!(guards.iter().all(|g| g["status"] == "reached"), "{guards:?}");
}

#[test]
fn inserting_a_require_keeps_every_other_goal_id() {
    // Review finding 8: guard pins were named by place, so a require inserted first renamed
    // every later one. Ids digest the goal's own text, so the old goals keep theirs.
    let dir = tempfile::tempdir().unwrap();
    let source = |extra: &str| {
        format!(
            r#"
            struct State {{ x: 0..=3, on: Bool }}
            impl State {{
                action init() -> State {{ State {{ x: 0, on: false }} }}
                action up(self) -> State {{
                    {extra}
                    require self.on;
                    require self.x < 3;
                    State {{ ..self, x: self.x + 1 }}
                }}
                action flip(self) -> State {{ State {{ ..self, on: !self.on }} }}
                action next(self) -> State {{ any {{ self.up(), self.flip() }} }}
            }}
            model m {{ init = State::init; next = State::next; deadlock = false; }}
            "#
        )
    };
    let ids = |text: String| {
        let spec = dir.path().join("m.spock");
        std::fs::write(&spec, text).unwrap();
        let (code, report) = json(&["check", spec.to_str().unwrap(), "--cover", "guards"]);
        assert_eq!(code, 0, "{report}");
        report["coverage"]["guards"]
            .as_array()
            .expect("guards")
            .iter()
            .map(|g| (g["condition"].as_str().unwrap().to_string(), g["id"].clone()))
            .collect::<Vec<_>>()
    };
    let before = ids(source(""));
    let after = ids(source("require self.x >= 0;"));
    assert_eq!(after.len(), before.len() + 1, "{after:?}");
    for goal in &before {
        assert!(after.contains(goal), "{goal:?} lost its id: {after:?}");
    }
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
fn a_guard_whose_unique_cause_goal_is_undefined_takes_its_short_circuit_witness() {
    // `stop_smoking`'s `choose` finds a smoker only once its require holds, so negating the
    // require makes the rest of the action undefined: its goal keeps only the requires before
    // it. `start_smoking`'s require is defined either way and keeps its unique-cause goal.
    let (code, report) = json(&["check", "specs/cigarette_smokers.spock", "--cover", "guards"]);
    assert_eq!(code, 0, "{report}");
    let requires = report["coverage"]["guards"].as_array().expect("requires");
    let form = |action: &str| {
        let goal = requires.iter().find(|r| r["action"] == action).expect("a goal");
        assert!(goal["probe"].is_object(), "{goal}");
        goal["form"].clone()
    };
    assert_eq!(form("State::stop_smoking"), "short_circuit", "{report}");
    assert_eq!(form("State::start_smoking"), "unique_cause", "{report}");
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
fn cases_after_a_spent_budget_then_topping_up_equal_one_full_run() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let (cut, full) = (root.path().join("cut"), root.path().join("full"));
    let args = ["check", "specs/paxos.spock", "--model", "three_acceptors", "--cover", "guards"];
    let pin = |dir: &std::path::Path, extra: &[&str]| {
        let mut all = args.to_vec();
        all.extend_from_slice(&["--cases", dir.to_str().expect("a path")]);
        all.extend_from_slice(extra);
        spock(&all)
    };
    let first = pin(&cut, &["--max-distinct", "30"]);
    assert_ne!(first.code, 0, "{}", first.stderr);
    assert!(first.stderr.contains("not reached within the budget"), "{}", first.stderr);
    let written = std::fs::read_dir(&cut).expect("cases").count();
    assert!(written > 0);
    // The JSON says what --cases did: here every case is already there.
    let (code, report) = json(
        &[&args[..], &["--cases", cut.to_str().expect("a path"), "--max-distinct", "30"]].concat(),
    );
    assert_ne!(code, 0, "{report}");
    let pins = &report["coverage"]["cases"];
    // The files the cut run wrote are its cases and the manifest.
    assert_eq!(pins["written"].as_array().expect("written").len(), 0, "{pins}");
    assert_eq!(pins["identical"].as_array().expect("identical").len(), written - 1, "{pins}");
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
fn a_budget_that_hides_a_short_circuit_fallback_writes_no_conflicting_case() {
    // `stop`'s third require divides by zero at x == 4, five steps in, so require 2 has no
    // unique-cause witness and a full search falls back to its short-circuit one. A search
    // the budget stops never falls back, since a larger budget might reach the unique-cause
    // goal: its cases are ones a full run writes too.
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
        all.extend_from_slice(&["--cases", cases.to_str().unwrap()]);
        all.extend_from_slice(extra);
        spock(&all)
    };
    let guard = |describes: &str| {
        let describes = json!(describes);
        case_inputs(&cases, "guard", "State::stop", Some(&describes))
    };
    let cut = pin(&["--max-distinct", "3"]);
    assert_ne!(cut.code, 0, "{}", cut.stderr);
    assert!(guard("self.x >= 2").is_some(), "{}", cut.stderr);
    assert!(guard("self.x != 4").is_none(), "{}", cut.stderr);
    let full = pin(&[]);
    assert_eq!(full.code, 0, "{}", full.stderr);
    assert!(guard("self.x != 4").is_some(), "{}", full.stderr);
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

/// A list of families finds every family's goals in one more search, and each family's
/// goals are the ones its own `--cover` gives; the cases pin under one folder.
#[test]
fn a_cover_list_is_each_family_in_one_search() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("values.spock");
    std::fs::write(&spec, VALUES).unwrap();
    let spec = spec.to_str().unwrap();
    let every = "guards,conditions,writes";
    let (code, all) = json(&["check", spec, "--cover", every]);
    assert_eq!(code, 0, "{all}");
    assert_eq!(all["coverage"]["searches"], json!(2), "{all}");
    // The coverage's time counts both searches; `seconds` only the model's own.
    let (cover, model) = (&all["coverage"]["seconds"], &all["seconds"]);
    assert!(cover.as_f64().unwrap() >= model.as_f64().unwrap(), "{cover} vs {model}");
    for family in ["guards", "conditions", "writes"] {
        let (_, one) = json(&["check", spec, "--cover", family]);
        assert_eq!(all["coverage"][family], one["coverage"][family], "{family}");
        assert_eq!(all["coverage"]["actions"], one["coverage"]["actions"], "{family}");
    }
    let (_, listed) = json(&["check", spec, "--cover", "guards,conditions"]);
    assert_eq!(listed["coverage"]["guards"], all["coverage"]["guards"]);
    assert!(listed["coverage"].get("writes").is_none(), "{listed}");

    let cases = dir.path().join("cases");
    let run = spock(&["check", spec, "--cover", every, "--cases", cases.to_str().unwrap()]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    // The manifest lists every family's goals, each guard with its case.
    for action in ["State::bump", "State::take"] {
        assert!(case_inputs(&cases, "guard", action, None).is_some(), "{action}");
    }
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(cases.join("goals.json")).unwrap()).unwrap();
    let families: std::collections::BTreeSet<&str> = manifest["goals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["family"].as_str().unwrap())
        .collect();
    assert_eq!(families.into_iter().collect::<Vec<_>>(), ["action", "guard", "write"]);
}

/// `--cover values` and `--cover all` left the trunk (on branch `exp/cover-values`).
#[test]
fn cover_values_and_all_are_not_families() {
    for gone in ["values", "all", "guards,values"] {
        let run = spock(&["check", "specs/fifo.spock", "--cover", gone]);
        assert_eq!(run.code, 2, "--cover {gone}: {}", run.stderr);
    }
}

/// A guard goal whose action is undefined past its failing require (`head` of an empty queue)
/// is still the unique-cause goal: only whether the action would have a successor is asked,
/// and no goal stops the one search, whatever the families.
#[test]
fn a_cover_list_needs_no_fallback_search() {
    let (code, all) = json(&["check", "specs/fifo.spock", "--cover", "guards,conditions,writes"]);
    assert_eq!(code, 0, "{all}");
    assert_eq!(all["coverage"]["searches"], json!(2), "{all}");
    for family in ["guards", "conditions", "writes"] {
        let (_, one) = json(&["check", "specs/fifo.spock", "--cover", family]);
        assert_eq!(all["coverage"][family], one["coverage"][family], "{family}");
    }
    let guards = all["coverage"]["guards"].as_array().unwrap();
    assert!(
        guards.iter().all(|g| g["form"] == "unique_cause" && g["status"] == "reached"),
        "{all}"
    );
}

#[test]
fn an_error_says_whether_a_value_was_undefined_or_a_limit_was_hit() {
    let path = "crates/spock/tests/fixtures/causes.spock";
    for (model, cause) in [("undefined", "undefined"), ("limit", "limit")] {
        let (code, report) = json(&["check", path, "--model", model, "--no-cache"]);
        assert_eq!(code, 150, "{model}: {report}");
        assert_eq!(report["outcome"]["kind"], "error", "{model}: {report}");
        assert_eq!(report["outcome"]["cause"], cause, "{model}: {report}");
    }
    // A search cut short by its budget is neither an answer nor an error in the spec.
    let (code, report) =
        json(&["check", path, "--model", "budget", "--max-distinct", "5", "--no-cache"]);
    assert_eq!(code, 20, "{report}");
    assert_eq!(report["outcome"]["cause"], "budget", "{report}");
}

/// The first goal the manifest in `dir` lists with `family` and `action` (and describing
/// `describes`, if given).
fn manifest_goal(
    dir: &std::path::Path,
    family: &str,
    action: &str,
    describes: Option<&Value>,
) -> Option<Value> {
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("goals.json")).ok()?).ok()?;
    manifest["goals"]
        .as_array()?
        .iter()
        .find(|g| {
            g["family"] == family
                && g["action"] == action
                && describes.is_none_or(|d| g["describes"] == *d)
        })
        .cloned()
}

/// The inputs of the case `--cases dir` wrote for [`manifest_goal`], if it has one.
fn case_inputs(
    dir: &std::path::Path,
    family: &str,
    action: &str,
    describes: Option<&Value>,
) -> Option<Value> {
    let goal = manifest_goal(dir, family, action, describes)?;
    let name = goal["case"].as_str()?;
    let case: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(name)).ok()?).ok()?;
    Some(case["inputs"].clone())
}

#[test]
fn a_decision_over_the_row_cap_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("wide.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { x: 0..=7, done: Bool }
        impl State {
            action init() -> State { State { x: 0, done: false } }
            action turn(self) -> State { State { ..self, x: (self.x + 1) % 8 } }
            action stop(self) -> State {
                require self.x == 0 || self.x == 1 || self.x == 2 || self.x == 3
                    || self.x == 4 || self.x == 5 || self.x == 6;
                State { ..self, done: true }
            }
            action next(self) -> State { any { self.turn(), self.stop() } }
        }
        model wide { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let (code, report) = json(&["check", spec.to_str().unwrap(), "--cover", "conditions"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        report["coverage"]["truncated"],
        json!([{"family": "conditions", "action": "State::stop", "require": 1, "part": null,
                "conditions": 7, "cap": 6}]),
        "{report}"
    );
    let run = spock(&["check", spec.to_str().unwrap(), "--cover", "conditions"]);
    assert!(run.stdout.contains("over the cap of 6"), "{}", run.stdout);
    let (_, plain) = json(&["check", spec.to_str().unwrap(), "--cover", "guards"]);
    assert_eq!(plain["coverage"]["truncated"], json!([]), "{plain}");
}

#[test]
fn cases_check_takes_an_input_named_by_the_action_that_tail_calls() {
    // `add` and `clear` both step through `set`: a trace names the step `set`, but a driver
    // calls `add`, so a case says `add`, and its guard's probe is `add` too.
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("tail.spock");
    std::fs::write(
        &spec,
        r#"
        struct State { x: 0..=3 }
        impl State {
            action init() -> State { State { x: 0 } }
            action set(self, v: 0..=3) -> State { State { x: v } }
            action add(self) -> State {
                require self.x < 3;
                self.set(self.x + 1)
            }
            action clear(self) -> State {
                require self.x > 0;
                self.set(0)
            }
            action next(self) -> State { any { self.add(), self.clear() } }
        }
        model tail { init = State::init; next = State::next; deadlock = false; }
        "#,
    )
    .unwrap();
    let cases = dir.path().join("cases");
    let (s, c) = (spec.to_str().unwrap(), cases.to_str().unwrap());
    let run = spock(&["check", s, "--cover", "guards", "--cases", c]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let add = case_inputs(&cases, "guard", "State::add", None).expect("a case for add's guard");
    assert_eq!(add.as_array().unwrap().last().unwrap()["action"], "State::add", "{add}");
    let (code, report) = json(&["cases", "check", c]);
    assert_eq!(code, 0, "{report}");
    // Every case agrees whether it names `add` or `set`.
    let path = cases.join(format!(
        "{}.json",
        manifest_goal(&cases, "guard", "State::add", None).unwrap()["id"].as_str().unwrap()
    ));
    let mut case: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    case["inputs"] = json!([
        {"action": "State::add", "args": [], "expect": "taken"},
        {"action": "State::set", "args": [2], "expect": "taken"},
        {"action": "State::add", "args": [], "expect": "taken"},
        {"action": "State::add", "args": [], "expect": "refused"},
    ]);
    std::fs::write(&path, case.to_string()).unwrap();
    let (code, report) = json(&["cases", "check", c]);
    assert_eq!(code, 0, "{report}");
}

#[test]
fn cover_searches_guards_but_not_conditions_or_writes_under_step_constraints() {
    // F0005: a guard goal's input is refused, so it takes no step a step constraint could
    // exclude, and its prefix is a path the bounded search explored. Condition and write goals
    // whose input is taken don't check that step against the constraints yet.
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("counter.spock");
    std::fs::write(
        &path,
        "
        struct State { x: Int, y: Int }
        impl State {
            action init() -> State { State { x: 0, y: 0 } }
            action inc(self) -> State { require self.x < 2; Self { ..self, x: self.x + 1 } }
            action reset(self) -> State {
                require self.x >= 2;
                Self { ..self, x: 0, y: self.y + self.x }
            }
            action next(self) -> State { any { self.inc(), self.reset() } }
            fn no_reset(self, after: State) -> Bool { !(self.x >= 2 && after.x == 0) }
        }
        model m { init = State::init; next = State::next; deadlock = false;
                  step_constraints = [State::no_reset]; }
    ",
    )
    .expect("the spec is written");
    let cases = dir.path().join("cases");
    let (p, c) = (path.to_str().expect("a UTF-8 path"), cases.to_str().expect("a UTF-8 path"));
    let (code, report) =
        json(&["check", p, "--model", "m", "--cover", "guards,conditions,writes", "--cases", c]);
    assert_eq!(code, 0, "{report}");
    let coverage = &report["coverage"];
    assert_eq!(
        coverage["unsupported"],
        json!([
            {"family": "conditions", "reason": "step_constraints"},
            {"family": "writes", "reason": "step_constraints"},
        ])
    );
    // Each guard's refused input is found: `inc` at x = 2, `reset` below 2.
    let guards = coverage["guards"].as_array().expect("guards");
    assert!(!guards.is_empty(), "{coverage}");
    for g in guards {
        assert_eq!(g["status"], "reached", "{g}");
    }
    // `reset` is never taken within the constraints, so it is no action witness.
    assert_eq!(coverage["unreachable_within_constraints"], json!(["State::reset"]), "{coverage}");
    // Every case agrees with the model: no input the constraints exclude is expected taken.
    let checked = spock(&["cases", "check", c]);
    assert_eq!(checked.code, 0, "{}{}", checked.stdout, checked.stderr);
    for entry in std::fs::read_dir(&cases).expect("cases") {
        let path = entry.expect("an entry").path();
        if path.file_name().is_some_and(|n| n == "goals.json") {
            continue;
        }
        let case: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("a case")).expect("JSON");
        for input in case["inputs"].as_array().expect("inputs") {
            assert!(
                !(input["action"] == "State::reset" && input["expect"] == "taken"),
                "{}: {case}",
                path.display()
            );
        }
    }
}

/// A `choose` that may break the declared symmetry can make the reduced search miss a
/// violation: c2's `plain` model breaks its invariant and `sym` says ok. The JSON report says
/// the answer may be wrong (F0008, `warnings` in the checker's JSON) rather than only stderr
/// (Dec 8 review); every report carries the field, empty when there is nothing to say.
#[test]
fn a_symmetry_a_choose_may_break_is_a_warning_in_the_json_report() {
    let spec = "redteam/engine/symmetry_corpus/c2_choose_ties.spock";
    let (code, plain) = json(&["check", spec, "--model", "plain"]);
    assert_eq!((code, &plain["outcome"]["kind"]), (12, &json!("invariant")));
    assert_eq!(plain["warnings"], json!([]));
    let (code, sym) = json(&["check", spec, "--model", "sym"]);
    assert_eq!(code, 0, "F0008: the warning doesn't change the exit code");
    let warnings = sym["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 1, "{sym}");
    assert_eq!(warnings[0]["code"], "symmetry-choose");
    assert!(warnings[0]["message"].as_str().unwrap().contains("may be unsound"), "{sym}");
    assert_eq!(warnings[0]["location"]["file"], spec);
    assert!(warnings[0]["verify"].as_str().unwrap().contains("without a symmetry"), "{sym}");
}
