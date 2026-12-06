//! `spock trace` on logs in the system's own terms (RFD0008 Slice 2): the model's `log`
//! action maps each line to the steps of `next` it stands for, or to a stutter.

use std::{path::Path, process::Command};

use serde_json::Value;

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn spock(dir: &Path, args: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir)
        .env("SPOCK_CACHE_DIR", dir.join("cache"))
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .expect("spock runs");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// A counter two processes bump, once each, and a reset that only `next` guards. The system
/// logs `Bumped`, `Saw` and `Maybe`, which may or may not have bumped; it doesn't log losses.
const SPEC: &str = r#"
type Proc;

struct State {
    x: Int,
    done: Set<Proc>,
    lost: Int,
}

type Line =
    | Bumped { who: Proc, value: Int }
    | Saw { value: Int }
    | Maybe { who: Proc }
    | Reset
    | Forced
    | Both { first: Proc, second: Proc, value: Int }
    | ResetThenBump { who: Proc }

impl State {
    action init() -> State {
        State { x: 0, done: {}, lost: 0 }
    }

    action incr(self, p: Proc) -> State {
        require !(p in self.done);
        Self { ..self, x: self.x + 1, done: self.done | {p} }
    }

    action reset(self) -> State {
        Self { ..self, x: 0 }
    }

    // next resets only a counter both bumped.
    action full_reset(self) -> State {
        require self.x == 2;
        self.reset()
    }

    action lose(self) -> State {
        require self.lost < 1;
        Self { ..self, lost: self.lost + 1 }
    }

    action next(self) -> State {
        any {
            any p: Proc { self.incr(p) },
            self.full_reset(),
            self.lose(),
        }
    }

    action from_log(self, line: Line) -> State {
        match line {
            Bumped { who, value } => {
                let t = self.incr(who);
                require t.x == value;
                t
            }
            Saw { value } => {
                require self.x == value;
                self
            }
            Maybe { who } => any { self.incr(who), self },
            Reset => self.reset(),
            // A step next never takes: reset with one bump.
            Forced => {
                require self.x == 1;
                self.reset()
            }
            // One line, two steps of next (phase B): each is checked, and so is the state
            // between them.
            Both { first, second, value } => {
                let t = self.incr(first);
                let u = t.incr(second);
                require u.x == value;
                u
            }
            // Two steps, the first of which next never takes from one bump.
            ResetThenBump { who } => {
                let t = self.reset();
                t.incr(who)
            }
        }
    }
}

model two {
    type Proc = {a, b};
    init = State::init;
    next = State::next;
    log = State::from_log;
    deadlock = false;
}

model lossy {
    type Proc = {a, b};
    init = State::init;
    next = State::next;
    hidden = [State::lose];
    log = State::from_log;
    deadlock = false;
}
"#;

fn setup(name: &str, lines: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(dir.path().join("counter.spock"), SPEC).unwrap();
    std::fs::write(dir.path().join(name), lines.join("\n") + "\n").unwrap();
    dir
}

const A1: &str = r#"{"line":{"Bumped":{"who":"a","value":1}}}"#;

