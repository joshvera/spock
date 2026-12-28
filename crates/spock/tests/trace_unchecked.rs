//! `spock trace` on models with properties only `spock check` decides: liveness, branching,
//! past and probability properties are listed as `unchecked` (in JSON, in text, and at a
//! session's `finish`) and the rest is checked; `--require-all-properties` fails such a run
//! with exit 16 (RFD0008, what a trace checks).

use std::io::Write as _;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// `spock trace ARGS` from the repository's root, with `stdin` as its input.
fn spock(args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(ROOT)
        .env("NO_COLOR", "1")
        .args([&["trace"][..], args].concat())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spock runs");
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    child.wait_with_output().expect("spock runs")
}

fn lines(states: &[Value]) -> String {
    states.iter().map(|s| format!("{}\n", json!({ "state": s }))).collect()
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&output.stdout)))
}

fn unchecked(pairs: &[(&str, &str)]) -> Value {
    // Each decided by `spock check` on its model.
    let entry =
        |(name, needs): &(&str, &str)| json!({"name": name, "needs": needs, "check_refuses": null});
    pairs.iter().map(entry).collect()
}

/// A run that skips sign-off, on a model whose past property says it can't: the run alone
/// refutes `always(shipped ==> once(signed))`. A trace check that listed the property as
/// unchecked and passed would call it a match, so a past property is refused (exit 150), in
/// every mode, until the check monitors past formulas.
const SKIPS_SIGNOFF: &[&str] = &["Open", "Ready", "Shipped"];

#[test]
fn a_run_that_refutes_a_past_property_never_passes() {
    let states: Vec<Value> = SKIPS_SIGNOFF.iter().map(|s| json!({ "stage": s })).collect();
    let spec = "specs/shipping_history.spock";
    let args = [spec, "-", "--model", "missing_signoff", "--json"];
    let out = spock(&args, &lines(&states));
    assert_eq!(out.status.code(), Some(150), "{}", String::from_utf8_lossy(&out.stdout));
    let got = report(&out);
    assert_eq!(got["outcome"]["kind"], "error");
    let message = got["outcome"]["message"].to_string();
    assert!(message.contains("does not check past properties"), "{message}");

    let requests: String = states
        .iter()
        .map(|s| format!("{}\n", json!({ "push": { "state": s } })))
        .chain([format!("{}\n", json!({ "finish": true }))])
        .collect();
    let session = spock(&[spec, "--session", "--model", "missing_signoff"], &requests);
    let said = String::from_utf8_lossy(&session.stdout);
    assert!(!said.contains("\"matches\""), "{said}");
    assert!(said.contains("does not check past properties"), "{said}");

    let fixture = spock(&[FIXTURE, "-", "--model", "past"], &counting());
    assert_eq!(fixture.status.code(), Some(150));
}

#[test]
fn a_branching_property_is_refused() {
    let out = spock(
        &["specs/recovery_choices.spock", "-", "--model", "recoverable", "--json"],
        &lines(&[json!({ "phase": "Pending" }), json!({ "phase": "Settled" })]),
    );
    assert_eq!(out.status.code(), Some(150), "{}", String::from_utf8_lossy(&out.stdout));
    let message = report(&out)["outcome"]["message"].to_string();
    assert!(message.contains("does not check branching properties"), "{message}");
}

