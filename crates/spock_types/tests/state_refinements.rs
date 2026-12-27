//! Front-end checks for the supported subset of RFD0009 `where`.
use spock_types::load;

const MODEL: &str = r#"
struct State { where: Int where where >= 0 } where self.where()
impl State {
    action init() -> State { State { where: 0 } }
    action next(self) -> State { self }
    fn where(self) -> Bool { self.where <= 1 }
}
model m { init = State::init; next = State::next; invariants = [State::where]; }
"#;

#[test]
fn contextual_clauses_round_trip_and_keep_explicit_invariants() {
    let formatted = spock_syntax::format(MODEL).unwrap();
    assert_eq!(spock_syntax::format(&formatted).unwrap(), formatted);
    let p = load("model.spock", &formatted, None).unwrap();
    let invariants = p.model.invariants.iter().map(|f| &p.fns[f.index()]).collect::<Vec<_>>();
    let names = invariants.iter().map(|f| f.name.as_str()).collect::<Vec<_>>();
    assert_eq!(names, ["where State.where", "where State", "State::where"]);
    let span = invariants[0].span;
    assert_eq!(&formatted[span.lo as usize..span.hi as usize], "where >= 0");
}

fn rejects(source: &str, message: &str) {
    let e = load("model.spock", source, None).unwrap_err();
    assert!(e.message.contains(message), "expected {message}, got {e:?}");
}

#[test]
fn every_clause_must_be_well_typed() {
    rejects(&MODEL.replace("where >= 0", "where + 1"), "Bool");
    rejects(&MODEL.replace("self.where()", "self.missing"), "missing");
}

#[test]
fn unsupported_positions_never_lose_their_predicate() {
    rejects(&format!("struct Box<T> {{ v: T }} where true\n{MODEL}"), "generic");
    rejects(&format!("type Tag = | V {{ n: Int where n > 0 }};\n{MODEL}"), "variant payload");
    rejects(&format!("const C: Seq<State> = [];\n{MODEL}"), "constant");
    rejects(&format!("struct Other {{ n: Int }} where self.n > 0\n{MODEL}"), "state struct");
}

#[test]
fn an_imported_predicate_resolves_names_in_its_declaring_module() {
    struct Files;
    impl spock_types::Files for Files {
        fn read(&self, path: &str) -> Result<String, String> {
            assert!(path.ends_with("counter.spock"), "{path}");
            Ok("const LIMIT: Int = 3;
                struct State { x: Int } where self.x <= LIMIT
                impl State {
                    action init() -> State { State { x: 1 } }
                    action next(self) -> State { self }
                }"
            .into())
        }
    }
    let source = "use counter;
        model m { init = counter::State::init; next = counter::State::next; }";
    let p = spock_types::load_all_with("spec/main.spock", source, None, &Files).unwrap();
    let check = &p.fns[p.model.invariants[0].index()];
    assert_eq!(check.name, "where counter::State");
    assert_eq!(p.files[check.span.file as usize], "spec/counter.spock");
}
