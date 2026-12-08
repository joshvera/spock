//! A real project combines rooted imports, Nat, choice/exists, formatting and both suites.

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const LIBRARY: &str = r#"
struct State { n: Nat }
impl State {
    action init() -> State { State { n: 0 } }
    action grow(self) -> State {
        require self.n < 2;
        Self { n: self.n + 1 }
    }
    action stay(self) -> State { self }
    action next(self) -> State {
        any k: 0..=1 { any {
            if k == 0 { self.grow() } else { self.stay() },
            self.stay()
        } }
    }
    fn safe(self) -> Bool { self.n >= 0 }
    fn represented(self) -> Bool { exists k: 0..=2 { k == self.n } }
    fn below_two(self) -> Bool { self.n < 2 }
}
"#;
const MODELS: &str = r#"
use lib/counter as c;
model safe {
    init = c::State::init;
    next = c::State::next;
    invariants = [c::State::safe];
    deadlock = false;
}
model bug {
    ..safe;
    invariants = [c::State::below_two];
    expect = invariant(c::State::below_two);
}
"#;

fn put(root: &Path, path: &str, source: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

fn run(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(cwd)
        .args(args)
        .env("NO_COLOR", "1")
        .env("SPOCK_WORKERS", "1")
        .env("SPOCK_CACHE_DIR", cwd.join("cache"))
        .output()
        .unwrap()
}

fn json_lines(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}\n{output:?}"))
        })
        .collect()
}

fn project(root: &Path) {
    put(root, "spec/lib/counter.spock", LIBRARY);
    put(root, "spec/b.spock", MODELS);
}

#[test]
fn one_project_uses_the_same_language_and_source_graph_in_check_prove_fmt_types_and_generate() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    project(root);
    let out = run(root, &["check", "--json", "--workers", "1", "--no-cache"]);
    assert!(out.status.success(), "{out:?}");
    let before = json_lines(&out);
    assert_eq!(before.len(), 2);
    assert!(before.iter().all(|r| r["passed"] == true && r["expectation_matched"] == true));
    let bug = before.iter().find(|r| r["model"] == "bug").unwrap();
    assert_eq!(bug["outcome"]["kind"], "invariant");
    let states: Vec<_> = bug["trace"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["state"]["n"].as_i64().unwrap())
        .collect();
    assert_eq!(states, [0, 1, 2]);

    let fmt = run(root, &["fmt", "spec/"]);
    assert!(fmt.status.success(), "{fmt:?}");
    let library = fs::read_to_string(root.join("spec/lib/counter.spock")).unwrap();
    assert!(library.contains("exists k:"));
    assert!(!library.contains("any k: 0..=1 {\n        any"), "{library}");
    let fmt_check = run(root, &["fmt", "--check", "spec/"]);
    assert!(fmt_check.status.success(), "{fmt_check:?}");
    let after = run(root, &["check", "--json", "--workers", "1", "--no-cache"]);
    assert!(after.status.success(), "{after:?}");
    let mut actual = json_lines(&after);
    let mut expected = before;
    for r in actual.iter_mut().chain(expected.iter_mut()) {
        r.as_object_mut().unwrap().remove("seconds");
    }
    assert_eq!(actual, expected);

    let proof = run(
        root,
        &[
            "prove",
            "spec/b.spock",
            "--model",
            "safe",
            "--json",
            "--workers",
            "1",
            "--timeout",
            "2",
            "--triage-depth",
            "0",
            "--no-cache",
        ],
    );
    assert!(proof.status.success(), "{proof:?}");
    let report = json_lines(&proof);
    assert_eq!(report.len(), 1);
    assert_eq!(report[0]["outcome"]["kind"], "proved");
    assert_eq!(report[0]["passed"], true);
    assert_eq!(report[0]["unchecked"], serde_json::json!([]));

    let types = run(root, &["types", "spec/b.spock", "--model", "safe"]);
    assert!(types.status.success(), "{types:?}");
    assert!(String::from_utf8_lossy(&types.stdout).contains("number"));
    let generated = run(root, &["generate", "spec/b.spock", "--model", "safe", "--json"]);
    assert!(generated.status.success(), "{generated:?}");
    assert!(serde_json::from_slice::<Value>(&generated.stdout).is_ok());
}

#[test]
fn entry_files_outside_cwd_and_explicit_source_roots_do_not_change_import_resolution() {
    let directory = tempfile::tempdir().unwrap();
    project(directory.path());
    let elsewhere = tempfile::tempdir().unwrap();
    let entry = directory.path().join("spec/b.spock");
    let out = run(
        elsewhere.path(),
        &[
            "check",
            entry.to_str().unwrap(),
            "--model",
            "safe",
            "--json",
            "--workers",
            "1",
            "--no-cache",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(json_lines(&out)[0]["distinct"], 3);

    put(directory.path(), "alternate/lib/counter.spock", LIBRARY);
    put(directory.path(), "entry.spock", MODELS);
    for command in ["check", "prove", "types", "generate"] {
        let mut args = vec![command, "entry.spock", "--root", "alternate", "--model", "safe"];
        if command == "check" {
            args.extend(["--workers", "1", "--no-cache"]);
        }
        if command == "prove" {
            args.extend(["--workers", "1", "--timeout", "2", "--triage-depth", "0", "--no-cache"]);
        }
        let output = run(directory.path(), &args);
        assert!(output.status.success(), "{command}: {output:?}");
    }
    put(directory.path(), "trace.jsonl", "{\"state\":{\"n\":0}}\n");
    let trace = run(
        directory.path(),
        &[
            "trace",
            "entry.spock",
            "trace.jsonl",
            "--root",
            "alternate",
            "--model",
            "safe",
            "--json",
        ],
    );
    assert!(trace.status.success(), "{trace:?}");
}

#[test]
fn a_rooted_cycle_is_reported_without_hiding_other_selected_models() {
    let directory = tempfile::tempdir().unwrap();
    project(directory.path());
    put(directory.path(), "spec/lib/a.spock", "use cycle;\n");
    put(directory.path(), "spec/cycle.spock", &format!("use lib/a;\n{MODELS}"));
    let output = run(directory.path(), &["check", "--json", "--workers", "1", "--no-cache"]);
    assert_eq!(output.status.code(), Some(150), "{output:?}");
    let reports = json_lines(&output);
    assert!(reports.iter().any(|r| r["model"] == "safe" && r["passed"] == true));
    assert!(
        reports.iter().any(|r| r["outcome"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("cycle -> lib/a -> cycle"))),
        "{reports:?}"
    );
}