#[test]
fn a_random_model_is_traced_as_a_choice_and_its_probabilities_are_unchecked() {
    let spec = "specs/retrying_delivery.spock";
    let delivered = lines(&[json!({ "status": "Waiting" }), json!({ "status": "Delivered" })]);
    let lost = lines(&[json!({ "status": "Waiting" }), json!({ "status": "Lost" })]);
    let probabilities =
        unchecked(&[("State::arrives", "probability"), ("State::has_a_chance", "probability")]);
    // Default is fail-closed on random draws (`Draws::Reject`): requires `--support-only`.
    let refused = spock(&[spec, "-", "--model", "retry", "--json"], &delivered);
    assert_eq!(refused.status.code(), Some(150));
    let out = spock(&[spec, "-", "--model", "retry", "--support-only", "--json"], &delivered);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(report(&out)["unchecked"], probabilities);
    // `retry` can't lose a message: a draw is a choice among the model's steps, not a pass.
    let out = spock(&[spec, "-", "--model", "retry", "--support-only", "--json"], &lost);
    assert_eq!(out.status.code(), Some(14));
    assert_eq!(report(&out)["unchecked"], probabilities);
    let out = spock(&[spec, "-", "--model", "may_lose", "--support-only", "--json"], &lost);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn a_session_finish_lists_unchecked_properties_and_applies_the_gate() {
    let states: Vec<Value> = (0..4).map(|x| json!({ "x": x, "y": 0 })).collect();
    let mut requests: String =
        states.iter().map(|s| format!("{}\n", json!({ "push": { "state": s } }))).collect();
    requests += &format!("{}\n", json!({ "finish": true }));
    let answers = |extra: &[&str]| -> Vec<Value> {
        let args = [&[FIXTURE, "--session", "--model", "live"][..], extra].concat();
        let out = spock(&args, &requests);
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| serde_json::from_str(l).expect("an answer"))
            .collect()
    };
    let finish = answers(&[]).pop().unwrap();
    assert_eq!(finish["outcome"]["kind"], "matches", "{finish}");
    assert_eq!(finish["unchecked"], unchecked(&[("State::live", "liveness")]));
    let finish = answers(&["--require-all-properties"]).pop().unwrap();
    assert_eq!(finish["outcome"]["kind"], "gate_failed", "{finish}");
}

#[test]
fn a_model_whose_properties_a_trace_decides_lists_none_and_passes_the_gate() {
    let dir = "crates/spock/tests/golden/trace";
    let args = [&format!("{dir}/golden.spock"), &format!("{dir}/matches.jsonl")];
    let out = spock(
        &[args[0].as_str(), args[1], "--model", "checked", "--json", "--require-all-properties"],
        "",
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(report(&out)["unchecked"], json!([]));
}

#[test]
fn a_violation_says_what_it_means_outside_the_checked_bounds() {
    let out = spock(
        &["crates/spock/tests/golden/trace/golden.spock", "-", "--model", "checked"],
        &[
            json!({"state": {"x": 0, "y": 0}}),
            json!({"action": "State::incr", "state": {"x": 1}}),
            json!({"action": "State::incr", "state": {"x": 2}}),
            json!({"action": "State::incr", "state": {"x": 3}}),
        ]
        .iter()
        .map(|l| format!("{l}\n"))
        .collect::<String>(),
    );
    assert_eq!(out.status.code(), Some(12));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("the run left the bounds it explored"), "{stdout}");
}

const FIXTURE: &str = "crates/spock/tests/fixtures/unchecked.spock";

/// Four states, x from 0 to 3.
fn counting() -> String {
    lines(&(0..4).map(|x| json!({ "x": x, "y": 0 })).collect::<Vec<_>>())
}

#[test]
fn a_mixed_property_checks_its_safety_part_and_lists_the_rest() {
    let out = spock(&[FIXTURE, "-", "--model", "mixed", "--json"], &counting());
    assert_eq!(out.status.code(), Some(12));
    let got = report(&out);
    assert_eq!(got["outcome"]["name"], "State::mixed_live");
    assert_eq!(got["outcome"]["line"], 4);
    assert_eq!(got["unchecked"][0]["needs"], "liveness");
}

#[test]
fn a_binders_safety_part_is_checked_for_each_value() {
    let out = spock(&[FIXTURE, "-", "--model", "binder", "--json"], &counting());
    assert_eq!(out.status.code(), Some(12));
    let got = report(&out);
    assert_eq!(got["outcome"]["name"], "State::binder");
    assert_eq!(got["outcome"]["line"], 3, "x = 2 breaks the part for One");
}

