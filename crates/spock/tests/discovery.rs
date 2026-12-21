//! Default CLI discovery runs only the project-local `spec` tree.

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const MODELS: &str = r#"
struct State { x: 0..=2 }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { Self { x: (self.x + 1) % 3 } }
    fn safe(self) -> Bool { self.x <= 2 }
}
model first { init = State::init; next = State::next; invariants = [State::safe]; deadlock = false; }
model second { ..first; }
"#;
const BUG: &str = r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { self }
    fn positive(self) -> Bool { self.x > 0 }
}
model bug {
    init = State::init; next = State::next;
    invariants = [State::positive]; expect = invariant(State::positive); deadlock = false;
}
"#;

fn write(root: &Path, path: &str, source: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, source).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(root)
        .env("SPOCK_CACHE_DIR", root.join("cache"))
        .env("NO_COLOR", "1")
        .args(args)
        .args(["--workers", "1", "--no-cache"])
        .output()
        .expect("spock runs")
}

fn reports(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
        .collect()
}

fn suite(root: &Path) {
    write(root, "spec/a.spock", MODELS);
    write(
        root,
        "spec/deep/nested/b.spock",
        &MODELS.replace("first", "nested").replace("model second { ..nested; }", ""),
    );
    write(root, "spec/helper.spock", "fn helper() -> Int { 1 }");
    write(root, "spec/ignored.txt", "not a spec");
    write(root, "outside.spock", "broken {{{");
    write(root, "specs/outside.spock", "broken {{{");
    write(root, "other/nested/outside.spock", "broken {{{");
}

#[test]
fn check_and_bare_spock_recurse_only_into_spec() {
    let dir = tempfile::tempdir().unwrap();
    suite(dir.path());
    for args in [&["check", "--json"][..], &["--json"]] {
        let output = run(dir.path(), args);
        assert!(output.status.success(), "{output:?}");
        let reports = reports(&output);
        let names: Vec<_> = reports
            .iter()
            .map(|r| (r["spec"].as_str().unwrap(), r["model"].as_str().unwrap()))
            .collect();
        assert_eq!(
            names,
            [
                ("spec/a.spock", "first"),
                ("spec/a.spock", "second"),
                ("spec/deep/nested/b.spock", "nested")
            ]
        );
        assert!(reports.iter().all(|r| r["outcome"]["kind"] == "ok" && r["distinct"] == 3));
    }
    let human = run(dir.path(), &["check"]);
    assert!(human.status.success(), "{human:?}");
    assert!(
        String::from_utf8_lossy(&human.stdout).contains("ok    spec/deep/nested/b.spock nested")
    );
}

#[test]
fn check_reports_real_outcomes_and_continues_after_an_expected_bug() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/a_bug.spock", BUG);
    write(dir.path(), "spec/nested/z_good.spock", MODELS);
    let checked = run(dir.path(), &["check", "--json"]);
    assert_eq!(checked.status.code(), Some(0), "{checked:?}");
    let raw = run(dir.path(), &["check", "--json", "--ignore-expect"]);
    assert_eq!(raw.status.code(), Some(12), "{raw:?}");
    let cases = reports(&checked);
    assert_eq!(cases.len(), 3);
    assert_eq!(cases[0]["outcome"]["kind"], "invariant");
    assert_eq!(cases[2]["outcome"]["kind"], "ok");
    assert!(cases.iter().all(|r| r["passed"] == true), "{cases:?}");
    // A state-limit error in later models must not be hidden by an earlier violation.
    let limited = run(dir.path(), &["check", "--json", "--max-distinct", "1"]);
    assert_eq!(limited.status.code(), Some(150), "{limited:?}");
    let cases = reports(&limited);
    assert_eq!(cases.len(), 3);
    assert_eq!(cases[0]["outcome"]["kind"], "invariant");
    assert_eq!(cases[2]["outcome"]["kind"], "error");
}

