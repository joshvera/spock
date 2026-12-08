//! Human styling must never change the trace, including exact word values and no-ops.
use spock_engine::{Options, Outcome};
use spock_report::{Sources, TraceFile};

fn strip(text: &str) -> String {
    let mut chars = text.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            assert_eq!(chars.next(), Some('['));
            for code in chars.by_ref() {
                if code == 'm' {
                    break;
                }
                assert!(code.is_ascii_digit() || code == ';', "not an SGR sequence");
            }
        } else {
            out.push(c);
        }
    }
    out
}

const SPEC: &str = r#"
struct State { n: u64, counts: Map<u8, Int> }
impl State {
    action init() -> State { Self { n: 18446744073709551615u64, counts: {0u8 -> 0} } }
    action tick(self) -> State { Self { ..self, counts: self.counts.update(0u8, self.counts[0u8] + 1) } }
    fn small(self) -> Bool { self.counts[0u8] < 1 }
}
model m { init = State::init; next = State::tick; invariants = [State::small]; }
"#;

#[test]
fn styled_check_keeps_every_character_of_the_plain_report() {
    let program = spock_types::load("colors.spock", SPEC, None).unwrap();
    let report = spock_engine::check(
        &program,
        &Options { workers: 1, progress: false, max_distinct: Some(8), expected_distinct: None },
    );
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
    let sources = |color| Sources {
        spec: "colors.spock",
        source: SPEC,
        program: &program,
        files: &spock_report::Disk,
        color,
    };
    let plain = spock_report::check(&sources(false), &report);
    let styled = spock_report::check(&sources(true), &report);
    assert!(!plain.contains('\u{1b}'));
    assert!(styled.contains('\u{1b}'));
    assert_eq!(strip(&styled), plain);
    assert!(plain.contains("n = 18446744073709551615u64"));
    assert!(plain.contains("counts[0u8] = 1"));
    assert!(!plain.contains("counts[0u8] = 0\n"));
    // State updates and actions, not only the diagnostic, carry style.
    let steps = styled.split("a shortest behavior").nth(1).unwrap();
    assert!(steps.contains("\u{1b}[33m18446744073709551615u64"));
    assert!(steps.contains("\u{1b}[33m1"));
    assert!(steps.contains("State::tick"));
    let json = spock_report::json::report("colors.spock", &program, &report, None);
    assert!(!json.contains("\\u001b") && !json.contains('\u{1b}'));
}

#[test]
fn styled_trace_keeps_line_notes_unchanged_states_and_wide_values() {
    let program = spock_types::load("colors.spock", SPEC, None).unwrap();
    let text = r#"{"state":{}}
{"state":{"counts":[[{"type":"u8","value":"0"},0]]}}
{"action":"tick","args":[],"state":{"counts":[[{"type":"u8","value":"0"},9]]}}
"#;
    let trace = spock_types::trace(&program, "run.jsonl", text).unwrap();
    let report = spock_engine::validate(&program, &trace, &Default::default());
    let sources = |color| Sources {
        spec: "colors.spock",
        source: SPEC,
        program: &program,
        files: &spock_report::Disk,
        color,
    };
    let file = TraceFile { path: "run.jsonl", text, trace: &trace };
    let plain = spock_report::trace(&sources(false), &file, &report, &[]);
    let styled = spock_report::trace(&sources(true), &file, &report, &[]);
    assert!(plain.contains("(no change)"), "{plain}");
    assert!(plain.contains("// line 2"), "{plain}");
    assert_eq!(strip(&styled), plain);
    assert!(styled.contains("\u{1b}[2m(no change)"));
}