#[test]
fn the_warning_says_when_spock_check_refuses_the_property_too() {
    let out = spock(&[FIXTURE, "-", "--model", "live_sym", "--json"], &counting());
    assert_eq!(out.status.code(), Some(0));
    let unchecked = &report(&out)["unchecked"][0];
    assert_eq!(unchecked["needs"], "liveness");
    assert_eq!(
        unchecked["check_refuses"],
        json!({ "setting": "symmetry", "property": "State::live" })
    );

    let text = spock(&[FIXTURE, "-", "--model", "live_sym"], &counting());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("nothing decides State::live (liveness) on this model"), "{stdout}");
    assert!(stdout.contains("refuses the model, for State::live with symmetry"), "{stdout}");
    assert!(!stdout.contains("`spock check` does"), "{stdout}");
}

#[test]
fn the_bounds_note_is_only_on_a_violation_past_the_initial_state() {
    let text = |model: &str, input: &str| {
        let out = spock(&[FIXTURE, "-", "--model", model], input);
        (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let note = "a finding about the model first";
    let (code, out) = text("mixed", &counting());
    assert_eq!(code, Some(12));
    assert!(out.contains(note), "{out}");
    // A match, a divergence, and an initial state's violation say nothing of bounds.
    let (code, out) = text("live", &counting());
    assert_eq!(code, Some(0));
    assert!(!out.contains(note), "{out}");
    let skips = lines(&[json!({ "x": 0, "y": 0 }), json!({ "x": 2, "y": 0 })]);
    let (code, out) = text("mixed", &skips);
    assert_eq!(code, Some(14));
    assert!(!out.contains(note), "{out}");
    let (code, out) = text("initial", &counting());
    assert_eq!(code, Some(13));
    assert!(!out.contains(note), "{out}");
    let out = spock(&[FIXTURE, "-", "--model", "initial", "--json"], &counting());
    assert!(report(&out)["outcome"].get("outside_bounds").is_none());
}

#[test]
fn a_gate_prints_nothing_on_a_run_that_fails_first() {
    let skips = lines(&[json!({ "x": 0, "y": 0 }), json!({ "x": 2, "y": 0 })]);
    for (input, exit) in [(counting(), 12), (skips, 14)] {
        let out = spock(&[FIXTURE, "-", "--model", "mixed", "--require-all-properties"], &input);
        assert_eq!(out.status.code(), Some(exit));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(!stdout.contains("gates failed"), "{stdout}");
    }
}

#[test]
fn check_refusing_the_model_for_one_property_leaves_every_one_undecided() {
    let out = spock(&[FIXTURE, "-", "--model", "refused", "--json"], &counting());
    assert_eq!(out.status.code(), Some(0));
    let refuses = json!({ "setting": "symmetry", "property": "State::live" });
    let got = report(&out);
    assert_eq!(got["unchecked"][0]["name"], "State::live");
    assert_eq!(got["unchecked"][0]["check_refuses"], refuses);
    assert_eq!(got["unchecked"][1]["check_refuses"], refuses);
    let text = spock(&[FIXTURE, "-", "--model", "refused"], &counting());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(!stdout.contains("`spock check` does"), "{stdout}");
}

#[test]
fn the_bounds_note_names_a_constraint_only_when_it_cut_before_the_violation() {
    let bounds = |model: &str| {
        let out = spock(&[FIXTURE, "-", "--model", model, "--json"], &counting());
        assert_eq!(out.status.code(), Some(12), "{model}");
        report(&out)["outcome"]["outside_bounds"].clone()
    };
    // x = 2 is outside `low`, and x = 3 violates `small`: the check never explored it.
    assert_eq!(bounds("cut"), json!({ "constraint": "State::low", "state": 2 }));
    assert_eq!(bounds("step_cut"), json!({ "constraint": "State::slowly", "state": 2 }));
    // x = 3 is the first state outside `small` and violates it: the check would see it.
    assert_eq!(bounds("same"), json!({ "constraint": null, "state": null }));
    let text = spock(&[FIXTURE, "-", "--model", "cut"], &counting());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(
        stdout.contains("state 3 of the behavior (line 3) breaks the constraint State::low"),
        "{stdout}"
    );
    let text = spock(&[FIXTURE, "-", "--model", "same"], &counting());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("if `spock check` fails on this model too"), "{stdout}");
}

/// `spock check MODEL --no-cache` on `spec`: its exit code and everything it printed.
fn check(spec: &str, model: &str) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(ROOT)
        .env("NO_COLOR", "1")
        .args(["check", spec, "--model", model, "--no-cache"])
        .output()
        .expect("spock runs");
    let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    (out.status.code(), said.into_owned())
}