#[test]
fn malformed_specs_report_errors_without_preventing_other_models() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/a_bad.spock", "broken {{{");
    write(dir.path(), "spec/nested/good.spock", MODELS);
    let checked = run(dir.path(), &["check", "--json"]);
    assert_eq!(checked.status.code(), Some(150), "{checked:?}");
    let cases = reports(&checked);
    assert_eq!(cases.len(), 3);
    assert_eq!(cases[0]["outcome"]["kind"], "error");
    assert_eq!(cases[0]["outcome"]["location"]["file"], "spec/a_bad.spock");
    assert_eq!(cases[2]["outcome"]["kind"], "ok");
    let passed: Vec<_> = cases.iter().map(|r| r["passed"].as_bool().unwrap()).collect();
    assert_eq!(passed, [false, true, true]);
}

#[test]
fn missing_empty_and_library_only_spec_directories_do_not_fall_back() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "other.spock", MODELS);
    write(dir.path(), "specs/other.spock", MODELS);
    for state in ["missing", "empty", "library"] {
        if state == "empty" {
            fs::create_dir(dir.path().join("spec")).unwrap();
        }
        if state == "library" {
            write(dir.path(), "spec/helper.spock", "fn helper() -> Int { 1 }");
        }
        for args in [&["check", "--json"][..], &["--json"]] {
            let output = run(dir.path(), args);
            assert_eq!(output.status.code(), Some(150), "{state}: {output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
        }
    }
}

#[test]
fn the_default_scope_must_be_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec", MODELS);
    for args in [&["check", "--json"][..], &["--json"]] {
        let output = run(dir.path(), args);
        assert_eq!(output.status.code(), Some(150), "{output:?}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn model_selection_and_explicit_paths_keep_their_meanings() {
    let dir = tempfile::tempdir().unwrap();
    suite(dir.path());
    let selected = run(dir.path(), &["check", "--model", "second", "--json"]);
    assert!(selected.status.success(), "{selected:?}");
    let cases = reports(&selected);
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0]["model"], "second");
    let absent = run(dir.path(), &["check", "--model", "absent"]);
    assert_eq!(absent.status.code(), Some(150), "{absent:?}");
    assert!(String::from_utf8_lossy(&absent.stderr).contains("no models named `absent`"));
    write(dir.path(), "spec/shared.spock", MODELS);
    let shared = run(dir.path(), &["check", "--model", "first", "--json"]);
    assert!(shared.status.success(), "{shared:?}");
    assert_eq!(reports(&shared).len(), 2);
    write(dir.path(), "explicit.spock", MODELS);
    let explicit_suite = run(dir.path(), &["check", "explicit.spock", "--json"]);
    assert!(explicit_suite.status.success(), "{explicit_suite:?}");
    assert_eq!(reports(&explicit_suite).len(), 2);
    let explicit = run(dir.path(), &["check", "explicit.spock", "--model", "first", "--json"]);
    assert!(explicit.status.success(), "{explicit:?}");
    assert_eq!(reports(&explicit)[0]["spec"], "explicit.spock");
    let bare = run(dir.path(), &["explicit.spock", "--json"]);
    assert!(bare.status.success(), "{bare:?}");
    assert_eq!(reports(&bare).len(), 2);
}

#[test]
fn symbolic_options_apply_to_each_discovered_model() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/models.spock", MODELS);
    let output =
        run(dir.path(), &["check", "--symbolic", "--depth", "0", "--timeout", "2", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let cases = reports(&output);
    assert_eq!(cases.len(), 2);
    assert!(cases.iter().all(|r| r["mode"] == "symbolic" && r["depth_checked"] == 0));
}

#[cfg(unix)]
#[test]
fn broken_spec_symlinks_are_errors_not_silent_skips() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("spec")).unwrap();
    std::os::unix::fs::symlink("missing.spock", dir.path().join("spec/broken.spock")).unwrap();
    let output = run(dir.path(), &["check", "--json"]);
    assert_eq!(output.status.code(), Some(150), "{output:?}");
    let cases = reports(&output);
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0]["spec"], "spec/broken.spock");
    assert_eq!(cases[0]["outcome"]["kind"], "error");
    assert_eq!(cases[0]["passed"], false);
}

#[cfg(unix)]
#[test]
fn directory_symlink_cycles_are_not_followed_but_file_symlinks_work() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/nested/good.spock", MODELS);
    std::os::unix::fs::symlink("..", dir.path().join("spec/nested/loop")).unwrap();
    std::os::unix::fs::symlink("nested/good.spock", dir.path().join("spec/linked.spock")).unwrap();
    for args in [&["check", "--json"][..], &["--json"]] {
        let output = run(dir.path(), args);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(reports(&output).len(), 2);
    }
}

#[test]
fn missing_default_spec_dir_explains_next_steps_instead_of_os_error() {
    // Empty directory: no ./spec, no spock.toml
    let empty = tempfile::tempdir().unwrap();
    let out = run(empty.path(), &[]);
    assert_eq!(out.status.code(), Some(150));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("We looked for specs in ./spec but could not find any."), "{err}");
    assert!(err.contains("spock init"), "{err}");
    assert!(err.contains("spock check <path>"), "{err}");
    assert!(!err.contains("os error"), "{err}");

    // Directory with ./specs instead of ./spec
    let with_specs = tempfile::tempdir().unwrap();
    write(with_specs.path(), "specs/demo.spock", MODELS);
    let out = run(with_specs.path(), &[]);
    assert_eq!(out.status.code(), Some(150));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("We looked for specs in ./spec but could not find any."), "{err}");
    assert!(err.contains("spock check specs/"), "{err}");
}
