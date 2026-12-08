//! RFD0021: every command uses the same selected cases, worker budget and typed grading.

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const SPEC: &str = r#"
struct State { x: 0..=2 }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { State { x: (self.x + 1) % 3 } }
    fn safe(self) -> Bool { self.x <= 2 }
    fn positive(self) -> Bool { self.x > 0 }
}
model safe { init = State::init; next = State::next; invariants = [State::safe]; deadlock = false; }
model bug { ..safe; invariants = [State::positive]; expect = invariant(State::positive); }
"#;

fn write(root: &Path, name: &str, source: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_spock"));
    command.current_dir(root).env("NO_COLOR", "1").env("SPOCK_CACHE_DIR", root.join("cache"));
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    command(root).args(args).args(["--workers", "2", "--no-cache"]).output().unwrap()
}

fn rows(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {output:?}"))
        })
        .collect()
}

#[test]
fn actual_reports_survive_grading_and_expected_counterexamples_are_visible() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/a.spock", SPEC);
    for name in ["check", "prove"] {
        let json = run(dir.path(), &[name, "--json"]);
        assert!(json.status.success(), "{json:?}");
        let rows = rows(&json);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["model"], "safe");
        assert_eq!(rows[1]["model"], "bug");
        assert_eq!(rows[1]["expected"], "invariant(State::positive)");
        assert_eq!(rows[1]["expectation_matched"], true);
        assert_eq!(rows[1]["passed"], true);
        assert_eq!(
            rows[1]["outcome"]["kind"],
            if name == "check" { "invariant" } else { "failed" }
        );
        let full = run(dir.path(), &[name]);
        assert!(full.status.success(), "{full:?}");
        let text = String::from_utf8_lossy(&full.stdout);
        assert!(text.contains("State::positive"), "{text}");
        assert!(text.contains("x = 0"), "expected bug's evidence must be shown: {text}");
        let quiet = run(dir.path(), &[name, "--quiet"]);
        assert_eq!(quiet.status.code(), full.status.code());
        let text = String::from_utf8_lossy(&quiet.stdout);
        assert!(text.starts_with("..\n"), "{text}");
        assert!(!text.contains("x = 0"), "{text}");
        assert!(text.contains("2 passed, 0 failed"), "{text}");
        assert!(!String::from_utf8_lossy(&quiet.stderr).contains('\u{1b}'));
        let raw = run(dir.path(), &[name, "--json", "--ignore-expect"]);
        assert_eq!(raw.status.code(), Some(12), "{raw:?}");
        let raw_rows = self::rows(&raw);
        assert_eq!(raw_rows[1]["expectation_matched"], true);
        assert_eq!(raw_rows[1]["passed"], false);
        // The exact counterexample is an actual report, not rewritten by expectation grading.
        assert_eq!(raw_rows[1]["outcome"], rows[1]["outcome"]);
        assert_eq!(raw_rows[1]["trace"], rows[1]["trace"]);
        assert_eq!(raw_rows[1]["failures"], rows[1]["failures"]);
    }
    for spelling in [vec!["test", "--json"], vec!["--json"]] {
        let output = run(dir.path(), &spelling);
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["version"], 1);
        assert_eq!(report["passed"], 2);
        assert_eq!(report["failed"], 0);
        assert_eq!(report["results"][1]["actual"], "invariant(State::positive)");
    }
}

#[test]
fn unexpected_success_is_a_failure_without_an_invented_counterexample() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/missing.spock", &SPEC.replace("self.x > 0", "self.x >= 0"));
    for name in ["check", "prove", "test"] {
        let output = run(dir.path(), &[name, "--quiet"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.lines().next().unwrap().contains('E'), "{text}");
        assert!(text.contains("expected invariant(State::positive), got"), "{text}");
        assert!(!text.contains("x = 0"), "{text}");
        assert!(text.contains("1 passed, 1 failed"), "{text}");
    }
}