#[test]
fn a_log_in_the_systems_terms_matches_through_the_log_action() {
    let dir = setup(
        "ok.jsonl",
        &[
            A1,
            r#"{"line":{"Maybe":{"who":"b"}}}"#,
            r#"{"line":{"Saw":{"value":2}}}"#,
            r#"{"line":"Reset"}"#,
        ],
    );
    let run = spock(dir.path(), &["trace", "counter.spock", "ok.jsonl", "--model", "two"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    // The summary counts the log's lines and names the mapper (#53): this is a match of what
    // State::from_log makes of the lines, not of lines in the spec's terms.
    assert!(
        run.stdout.contains("matches all 4 lines of ok.jsonl through State::from_log"),
        "{}",
        run.stdout
    );
}

#[test]
fn an_ambiguous_line_keeps_both_readings_until_a_later_line_decides() {
    // Maybe(b) bumped or not; Saw(1) says it didn't.
    let dir = setup(
        "amb.jsonl",
        &[A1, r#"{"line":{"Maybe":{"who":"b"}}}"#, r#"{"line":{"Saw":{"value":1}}}"#],
    );
    let run = spock(dir.path(), &["trace", "counter.spock", "amb.jsonl", "--model", "two"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("at most 2 candidate states"), "{}", run.stdout);
}

#[test]
fn a_line_the_log_action_maps_to_nothing_diverges() {
    let dir = setup("bad.jsonl", &[A1, r#"{"line":{"Bumped":{"who":"b","value":1}}}"#]);
    let run = spock(dir.path(), &["trace", "counter.spock", "bad.jsonl", "--model", "two"]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("no behavior of two matches line 2"), "{}", run.stdout);
    assert!(run.stdout.contains("State::from_log maps the line to no step here"), "{}", run.stdout);
    assert!(run.stdout.contains("State::init  // start"), "{}", run.stdout);
    assert!(
        run.stdout.contains("a behavior matches 1 of 2 lines of bad.jsonl through State::from_log"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_step_next_doesnt_take_is_no_match_for_the_line() {
    let dir = setup("forced.jsonl", &[A1, r#"{"line":"Forced"}"#]);
    let run = spock(dir.path(), &["trace", "counter.spock", "forced.jsonl", "--model", "two"]);
    assert_eq!(run.code, 17, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("maps the line only to states that no step of State::next reaches"),
        "{}",
        run.stdout
    );
}

#[test]
fn what_a_line_saw_of_the_state_must_match_too() {
    let line = r#"{"line":{"Maybe":{"who":"a"}},"state":{"x":1}}"#;
    let dir = setup("state.jsonl", &[line, r#"{"line":{"Saw":{"value":1}}}"#]);
    let run = spock(dir.path(), &["trace", "counter.spock", "state.jsonl", "--model", "two"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("at most 1 candidate state"), "{}", run.stdout);
}

#[test]
fn hidden_steps_come_between_mapped_lines() {
    let dir = setup("lost.jsonl", &[A1, r#"{"line":{"Saw":{"value":1}}}"#]);
    let run = spock(dir.path(), &["trace", "counter.spock", "lost.jsonl", "--model", "lossy"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    // With lose hidden, the run could be in a state that lost a message, or not.
    assert!(run.stdout.contains("at most 2 candidate states"), "{}", run.stdout);
}

#[test]
fn a_line_of_the_wrong_shape_is_an_error_not_a_divergence() {
    let dir = setup("shape.jsonl", &[r#"{"line":{"Bumped":{"who":"c","value":1}}}"#]);
    let run = spock(dir.path(), &["trace", "counter.spock", "shape.jsonl", "--model", "two"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_model_without_a_log_action_refuses_mapped_lines() {
    let spec = SPEC.replace("    log = State::from_log;\n", "");
    let dir = setup("x.jsonl", &[A1]);
    std::fs::write(dir.path().join("counter.spock"), spec).unwrap();
    let run = spock(dir.path(), &["trace", "counter.spock", "x.jsonl", "--model", "two"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
    let out = format!("{}{}", run.stdout, run.stderr);
    assert!(out.contains("has no `log` action"), "{out}");
}

#[test]
fn a_line_mapped_to_a_chain_of_calls_takes_each_as_a_step() {
    let both = r#"{"line":{"Both":{"first":"a","second":"b","value":2}}}"#;
    let dir = setup("both.jsonl", &[both, r#"{"line":"Reset"}"#]);
    let args = ["trace", "counter.spock", "both.jsonl", "--model", "two"];
    let run = spock(dir.path(), &args);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    let run = spock(dir.path(), &[&args[..], &["--json"]].concat());
    let report: Value = serde_json::from_str(&run.stdout).expect("a JSON report");
    let behavior = report["behavior"].as_array().expect("a behavior");
    let steps: Vec<String> = behavior
        .iter()
        .map(|s| format!("{} {} {}", s["line"], s["part"]["k"], s["action"]))
        .collect();
    assert_eq!(
        steps,
        ["0 null null", r#"1 1 "State::incr""#, r#"1 2 "State::incr""#, r#"2 null "State::reset""#,],
        "{report}"
    );
}

#[test]
fn an_invariant_is_checked_between_a_lines_steps() {
    let spec = SPEC.replace("model two {", "model two {\n    invariants = [State::never_one];");
    let spec = spec
        .replace("impl State {", "impl State {\n    fn never_one(self) -> Bool { self.x != 1 }");
    let both = r#"{"line":{"Both":{"first":"a","second":"b","value":2}}}"#;
    let dir = setup("both.jsonl", &[both]);
    std::fs::write(dir.path().join("counter.spock"), spec).unwrap();
    let run = spock(dir.path(), &["trace", "counter.spock", "both.jsonl", "--model", "two"]);
    assert_ne!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("invariant State::never_one is violated at line 1"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("State::incr(a)  // line 1.1"), "{}", run.stdout);
}

#[test]
fn a_step_of_a_chain_next_doesnt_take_is_named() {
    let dir = setup("rtb.jsonl", &[A1, r#"{"line":{"ResetThenBump":{"who":"b"}}}"#]);
    let run = spock(dir.path(), &["trace", "counter.spock", "rtb.jsonl", "--model", "two"]);
    assert_eq!(run.code, 17, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains(
            "State::from_log maps the line to 2 steps, and step 1, State::reset, is no step of \
             State::next from the one before"
        ),
        "{}",
        run.stdout
    );
}

#[test]
fn a_log_action_that_calls_on_self_after_a_call_is_refused() {
    let spec =
        SPEC.replace("Reset => self.reset(),", "Reset => { let t = self.reset(); self.lose() },");
    let dir = setup("x.jsonl", &[A1]);
    std::fs::write(dir.path().join("counter.spock"), spec).unwrap();
    let run = spock(dir.path(), &["trace", "counter.spock", "x.jsonl", "--model", "two"]);
    let out = format!("{}{}", run.stdout, run.stderr);
    assert_ne!(run.code, 0, "{out}");
    assert!(out.contains("calls State::lose on another state"), "{out}");
}

#[test]
fn the_json_report_says_why_a_mapped_line_fails() {
    let dir = setup("forced.jsonl", &[A1, r#"{"line":"Forced"}"#]);
    let run =
        spock(dir.path(), &["trace", "counter.spock", "forced.jsonl", "--model", "two", "--json"]);
    assert_eq!(run.code, 17, "{}{}", run.stdout, run.stderr);
    let report: Value = serde_json::from_str(&run.stdout).expect("a JSON report");
    assert!(run.stdout.contains("\"not_next\""), "{report}");
    assert_eq!(report["log"], "State::from_log", "{report}");
    // The mapper, not the run, is wrong: its own kind and exit code.
    assert_eq!(report["outcome"]["kind"], "mapping_error", "{report}");
}

#[test]
fn mapped_logs_merge_by_their_ids_as_slice_3_merges_logs() {
    let dir = setup("a.jsonl", &[r#"{"line":{"Bumped":{"who":"a","value":1}},"sends":"m1"}"#]);
    let b = |second: &str| {
        let lines = [r#"{"line":{"Saw":{"value":1}},"receives":"m1"}"#, second];
        std::fs::write(dir.path().join("b.jsonl"), lines.join("\n") + "\n").unwrap();
        spock(
            dir.path(),
            &[
                "trace",
                "counter.spock",
                "--log",
                "a=a.jsonl",
                "--log",
                "b=b.jsonl",
                "--model",
                "two",
            ],
        )
    };
    let run = b(r#"{"line":{"Bumped":{"who":"b","value":2}}}"#);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("of 2 logs through State::from_log"), "{}", run.stdout);
    let run = b(r#"{"line":{"Bumped":{"who":"b","value":1}}}"#);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("matches b line 2"), "{}", run.stdout);
}

/// RFD0008 #45: a public action that reaches an inner one in tail position. A line names the
/// public request, and the witness shows it, not the inner action.
const PUBLISH: &str = r#"
struct State {
    x: Int,
}

type Line = | Published { n: Int } | Tail { n: Int }

impl State {
    action init() -> State {
        State { x: 0 }
    }

    action assign(self, v: Int) -> State {
        Self { x: v }
    }

    action publish(self, n: Int) -> State {
        require n >= 0 && n < 3;
        self.assign(n + 1)
    }

    action next(self) -> State {
        any n in 0..3 { self.publish(n) }
    }

    action from_log(self, line: Line) -> State {
        match line {
            Published { n } => {
                let t = self.publish(n);
                require t.x == n + 1;
                t
            }
            Tail { n } => self.publish(n),
        }
    }
}

model m {
    init = State::init;
    next = State::next;
    log = State::from_log;
    deadlock = false;
}
"#;

#[test]
fn a_mapped_step_is_named_by_the_call_the_log_action_made() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pub.spock"), PUBLISH).unwrap();
    let lines = [
        r#"{"line":{"Published":{"n":2}}}"#,
        r#"{"line":{"Tail":{"n":0}}}"#,
        r#"{"line":{"Published":{"n":7}}}"#,
    ];
    std::fs::write(dir.path().join("pub.jsonl"), lines.join("\n") + "\n").unwrap();
    let run = spock(dir.path(), &["trace", "pub.spock", "pub.jsonl"]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("State::publish(2)  // line 1"), "{}", run.stdout);
    assert!(run.stdout.contains("State::publish(0)  // line 2"), "{}", run.stdout);
    assert!(!run.stdout.contains("State::assign"), "{}", run.stdout);
}

#[test]
fn only_a_line_of_the_systems_log_is_mapped() {
    // A line that names the log action is a line in the spec's terms that happens to name
    // it: it is not one of the system's own lines, so it doesn't start the trace at an
    // unnamed initial state, and the first line still has to be an initial state.
    let named = r#"{"action":"State::from_log","args":[{"Bumped":{"who":"a","value":1}}]}"#;
    let dir = setup("named.jsonl", &[named]);
    let run = spock(dir.path(), &["trace", "counter.spock", "named.jsonl", "--model", "two"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains("the first state is an initial state, which State::init makes"),
        "{}",
        run.stderr
    );
    // After an initial state it is a step like any other, and the report doesn't say the
    // match went through a mapper.
    let dir = setup("named.jsonl", &[r#"{"action":"State::init"}"#, named]);
    let run = spock(dir.path(), &["trace", "counter.spock", "named.jsonl", "--model", "two"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(!run.stdout.contains("through State::from_log"), "{}", run.stdout);
    // A line of the system's own log is mapped, and the report says so.
    let dir = setup("own.jsonl", &[A1]);
    let run = spock(dir.path(), &["trace", "counter.spock", "own.jsonl", "--model", "two"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("through State::from_log"), "{}", run.stdout);
}

#[test]
fn a_chain_written_in_a_helper_is_refused() {
    // Written in from_log, `let t = self.incr(first); t.incr(second)` is two steps of the
    // line. Moved into a helper it would be one step of the helper, which next never takes:
    // the same words would mean another thing, so the helper is refused.
    let helper = SPEC
        .replace(
            "    action from_log(self, line: Line) -> State {",
            "    action both(self, first: Proc, second: Proc) -> State {\n        \
             let t = self.incr(first);\n        t.incr(second)\n    }\n\n    \
             action from_log(self, line: Line) -> State {",
        )
        .replace(
            "                let t = self.incr(first);\n                let u = t.incr(second);",
            "                let u = self.both(first, second);",
        );
    assert!(helper.contains("self.both(first, second)"), "the edit applies");
    let dir = setup("both.jsonl", &[r#"{"line":{"Both":{"first":"a","second":"b","value":2}}}"#]);
    std::fs::write(dir.path().join("counter.spock"), helper).unwrap();
    let run = spock(dir.path(), &["trace", "counter.spock", "both.jsonl", "--model", "two"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
    let text = run.stdout.clone() + &run.stderr;
    assert!(
        text.contains("State::both steps by State::incr from the state State::incr gave"),
        "{text}"
    );
    assert!(text.contains("written in the log action itself"), "{text}");
}

#[test]
fn a_mapping_error_holds_in_every_state_not_only_the_sample() {
    // A hidden tick takes h from 0 to 3, so before the line the run could be in four states.
    // From h < 3 the mapper makes a state next never reaches (a mapping error there); from
    // h = 3 it makes none. The report samples three states, all mapping errors: the verdict
    // must still look at the fourth, and it is a divergence, not a mapping error.
    let spec = r#"
struct State { x: Int, h: 0..=3 }
type Line = | Bad
impl State {
    action init() -> State { State { x: 0, h: 0 } }
    action tick(self) -> State { require self.h < 3; Self { ..self, h: self.h + 1 } }
    action next(self) -> State { self.tick() }
    action from_log(self, line: Line) -> State {
        match line {
            Bad => {
                require self.h < 3;
                Self { ..self, x: 9 }
            }
        }
    }
}
model m { init = State::init; next = State::next; hidden = [State::tick]; log = State::from_log; deadlock = false; }
"#;
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(dir.path().join("h.spock"), spec).unwrap();
    std::fs::write(dir.path().join("bad.jsonl"), "{\"line\":\"Bad\"}\n").unwrap();
    let run = spock(dir.path(), &["trace", "h.spock", "bad.jsonl", "--json"]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    let report: Value = serde_json::from_str(&run.stdout).expect("JSON");
    assert_eq!(report["outcome"]["kind"], "diverges", "{report}");
    assert_eq!(report["outcome"]["states"], 4, "{report}");
    assert_eq!(report["outcome"]["misses"].as_array().map(Vec::len), Some(4), "{report}");
    let run = spock(dir.path(), &["trace", "h.spock", "bad.jsonl"]);
    assert!(
        run.stdout.contains("why, from 4 of the 4 states")
            || run.stdout.contains("why, from each of the 4 states"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_divergence_says_its_misses_are_a_sample() {
    let dir = setup(
        "f.jsonl",
        &[
            r#"{"line":{"Maybe":{"who":"a"}}}"#,
            r#"{"line":{"Maybe":{"who":"b"}}}"#,
            r#"{"line":"Forced"}"#,
        ],
    );
    let run = spock(dir.path(), &["trace", "counter.spock", "f.jsonl", "--model", "lossy"]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("why, from 3 of the 8 states the run could be in before it (a sample)"),
        "{}",
        run.stdout
    );
}
