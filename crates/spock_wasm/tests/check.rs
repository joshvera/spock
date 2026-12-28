//! `check`, natively: the report `spock check --json` prints, and what `spock check` prints,
//! by the same code.

mod common;

use common::timeless;
use serde_json::Value;
use spock_wasm::{CheckOptions, check_report, options_of};

fn spec(file: &str) -> String {
    let path = format!("{}/../../specs/{file}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn check(source: &str, options: &str) -> Value {
    let options: CheckOptions = options_of(options).expect("the options");
    serde_json::from_str(&check_report(source, &options)).expect("a report is JSON")
}

#[test]
fn a_violation_is_reported_with_its_trace() {
    let report = check(&spec("die_hard.spock"), r#"{"path": "specs/die_hard.spock"}"#);
    assert_eq!(report["spec"], "specs/die_hard.spock");
    assert_eq!(report["outcome"]["kind"], "invariant");
    assert_eq!(report["outcome"]["name"], "State::not_solved");
    assert_eq!(report["trace"].as_array().map(Vec::len), Some(7));
    assert_eq!(report.get("text"), None, "text only when asked");
}

#[test]
fn the_text_is_what_spock_check_prints() {
    let options = r#"{"path": "specs/die_hard.spock", "text": true}"#;
    let report = check(&spec("die_hard.spock"), options);
    let text = timeless(report["text"].as_str().expect("the text"));
    let error = "error: invariant State::not_solved is violated\n  --> specs/die_hard.spock:";
    assert!(text.starts_with(error), "{text}");
    let behavior = "a shortest behavior to a state that violates it, 7 states:\n  \
                    1  State::init\n       big = 0\n       small = 0\n  2  State::next\n";
    assert!(text.contains(behavior), "{text}");
    let summary = "die_hard: 14 distinct states, depth 7 (73 generated in T s)\n\
                   🖖 \"Highly illogical.\" — Spock\n";
    assert!(text.ends_with(summary), "{text}");
}

#[test]
fn a_model_that_holds_prints_one_line() {
    let report = check(&spec("tcommit.spock"), r#"{"model": "three_rms", "text": true}"#);
    let text = timeless(report["text"].as_str().expect("the text"));
    assert_eq!(text, "three_rms: ok, 34 distinct states, depth 7 (94 generated in T s) 🖖\n");
}

#[test]
fn a_model_that_holds_has_tlcs_counts() {
    let report = check(&spec("tcommit.spock"), r#"{"model": "three_rms"}"#);
    assert_eq!(report["outcome"]["kind"], "ok");
    assert_eq!((report["distinct"].as_u64(), report["depth"].as_u64()), (Some(34), Some(7)));
    assert_eq!(report["spec"], "spec.spock");
}

#[test]
fn a_spec_error_is_located_in_the_spec() {
    let report = check("type Pid = 0..=1;\nmodel m { init = nope; }\n", "{}");
    assert_eq!(report["outcome"]["kind"], "error");
    assert_eq!(report["outcome"]["location"]["file"], "spec.spock");
    assert_eq!(report["outcome"]["location"]["line"], 2);
}

#[test]
fn a_spec_errors_text_shows_where_it_is() {
    let report = check("type Pid = 0..=1;\nmodel m { init = nope; }\n", r#"{"text": true}"#);
    let text = "error: there's no function nope\n --> spec.spock:2:18\n  |\n\
                2 | model m { init = nope; }\n  |                  ^^^^\n";
    assert_eq!(report["text"], text);
}

#[test]
fn the_cap_on_distinct_states_stops_the_check() {
    let report = check(&spec("tcommit.spock"), r#"{"model": "three_rms", "maxDistinct": 5}"#);
    assert_eq!(report["outcome"]["kind"], "error");
    let message = report["outcome"]["message"].as_str().expect("a message");
    assert!(message.starts_with("stopped after"), "{message}");
}

#[test]
fn unknown_options_are_refused() {
    let err = options_of::<CheckOptions>(r#"{"modle": "m"}"#).expect_err("a typo");
    assert!(err.contains("unknown field `modle`"), "{err}");
}

#[test]
fn files_option_resolves_used_modules_and_locates_errors_issue_27() {
    let main_spec = r#"
use helper::Helper;

struct State {
    n: Int,
}

impl State {
    action init() -> State {
        State { n: Helper::start() }
    }

    action next(self) -> State {
        require self.n < 2;
        State { n: self.n + 1 }
    }
}

model m {
    init = State::init;
    next = State::next;
    deadlock = false;
}
"#;
    let helper_ok = r#"
struct Helper {}
impl Helper {
    fn start() -> Int { 0 }
}
"#;
    let opts = serde_json::json!({
        "path": "main.spock",
        "files": { "helper.spock": helper_ok },
    });
    let report = check(main_spec, &opts.to_string());
    assert_eq!(report["outcome"]["kind"], "ok", "{report}");
    assert_eq!(report["distinct"], 3);

    // Without `files`, the missing-files error preserves the historical NO_FILES message.
    let no_files = check(main_spec, r#"{"path": "main.spock"}"#);
    assert_eq!(no_files["outcome"]["kind"], "error");
    assert!(
        no_files["outcome"]["message"]
            .as_str()
            .unwrap()
            .contains("the wasm build checks only the file it is given"),
        "{no_files}"
    );

    // An error inside the used module locates the exact file and line.
    let helper_bad = "struct Helper {}
impl Helper {
    fn start() -> Int { nope }
}
";
    let bad_opts = serde_json::json!({
        "path": "main.spock",
        "text": true,
        "files": { "helper.spock": helper_bad },
    });
    let bad = check(main_spec, &bad_opts.to_string());
    assert_eq!(bad["outcome"]["kind"], "error", "{bad}");
    assert_eq!(bad["outcome"]["location"]["file"], "helper.spock");
    assert_eq!(bad["outcome"]["location"]["line"], 3);
    assert!(bad["text"].as_str().unwrap().contains("helper.spock:3:"), "{bad}");
}

#[test]
fn worker_budgets_cap_generated_states_and_memory_issue_29() {
    let gen_capped = check(&spec("tcommit.spock"), r#"{"model": "three_rms", "maxGenerated": 10}"#);
    assert_eq!(gen_capped["outcome"]["kind"], "error", "{gen_capped}");
    let msg = gen_capped["outcome"]["message"].as_str().expect("message");
    assert!(msg.contains("generated states (limit 10)"), "{msg}");

    let mem_capped =
        check(&spec("tcommit.spock"), r#"{"model": "three_rms", "maxMemoryBytes": 1}"#);
    assert_eq!(mem_capped["outcome"]["kind"], "error", "{mem_capped}");
    let msg = mem_capped["outcome"]["message"].as_str().expect("message");
    assert!(msg.contains("Out of available memory"), "{msg}");
}