#[test]
fn overlap_filter_exact_selection_and_library_errors_are_shared() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/deep/a.spock", SPEC);
    write(dir.path(), "spec/lib.spock", "fn identity(n: Int) -> Int { n }");
    for name in ["check", "prove"] {
        let output = run(dir.path(), &[name, "spec", "spec/deep", "spec/deep/a.spock", "--json"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(rows(&output).len(), 2);
        let filtered = run(dir.path(), &[name, "--model", "bug", "--filter", "deep/a", "--json"]);
        assert!(filtered.status.success(), "{filtered:?}");
        assert_eq!(rows(&filtered).len(), 1);
        assert_eq!(rows(&filtered)[0]["model"], "bug");
        let empty = run(dir.path(), &[name, "--filter", "not-present", "--json"]);
        assert_eq!(empty.status.code(), Some(150));
        assert!(empty.stdout.is_empty());
        let library = run(dir.path(), &[name, "spec/lib.spock", "--json"]);
        assert_eq!(library.status.code(), Some(150), "{library:?}");
        assert_eq!(rows(&library)[0]["outcome"]["kind"], "error");
        assert_eq!(rows(&library)[0]["passed"], false);
    }
}

#[test]
fn no_obligations_unchecked_and_ctis_do_not_become_complete_proofs() {
    let dir = tempfile::tempdir().unwrap();
    let no_obligations = "struct State { x: Int }\nimpl State { action init() -> State { State { x: 0 } } action next(self) -> State { self } }\nmodel m { init = State::init; next = State::next; deadlock = false; }";
    write(dir.path(), "none.spock", no_obligations);
    let none = run(dir.path(), &["prove", "none.spock", "--json"]);
    assert_eq!(none.status.code(), Some(15), "{none:?}");
    let report = rows(&none);
    assert_eq!(report[0]["outcome"]["kind"], "proved");
    assert_eq!(report[0]["obligations"], 0);
    assert_eq!(report[0]["passed"], false);
    let full = run(dir.path(), &["prove", "none.spock"]);
    assert!(String::from_utf8_lossy(&full.stdout).contains("nothing to prove"));
    write(dir.path(), "unchecked.spock", &SPEC.replace("deadlock = false", "deadlock = true"));
    let unchecked = run(dir.path(), &["prove", "unchecked.spock", "--json"]);
    assert_eq!(unchecked.status.code(), Some(15), "{unchecked:?}");
    assert!(rows(&unchecked).iter().all(|row| row["passed"] == false));
    let cti = r#"
struct State { x: Int, y: Int }
impl State {
    action init() -> State { State { x: 0, y: 0 } }
    action next(self) -> State { Self { ..self, x: self.y } }
    fn safe(self) -> Bool { self.x >= 0 }
}
model m { init = State::init; next = State::next; invariants = [State::safe]; deadlock = false; expect = invariant(State::safe); }
"#;
    write(dir.path(), "cti.spock", cti);
    let proof = run(dir.path(), &["prove", "cti.spock", "--triage-depth", "1", "--json"]);
    assert_eq!(proof.status.code(), Some(15), "{proof:?}");
    assert_eq!(rows(&proof)[0]["expectation_matched"], false);
    let check = run(dir.path(), &["check", "cti.spock", "--json"]);
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    assert_eq!(rows(&check)[0]["outcome"]["kind"], "ok");
}

#[test]
fn missing_named_sources_do_not_prevent_other_selected_cases() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/a.spock", SPEC);
    for name in ["check", "prove"] {
        let output = run(dir.path(), &[name, "missing.spock", "spec", "--json"]);
        assert_eq!(output.status.code(), Some(150), "{output:?}");
        let reports = rows(&output);
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[0]["outcome"]["kind"], "error");
        assert_eq!(reports[0]["passed"], false);
        assert_eq!(reports[1]["passed"], true);
        assert_eq!(reports[2]["passed"], true);
    }
}

#[test]
fn worker_environment_is_validated_and_explicit_flags_take_precedence() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/a.spock", SPEC);
    for value in ["0", "not-a-count", "-1", "184467440737095516160"] {
        let output = command(dir.path())
            .args(["check", "--json"])
            .env("SPOCK_WORKERS", value)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(150), "{value}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("SPOCK_WORKERS"));
        assert!(output.stdout.is_empty());
        let explicit = command(dir.path())
            .args(["check", "--json", "--workers", "1"])
            .env("SPOCK_WORKERS", value)
            .output()
            .unwrap();
        assert!(explicit.status.success(), "{explicit:?}");
    }
}

#[test]
fn root_override_can_select_a_suite_outside_the_working_directory() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "models/a.spock", SPEC);
    let output = run(dir.path(), &["check", "--root", "models", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(rows(&output).len(), 2);
    assert_eq!(rows(&output)[0]["spec"], "models/a.spock");
}