#[test]
fn the_refusal_a_trace_names_is_the_one_spock_check_reports() {
    let spec = "crates/spock/tests/fixtures/unchecked_refusals.spock";
    let past_constraints = "cannot check pure-past safety: the graph omits successors cut by";
    let cases = [
        ("branching_past", "constraints", "State::hist", past_constraints),
        ("branching_live", "symmetry", "State::live", "doesn't check liveness under symmetry"),
        ("past_live_view", "view", "State::hist", "symmetry and views can merge"),
        ("live_past", "constraints", "State::hist", past_constraints),
        (
            "branching_view",
            "symmetry",
            "State::can",
            "doesn't check branching properties with symmetry",
        ),
    ];
    let behavior = lines(&[json!({ "x": 0 }), json!({ "x": 1 })]);
    for (model, setting, property, check_says) in cases {
        let got = report(&spock(&[spec, "-", "--model", model, "--json"], &behavior));
        let refuses = json!({ "setting": setting, "property": property });
        let listed = got["unchecked"].as_array().unwrap();
        assert!(!listed.is_empty(), "{model}: {got}");
        for u in listed {
            assert_eq!(u["check_refuses"], refuses, "{model}: {got}");
        }
        let (code, said) = check(spec, model);
        assert_ne!(code, Some(0), "{model}: {said}");
        assert!(said.contains(check_says), "{model}: {said}");
    }
    // `spock check` now checks liveness on view quotients, so `live_view` is not refused.
    let got = report(&spock(&[spec, "-", "--model", "live_view", "--json"], &behavior));
    let listed = got["unchecked"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{got}");
    assert!(listed[0]["check_refuses"].is_null(), "{got}");
    let (code, said) = check(spec, "live_view");
    assert_ne!(code, Some(0), "{said}");
    assert!(said.contains("temporal property State::live is violated"), "{said}");
}

#[test]
fn symmetry_on_a_model_without_state_fields_refuses_nothing() {
    let spec = "crates/spock/tests/fixtures/unchecked_stateless.spock";
    let got = report(&spock(&[spec, "-", "--model", "m", "--json"], &lines(&[json!({})])));
    assert_eq!(got["unchecked"], unchecked(&[("State::live", "liveness")]));
    let (code, said) = check(spec, "m");
    assert_eq!(code, Some(0), "{said}");
}

#[test]
fn a_constraint_that_errors_past_the_bounds_leaves_them_unsaid() {
    let spec = "crates/spock/tests/fixtures/unchecked_refusals.spock";
    let behavior = lines(&(0..4).map(|x| json!({ "x": x })).collect::<Vec<_>>());
    let out = spock(&[spec, "-", "--model", "erroring_bound", "--json"], &behavior);
    assert_eq!(out.status.code(), Some(12), "{}", String::from_utf8_lossy(&out.stderr));
    let got = report(&out);
    assert_eq!(got["outcome"]["kind"], "invariant", "{got}");
    assert!(got["outcome"].get("outside_bounds").is_none(), "{got}");
}
