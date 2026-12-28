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

#[test]
fn an_alias_checks_each_use_and_keeps_its_own_field_predicate() {
    let source =
        format!("type Pos = Int where self > 0;\n{}", MODEL.replace("where: Int", "where: Pos"));
    let formatted = spock_syntax::format(&source).unwrap();
    assert_eq!(spock_syntax::format(&formatted).unwrap(), formatted);
    let p = load("model.spock", &formatted, None).unwrap();
    let names =
        p.model.invariants.iter().map(|f| p.fns[f.index()].name.as_str()).collect::<Vec<_>>();
    assert_eq!(
        names,
        ["where State.where (Pos)", "where State.where", "where State", "State::where"]
    );
}

#[test]
fn ordinary_type_expansion_cannot_erase_an_alias_predicate() {
    let alias = "type Pos = Int where self > 0;";
    for unsupported in [
        "type Alias = Pos;",
        "const ZERO: Pos = 0;",
        "type Payload = | Value { x: Pos };",
        "fn identity(x: Pos) -> Int { x }",
        "type More = Map<Pos, Int>;",
        "type More = Seq<Pos>;",
        "type More = Option<Pos>;",
        "type More = (Bool, Pos);",
    ] {
        rejects(&format!("{alias}\n{unsupported}\n{MODEL}"), "direct type of a state field");
    }
    rejects(&format!("type Bad = Int where self + 1;\n{MODEL}"), "Bool");
    rejects(&format!("type All<T> = Set<T> where true;\n{MODEL}"), "generic aliases");
}

#[test]
fn an_imported_alias_keeps_its_module_and_guards_each_use() {
    struct Files;
    impl spock_types::Files for Files {
        fn read(&self, _: &str) -> Result<String, String> {
            Ok("const LIMIT: Int = 3; type Small = Int where self < LIMIT;".into())
        }
    }
    let source = "use sizes;
        struct State { x: sizes::Small, y: sizes::Small }
        impl State {
            action init() -> State { State { x: 1, y: 2 } }
            action next(self) -> State { self }
        }
        model m { init = State::init; next = State::next; }";
    let p = spock_types::load_all_with("spec/main.spock", source, None, &Files).unwrap();
    let names =
        p.model.invariants.iter().map(|f| p.fns[f.index()].name.as_str()).collect::<Vec<_>>();
    assert_eq!(names, ["where State.x (sizes::Small)", "where State.y (sizes::Small)"]);
}

#[test]
fn assumptions_alone_cannot_check_state_refinements() {
    let model = "fn yes() -> Bool { true }\nmodel m { assumptions = [yes]; }";
    for (declaration, check) in [
        ("struct State { x: Int } where false", "where State"),
        ("struct State { x: Int where x > 0 }", "where State.x"),
        ("type Small = Int where self <= 1;\nstruct State { x: Small }", "where State.x (Small)"),
    ] {
        rejects(&format!("{declaration}\n{model}"), &format!("`{check}` would check nothing"));
    }

    let source = format!("struct State {{ x: Int }}\n{model}");
    let p = load("model.spock", &source, None).unwrap();
    assert_eq!(p.model.assumptions.len(), 1);
    assert!(p.model.invariants.is_empty());
}

#[test]
fn a_checked_field_does_not_excuse_unchecked_occurrences_of_its_type() {
    let source = r#"
type Positive = Int where self > 0;
struct Record { n: Positive }
struct State { item: Record }
impl State {
    action init() -> State { State { item: Record { n: 1 } } }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; }
"#;
    let p = load("m.spock", source, None).unwrap();
    let clauses = &p.model.invariants;
    assert_eq!(clauses.len(), 1);
    let f = &p.fns[clauses[0].index()];
    assert_eq!(f.name, "where State.item (Record.n (Positive))");
    assert_eq!(&source[f.span.lo as usize..f.span.hi as usize], "self > 0");
    rejects(&format!("const BAD: Record = Record {{ n: 0 }};\n{source}"), "constant");
    for (ty, value) in [
        ("Seq<Record>", "[]"),
        ("Option<Record>", "None"),
        ("Outer", "Outer { hidden: Record { n: 0 } }"),
    ] {
        let input = source
            .replace("struct State { item: Record }", &format!("struct Outer {{ hidden: Record }}\nstruct State {{ item: Record, other: {ty} }}"))
            .replace("item: Record { n: 1 }", &format!("item: Record {{ n: 1 }}, other: {value}"));
        rejects(&input, "container or deeper");
    }
}
