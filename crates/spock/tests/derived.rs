//! Derived fields (F0012): `name: T = expr` in a struct is never stored, yet a trace may
//! observe it wherever the state holds its struct, through struct fields, map values and
//! sequence elements, by object or by path; and the driver types carry it as optional.

use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

use serde_json::Value;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/derived");

fn spock(args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(DIR)
        .env("NO_COLOR", "1")
        .env("SPOCK_NO_CACHE", "1")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spock runs");
    child.stdin.take().unwrap().write_all(stdin.unwrap_or("").as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

/// `spock trace lease.spock` on the trace `ok.jsonl` with each `from` replaced by its `to`,
/// on both backends, and its exit code and output (the same code on both).
fn edited(edits: &[(&str, &str)], extra: &[&str]) -> (i32, String) {
    let mut text = std::fs::read_to_string(Path::new(DIR).join("ok.jsonl")).unwrap();
    for (from, to) in edits {
        assert!(text.contains(from), "{from}");
        text = text.replacen(from, to, 1);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    std::fs::write(&path, text).unwrap();
    let mut answers = Vec::new();
    for vm in ["0", "1"] {
        let output = Command::new(env!("CARGO_BIN_EXE_spock"))
            .current_dir(DIR)
            .env("NO_COLOR", "1")
            .env("SPOCK_NO_CACHE", "1")
            .env("SPOCK_VM", vm)
            .args([&["trace", "lease.spock", path.to_str().unwrap()][..], extra].concat())
            .output()
            .unwrap();
        let stderr =
            String::from_utf8_lossy(&output.stderr).replace(path.to_str().unwrap(), "t.jsonl");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        answers.push((output.status.code().unwrap(), stdout + &stderr));
    }
    let code = |a: &(i32, String)| a.0;
    assert_eq!(code(&answers[0]), code(&answers[1]), "{answers:?}");
    answers.remove(0)
}

fn trace(from: &str, to: &str, extra: &[&str]) -> (i32, String) {
    edited(&[(from, to)], extra)
}

#[test]
fn a_trace_observes_derived_fields_by_object_and_by_path() {
    let (code, out) = trace("", "", &[]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("a behavior matches all 3 states"), "{out}");
    // As pairs, with only some derived fields given.
    let pairs = r#"{"action": "State::init", "state": {"node": [[0, {"lead": false, "check_quorum": true, "prs": [[0, {"buf": 1}], [1, {"buf": 1}]], "in_lease": false}], [1, {"lead": false, "check_quorum": true, "prs": [[0, {"buf": 1}], [1, {"buf": 1}]]}]]}}"#;
    let first = std::fs::read_to_string(Path::new(DIR).join("ok.jsonl")).unwrap();
    let first = first.lines().next().unwrap();
    let (code, out) = trace(first, pairs, &[]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn a_wrong_derived_field_is_a_divergence_at_its_path() {
    let (code, out) = trace(r#""node[0].inflight": 24"#, r#""node[0].inflight": 25"#, &[]);
    assert_eq!(code, 14, "{out}");
    assert!(
        out.contains("the spec's State::grow(0, 1) gives node[0].inflight = 24, and the line says node[0].inflight = 25"),
        "{out}"
    );
    let (code, out) = trace(r#""in_lease": false"#, r#""in_lease": true"#, &[]);
    assert_eq!(code, 14, "{out}");
    assert!(
        out.contains("gives node[0].in_lease = false, and the line says node[0].in_lease = true"),
        "{out}"
    );
    let (code, out) = trace(r#", "total": 40"#, r#", "total": 41"#, &[]);
    assert_eq!(code, 14, "{out}");
    assert!(out.contains("gives total = 40"), "{out}");
}

#[test]
fn a_derived_field_can_be_required_by_name() {
    // `total` is observed by object on the first line and by path on the last.
    let (code, out) = trace(r#", "total": 32"#, "", &["--require-fields", "total"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = trace(r#", "total": 40"#, "", &["--require-fields", "total"]);
    assert_eq!(code, 0, "{out}");
    let both = [(r#", "total": 32"#, ""), (r#", "total": 40"#, "")];
    let (code, out) = edited(&both, &["--require-fields", "total"]);
    assert_eq!(code, 16, "{out}");
    assert!(out.contains("never observed total"), "{out}");
    // `--require-all-fields` asks for the stored fields only.
    let (code, out) = edited(&both, &["--require-all-fields"]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn a_session_peek_judges_derived_fields() {
    let ok = std::fs::read_to_string(Path::new(DIR).join("ok.jsonl")).unwrap();
    let mut requests: Vec<String> = ok.lines().map(|l| format!(r#"{{"push": {l}}}"#)).collect();
    requests.push(
        r#"{"peek": {"action": "State::grow", "args": [1, 0], "state": {"node[1].inflight": 25}}}"#
            .into(),
    );
    requests.push(r#"{"peek": {"action": "State::grow", "args": [1, 0], "state": {"node[1].inflight": 24, "total": 48}}}"#.into());
    let output = spock(&["trace", "lease.spock", "--session"], Some(&(requests.join("\n") + "\n")));
    let answers: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let kinds: Vec<_> =
        answers.iter().map(|a| a["outcome"]["kind"].as_str().unwrap().to_owned()).collect();
    assert_eq!(kinds, ["took", "took", "took", "diverges", "took"], "{answers:?}");
}

#[test]
fn driver_types_carry_derived_fields_as_optional() {
    let ts = String::from_utf8(spock(&["types", "lease.spock"], None).stdout).unwrap();
    assert!(
        ts.contains("  readonly \"in_lease\"?: boolean;\n  readonly \"inflight\"?: number;\n"),
        "{ts}"
    );
    assert!(ts.contains("  readonly \"total\"?: number;\n"), "{ts}");
    let rust =
        String::from_utf8(spock(&["types", "lease.spock", "--lang", "rust"], None).stdout).unwrap();
    assert!(
        rust.contains(
            "    #[serde(rename = \"in_lease\", default, skip_serializing_if = \"Option::is_none\")]\n    pub in_lease: Option<bool>,\n"
        ),
        "{rust}"
    );
    // The mirror types a trace observes derived fields through (`Raft'`) take no driver
    // struct's name: each struct keeps its own, as in a spec without derived fields.
    for name in [
        "pub type State = State_;",
        "pub struct State_ {",
        "pub struct Raft {",
        "pub struct Prog {",
    ] {
        assert!(rust.contains(name), "{name} in {rust}");
    }
}

#[test]
fn a_derived_field_inside_a_variant_is_not_observed() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("v.spock");
    std::fs::write(
        &spec,
        "struct R { a: Int, b: Int = self.a }
        type V = | A { r: R } | B
        struct State { v: V }
        impl State {
            action init() -> State { State { v: A { r: R { a: 1 } } } }
            action next(self) -> State { self }
            fn ok(self) -> Bool { match self.v { A { r } => r.b == 1, B => false } }
        }
        model m { init = State::init; next = State::next; deadlock = false; invariants = [State::ok]; }",
    )
    .unwrap();
    let output = spock(&["check", spec.to_str().unwrap(), "--ignore-expect"], None);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}
