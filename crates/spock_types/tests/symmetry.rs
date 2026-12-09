//! Warnings for a `symmetry` that a `choose` may break (RFD0007).

use spock_types::load_warned;

/// A model where the least-match `choose` breaks the symmetry: without it, adding `b` and
/// then `a` picks `a`, which isn't the first added, and `picks_first` fails; with it, the
/// state after adding `b` is a renaming of the one after adding `a`, so the search never
/// adds `a` second and reports ok.
const PICK: &str = "
type P;

struct State {
    first: Option<P>,
    seen: Set<P>,
    picked: Option<P>,
}

impl State {
    action init() -> State {
        State { first: None, seen: {}, picked: None }
    }

    action add(self, p: P) -> State {
        require !(p in self.seen);
        let first = if self.first == None { Some(p) } else { self.first };
        Self { ..self, first: first, seen: self.seen | {p} }
    }

    action pick(self) -> State {
        require self.seen.len() == 2 && self.picked == None;
        Self { ..self, picked: Some(choose p in self.seen { true }) }
    }

    action next(self) -> State {
        any {
            any p: P { self.add(p) },
            self.pick(),
        }
    }

    fn picks_first(self) -> Bool {
        self.picked == None || self.picked == self.first
    }

    fn first_seen(self) -> Bool {
        match self.first {
            None => true,
            Some(f) => (choose p: P { Some(p) == self.first && p == f }) in self.seen,
        }
    }
}

model plain {
    type P = {a, b};
    init = State::init;
    next = State::next;
    invariants = [State::picks_first, State::first_seen];
    deadlock = false;
}

model sym {
    ..plain;
    symmetry = [P];
}
";

#[test]
fn a_least_match_choose_under_symmetry_warns() {
    let (_, warnings) = load_warned("pick.spock", PICK, Some("sym"), false).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].code, "symmetry-choose");
    let w = &warnings[0].diagnostic;
    assert!(w.warning);
    assert!(w.message.starts_with("symmetry over P may stop the check"), "{}", w.message);
    assert_eq!(&PICK[w.span.lo as usize..w.span.hi as usize], "choose p in self.seen { true }");
    let notes: Vec<&str> = w.notes.iter().map(|(_, n)| n.as_str()).collect();
    assert!(notes.iter().any(|n| n.starts_with("fix: ")), "{notes:?}");
    assert!(notes.contains(&"model sym declares the symmetry here"), "{notes:?}");
    assert!(
        notes.contains(
            &"verify: model plain checks this spec without a symmetry; check that it gives \
              the same answer"
        ),
        "{notes:?}"
    );
    let rendered = w.render("pick.spock", PICK);
    assert!(rendered.starts_with("warning: symmetry over P"), "{rendered}");
}

#[test]
fn no_symmetry_no_warning() {
    let (_, warnings) = load_warned("pick.spock", PICK, Some("plain"), false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn a_choose_the_condition_pins_doesnt_warn() {
    // `first_seen`'s `choose` has `Some(p) == self.first` as a conjunct: one value at most.
    let source = PICK.replace("Some(choose p in self.seen { true })", "self.first");
    let (_, warnings) = load_warned("pick.spock", &source, Some("sym"), false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn a_model_without_a_plain_sibling_is_told_how_to_write_one() {
    let source = PICK.replace("model plain {", "model base {").replace("..plain;", "..base;");
    let source = source.replace(
        "    deadlock = false;\n}\n\nmodel sym",
        "    deadlock = false;\n    symmetry = [P];\n}\n\nmodel sym",
    );
    let (_, warnings) = load_warned("pick.spock", &source, Some("sym"), false).unwrap();
    let notes: Vec<&str> = warnings[0].diagnostic.notes.iter().map(|(_, n)| n.as_str()).collect();
    assert!(
        notes.iter().any(|n| n.contains("`model sym_plain { ..sym; symmetry = []; }`")),
        "{notes:?}"
    );
}

#[test]
fn code_the_search_doesnt_run_doesnt_warn() {
    let source = PICK.replace(
        "    fn picks_first(self) -> Bool {",
        "    fn unused(self) -> Option<P> {\n        Some(choose p in self.seen { true })\n    }\n\n    fn picks_first(self) -> Bool {",
    );
    let source = source.replace("Some(choose p in self.seen { true }) }", "self.first }");
    let (_, warnings) = load_warned("pick.spock", &source, Some("sym"), false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
}
