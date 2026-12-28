//! End-to-end tests for Unicode `Char` and UTF-8 `String` values across checking, matching,
//! sets/maps, and JSON/text traces.

use spock_engine::{Options, Outcome, check};
use spock_ir::Program;

fn load(source: &str, model: &str) -> Program {
    spock_types::load("text.spock", source, Some(model))
        .unwrap_or_else(|d| panic!("{}", d.render("text.spock", source)))
}

#[test]
fn unicode_char_and_utf8_string_operations_and_state_dedup() {
    let src = r#"
struct State {
    text: String,
    last: Char,
    seen: Set<String>,
    counts: Map<String, Int>,
}

impl State {
    action init() -> State {
        State {
            text: "hi",
            last: '!',
            seen: {"hi"},
            counts: {"hi" -> 1},
        }
    }

    action append_vulcan(self) -> State {
        require self.text.len() < 4;
        let next = self.text ++ "🖖";
        State {
            text: next,
            last: '🖖',
            seen: self.seen | {next},
            counts: self.counts.update(next, next.byte_len()),
        }
    }

    action append_kanji(self) -> State {
        require self.text.len() < 4;
        let ch = '\u{65E5}';
        let next = self.text.concat(ch.to_string());
        State {
            text: next,
            last: ch,
            seen: self.seen | {next},
            counts: self.counts.update(next, next.byte_len()),
        }
    }

    action next(self) -> State {
        any {
            self.append_vulcan(),
            self.append_kanji(),
        }
    }

    fn unicode_invariants(self) -> Bool {
        let s = "hi🖖日";
        s.len() == 4
            && s.byte_len() == 9
            && s[0] == 'h'
            && s[2] == '🖖'
            && s[3] == '日'
            && s.slice(1, 3) == "i🖖"
            && s.contains("🖖")
            && s.starts_with("hi")
            && s.ends_with("日")
            && String::from_chars(s.chars()) == s
            && s.bytes().len() == 9
            && '🖖'.code() == 128406
            && '🖖'.len_utf8() == 4
            && !'🖖'.is_ascii()
            && 'a'.is_ascii()
            && 'a' < 'b'
            && "alpha" < "beta"
            && Char::from_code(128406) == Some('🖖')
            && Char::from_code(55296) == None
            && Char::from_code(-1) == None
            && match self.last {
                '!' | '🖖' | '日' => true,
                _ => false,
            }
            && match self.text {
                "hi" => self.last == '!',
                _ => self.text.starts_with("hi") && self.text.len() >= 3,
            }
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::unicode_invariants];
    deadlock = false;
}
"#;
    let program = load(src, "m");
    let report = check(&program, &Options { workers: 1, progress: false, ..Options::default() });
    assert_eq!(report.outcome, Outcome::Ok, "unexpected outcome: {report:?}");
    assert_eq!(report.distinct, 7);
}

#[test]
fn string_and_char_json_trace_conformance() {
    let src = r#"
struct State {
    msg: String,
    ch: Char,
}

impl State {
    action init() -> State {
        State { msg: "ok", ch: 'a' }
    }

    action push(self, c: Char) -> State {
        State { msg: self.msg ++ c.to_string(), ch: c }
    }

    action next(self) -> State {
        any c in {'b', '🖖'} {
            self.push(c)
        }
    }
}

model m {
    init = State::init;
    next = State::next;
}
"#;
    let program = load(src, "m");
    let trace_json = concat!(
        r#"{"state": {"msg": "ok", "ch": "a"}}"#,
        "\n",
        r#"{"action": "State::push", "args": ["🖖"], "state": {"msg": "ok🖖", "ch": "🖖"}}"#,
        "\n",
    );
    let trace = spock_types::trace(&program, "trace.json", trace_json).unwrap_or_else(|e| {
        panic!("trace parse failed: {}", e[0].render("trace.json", trace_json))
    });
    let report = spock_engine::validate(&program, &trace, &spock_engine::trace::Options::default());
    assert!(
        matches!(report.outcome, spock_engine::trace::Outcome::Matches { .. }),
        "unexpected: {report:?}"
    );
}
