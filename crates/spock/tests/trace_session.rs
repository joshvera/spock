//! `spock trace --session`: a run checked a line at a time in one process. Each answer is the
//! one `spock trace --json` gives of the whole run up to that line, and a `peek` leaves the
//! session as it was.

use std::io::Write as _;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const SPEC: &str = "specs/two_phase.spock";

fn walk(seed: u64) -> Vec<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(ROOT)
        .args(["walk", SPEC, "--json", "--steps", "12", "--seed", &seed.to_string()])
        .output()
        .expect("spock runs");
    let report: Value = serde_json::from_slice(&output.stdout).expect("a walk");
    report["trace"].as_array().expect("a trace").clone()
}

/// `spock trace --json --require-all-fields` of `lines`: its report.
fn whole(lines: &[Value]) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(ROOT)
        .args(["trace", "--json", "--require-all-fields", SPEC, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spock runs");
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    let output = child.wait_with_output().expect("spock runs");
    serde_json::from_slice(&output.stdout).expect("a report")
}

/// The answers of one session to `requests`, in order.
fn session(requests: &[Value]) -> Vec<Value> {
    session_with(requests, &[])
}

/// [`session`], with more arguments.
fn session_with(requests: &[Value], extra: &[&str]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(ROOT)
        .args(["trace", "--session", "--require-all-fields", SPEC])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spock runs");
    let text: String = requests.iter().map(|r| format!("{r}\n")).collect();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    let output = child.wait_with_output().expect("spock runs");
    assert!(output.status.success());
    let answers: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    assert_eq!(answers.len(), requests.len(), "one answer per request");
    answers
}

/// What a report says, without what differs by how it was asked: the path and the time.
fn verdict(report: &Value) -> Value {
    let mut report = report.clone();
    let object = report.as_object_mut().expect("a report");
    object.remove("trace");
    object.remove("seconds");
    report
}

/// A line the walk didn't take: its input, and the state before it, `before`'s.
fn wrong(line: &Value, before: &Value) -> Value {
    let mut line = line.clone();
    line["state"] = before["state"].clone();
    line
}

#[test]
fn a_session_answers_each_line_as_trace_does_the_run_up_to_it() {
    for seed in 0..6 {
        let lines = walk(seed);
        let mut requests = vec![json!({"push": lines[0]})];
        for (k, line) in lines[1..].iter().enumerate() {
            requests.push(json!({"peek": wrong(line, &lines[k])}));
            requests.push(json!({"peek": line}));
            requests.push(json!({"enabled": {"action": line["action"], "args": line["args"]}}));
            requests.push(json!({"push": line}));
        }
        requests.push(json!({"finish": true}));
        let answers = session(&requests);
        assert_eq!(answers[0]["outcome"], json!({"kind": "took", "line": 1, "states": 1}));
        let mut refusals = 0;
        for (k, line) in lines[1..].iter().enumerate() {
            let at = 1 + 4 * k;
            let number = k + 2;
            // A wrong line gets the answer trace gives the run that ends in it.
            let mut prefix = lines[..=k].to_vec();
            prefix.push(wrong(line, &lines[k]));
            let peeked = &answers[at];
            if peeked["outcome"]["kind"] == "took" {
                assert_eq!(whole(&prefix)["outcome"]["kind"], "matches", "seed {seed}");
            } else {
                assert_eq!(verdict(peeked), verdict(&whole(&prefix)), "seed {seed} line {number}");
                refusals += 1;
            }
            // The peek left nothing behind: the right line is taken, by a peek and a push.
            for took in [&answers[at + 1], &answers[at + 3]] {
                assert_eq!(took["outcome"]["kind"], "took", "seed {seed}: {took}");
                assert_eq!(took["outcome"]["line"], number);
            }
            // The walk's own input is enabled where it took it.
            let enabled = &answers[at + 2]["outcome"];
            assert_eq!(enabled["kind"], "enabled", "seed {seed}: {enabled}");
            assert_ne!(enabled["holds"], "none", "seed {seed}: {enabled}");
        }
        assert!(refusals * 2 > lines.len(), "seed {seed}: {refusals} refusals");
        let finished = answers.last().unwrap();
        assert_eq!(verdict(finished), verdict(&whole(&lines)), "seed {seed}");
    }
}

#[test]
fn peeks_and_enableds_answer_each_line_as_peek_and_enabled_do() {
    for seed in 0..4 {
        let lines = walk(seed);
        // From each state, every input the walk took anywhere, to the state it really
        // reached and to the state before: some taken, most refused.
        let inputs: Vec<Value> =
            lines[1..].iter().map(|l| json!({"action": l["action"], "args": l["args"]})).collect();
        let (mut single, mut batched) = (vec![], vec![]);
        for (k, line) in lines.iter().enumerate() {
            let push = json!({"push": line});
            single.push(push.clone());
            batched.push(push);
            let Some(next) = lines.get(k + 1) else { break };
            let mut probes = vec![];
            for input in &inputs {
                for state in [&next["state"], &line["state"]] {
                    let mut probe = input.clone();
                    probe["state"] = state.clone();
                    probes.push(probe);
                }
            }
            single.extend(probes.iter().map(|p| json!({"peek": p})));
            single.extend(inputs.iter().map(|i| json!({"enabled": i})));
            batched.push(json!({"peeks": probes}));
            batched.push(json!({"enableds": inputs}));
        }
        let (single, batched) = (session(&single), session(&batched));
        let mut want = single.iter();
        for answer in &batched {
            let list = match answer["outcome"]["kind"].as_str() {
                Some("answers") => answer["answers"].as_array().expect("answers").clone(),
                _ => vec![answer.clone()],
            };
            for got in &list {
                let want = want.next().expect("as many answers");
                assert_eq!(verdict(got), verdict(want), "seed {seed}");
            }
        }
        assert!(want.next().is_none(), "seed {seed}: as many answers");
    }
}

#[test]
fn a_bad_request_is_an_error_and_changes_nothing() {
    let lines = walk(1);
    let answers = session(&[
        json!({"enabled": {"action": lines[1]["action"], "args": lines[1]["args"]}}),
        json!({"push": lines[0]}),
        json!({"jump": true}),
        json!({"push": {"action": "State::no_such_action"}}),
        json!({"push": lines[1]}),
        json!({"reset": true}),
        json!({"finish": true}),
        json!({"push": lines[0]}),
    ]);
    let kinds: Vec<&str> =
        answers.iter().map(|a| a["outcome"]["kind"].as_str().unwrap_or("?")).collect();
    assert_eq!(kinds, ["error", "took", "error", "error", "took", "reset", "error", "took"]);
    // Line numbers follow the lines pushed: after the errors, the walk's second is line 2.
    assert_eq!(answers[4]["outcome"]["line"], 2);
    // After a reset, the session has no line to judge, and starts again from line 1.
    assert_eq!(answers[7]["outcome"]["line"], 1);
}

/// `reset` keeps every value the runs interned, so a long session grew without bound (Dec 8
/// review: 4.9 GiB after 20,000 runs). Past `--session-values` it opens a new session
/// instead: with 0, every reset does, and the answers are the same as a session that keeps
/// its store.
#[test]
fn a_reset_that_opens_a_new_session_answers_the_same() {
    let mut requests = Vec::new();
    for seed in 0..4 {
        let lines = walk(seed);
        requests.extend(lines.iter().map(|l| json!({"push": l})));
        requests.push(json!({"peek": lines[0]}));
        requests.push(json!({"finish": true}));
        requests.push(json!({"reset": true}));
    }
    let kept = session(&requests);
    let reopened = session_with(&requests, &["--session-values", "0"]);
    let strip = |answers: Vec<Value>| -> Vec<Value> {
        answers
            .iter()
            .map(|a| if a.get("seconds").is_some() { verdict(a) } else { a.clone() })
            .collect()
    };
    assert_eq!(strip(kept), strip(reopened));
}
