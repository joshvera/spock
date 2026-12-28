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
        "fn input() -> Int { let x: Pos = 0; x }",
        "type Alias = Pos; fn input() -> Int { let x: Alias = 0; x }",
        "type More = Seq<Pos>; fn input() -> Int { let xs: More = [0]; xs[0] }",
        "fn input(x: fn(Pos) -> Int) -> Bool { true }",
    ] {
        rejects(&format!("{alias}\n{unsupported}\n{MODEL}"), "concrete callable signature");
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
fn each_occurrence_keeps_its_predicate_even_at_different_depths() {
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
    let bound = format!("const BAD: Record = Record {{ n: 0 }};\n{source}");
    let p = load("m.spock", &bound, None).unwrap();
    p.validate().unwrap();
    assert!(p.has_contracts());
    assert!(p.model.assumptions.is_empty());
    for (ty, value) in [
        ("Seq<Record>", "[]"),
        ("Option<Record>", "None"),
        ("Outer", "Outer { hidden: Record { n: 0 } }"),
    ] {
        let input = source
            .replace("struct State { item: Record }", &format!("struct Outer {{ hidden: Record }}\nstruct State {{ item: Record, other: {ty} }}"))
            .replace("item: Record { n: 1 }", &format!("item: Record {{ n: 1 }}, other: {value}"));
        let p = load("m.spock", &input, None).unwrap();
        p.validate().unwrap();
        let names =
            p.model.invariants.iter().map(|f| p.fns[f.index()].name.as_str()).collect::<Vec<_>>();
        assert_eq!(
            names,
            ["where State.item (Record.n (Positive))", "where State.other (Record.n (Positive))"]
        );
    }
}

#[test]
fn aliases_guard_their_own_collection_positions() {
    let source = r#"
        type Pos = Int where self > 0;
        struct State { a: Seq<Option<Pos>>, b: Map<Pos,Pos>, c: (Set<Pos>, Int), d: Result<Pos, Pos> }
        impl State {
            action init() -> State { State { a: [Some(1),None], b: { k -> k for k in {1} }, c: ({1},0), d: Ok(1) } }
            action next(self) -> State { self }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let p = load("m.spock", source, None).unwrap();
    p.validate().unwrap();
    let labels =
        p.model.invariants.iter().map(|id| p.fns[id.index()].name.as_str()).collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            "where State.a (Pos[].Some)",
            "where State.b (Pos.key)",
            "where State.b (Pos.value)",
            "where State.c (Pos.0[])",
            "where State.d (Pos.Ok)",
            "where State.d (Pos.Err)"
        ]
    );
}

#[test]
fn abstract_constants_are_assumed_but_initializers_must_establish_each_predicate() {
    use spock_ir::{Builtin, ContractOwner, ExprKind as K};
    let src = format!("type Pos = Int where self > 0; const A: (Pos, Seq<Pos>);\n{MODEL}");
    let p = spock_types::load_abstract("m.spock", &src, None).unwrap();
    p.validate().unwrap();
    assert_eq!(p.model.assumptions.len(), 2);
    assert!(!p.has_contracts());
    let bound = src.replace("Seq<Pos>);", "Seq<Pos>) = (1,[0]);");
    let p = load("m.spock", &bound, None).unwrap();
    p.validate().unwrap();
    assert!(p.model.assumptions.is_empty());
    let K::Call(id, args) = &p.consts[0].value.as_ref().unwrap().kind else { panic!() };
    assert!(args.is_empty());
    let f = &p.fns[id.index()];
    assert_eq!(f.name, "where const A");
    let mut checks = 0;
    f.body.visit(&mut |e| {
        if let K::Builtin(Builtin::Contract { owner, post }, args) = &e.kind {
            assert_eq!(*owner, ContractOwner::Function(*id));
            assert!(*post);
            assert_eq!(args.len(), 2);
            assert_eq!(&bound[e.span.lo as usize..e.span.hi as usize], "self > 0");
            checks += 1;
        }
    });
    assert_eq!(checks, 2);
}

#[test]
fn a_predicate_cannot_turn_a_constant_into_a_cycle() {
    let src = format!("type Bound = Int where self <= LIMIT; const LIMIT: Bound = 1;\n{MODEL}");
    rejects(&src, "needs itself");
}

#[test]
fn a_recursive_variant_checks_all_reachable_records() {
    let src = r#"
        struct Item { n: Int where n >= 0 }
        type List = | Empty | More(Item, List);
        struct State { a: List }
        impl State {
            action init() -> State { State { a: Empty } }
            action next(self) -> State { self }
        }
        model m {init = State::init; next = State::next;}
    "#;
    let p = load("m.spock", src, None).unwrap();
    p.validate().unwrap();
    assert_eq!(p.model.invariants.len(), 1);
    assert!(p.fns.iter().any(|f| f.recursive && f.name.starts_with("where List")));
}

#[test]
fn a_refined_alias_inherits_all_predicates_even_through_forward_references() {
    let decl = r#"
        type List = Seq<Count> where self.len() > 0;
        type Count = Small;
        type Small = Pos where self < 10;
        type Pos = Int where self > 0;
        type Also = List;
        struct State { xs: Also }
        impl State {
            action init() -> State { State { xs: [1] } }
            action next(self) -> State { self }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let p = load("m.spock", decl, None).unwrap();
    p.validate().unwrap();
    let spans = p
        .model
        .invariants
        .iter()
        .map(|id| {
            let s = p.fns[id.index()].span;
            &decl[s.lo as usize..s.hi as usize]
        })
        .collect::<Vec<_>>();
    assert_eq!(spans, ["self > 0", "self < 10", "self.len() > 0"]);
    rejects(&decl.replace("type Pos = Int", "type Pos = Count"), "defined in terms of itself");
}

#[test]
fn named_and_positional_variant_arguments_retain_their_own_alias_checks() {
    let source = r#"
        type Pos = Int where self > 0;
        type Payload = | Blank | Count(Pos, Pos) | Bundle { xs: Seq<Pos> };
        struct State { a: Option<Payload> }
        impl State {
            action init() -> State { State { a: Some(Count(1,2)) } }
            action next(self) -> State { self }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let p = load("m.spock", source, None).unwrap();
    p.validate().unwrap();
    let labels =
        p.model.invariants.iter().map(|id| p.fns[id.index()].name.as_str()).collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            "where State.a (Payload.Count.0 (Pos))",
            "where State.a (Payload.Count.1 (Pos))",
            "where State.a (Payload.Bundle.xs (Pos[]))"
        ]
    );
}

#[test]
fn guarded_chains_keep_builtins_and_disallow_shadowing() {
    let model = MODEL.replace("where: Int", "where: Value");
    for name in ["Self", "u32", "f32"] {
        let src = format!("type Value = Int where self > 0; type {name} = Value;\n{model}");
        rejects(&src, "shadow");
    }
    for name in ["Rational", "String", "Char", "f32", "u32"] {
        let src = format!("type X = {name} where true;\n{MODEL}");
        load("m.spock", &src, None).unwrap();
    }
}

#[test]
fn signature_refinements_run_before_explicit_contracts_on_the_same_parameters_and_result() {
    use spock_ir::{Builtin, ContractOwner, ExprKind as K, LocalId};
    let src = format!(
        r#"
        type Small = Pos where self < 10;
        type Pos = Int where self > 0;
        fn pair(x: Small, y: Seq<Pos>) -> (Int, Small)
            requires y.len() > 0
            ensures true
        {{ (x, y[0]) }}
        {MODEL}
    "#
    );
    let p = load("m.spock", &src, None).unwrap();
    p.validate().unwrap();
    let f = p.fns.iter().find(|f| f.name == "pair").unwrap();
    let mut e = &f.body;
    let mut positions = Vec::new();
    let mut result = None;
    while let K::Let { local, value, body } = &e.kind {
        e = body;
        let K::Builtin(Builtin::Contract { owner, post }, args) = &value.kind else {
            result = Some(*local);
            continue;
        };
        assert!(matches!(owner, ContractOwner::Function(_)));
        assert_eq!(owner.name(&p), "pair");
        let text = &src[value.span.lo as usize..value.span.hi as usize];
        let local = match &args[0].kind {
            K::Call(_, values) => {
                let K::Local(actual) = values[0].kind else { panic!() };
                if *post {
                    assert_eq!(Some(actual), result);
                }
                Some(actual)
            }
            _ => None,
        };
        positions.push((*post, local, text));
    }
    assert_eq!(
        positions,
        [
            (false, Some(LocalId(0)), "self > 0"),
            (false, Some(LocalId(0)), "self < 10"),
            (false, Some(LocalId(1)), "self > 0"),
            (false, None, "requires y.len() > 0"),
            (true, result, "self > 0"),
            (true, result, "self < 10"),
            (true, None, "ensures true"),
        ]
    );
}

#[test]
fn imported_predicates_guard_action_arguments_without_binding_the_receiver() {
    use spock_ir::{Builtin, ExprKind as K, LocalId, Step};
    struct Files;
    impl spock_types::Files for Files {
        fn read(&self, _: &str) -> Result<String, String> {
            Ok("type Pos = Int where self > 0;".into())
        }
    }
    let src = r#"use limits;
        struct State { x: Int }
        impl State {
            action init() -> State { State { x: 1 } }
            action update(self, x: limits::Pos) -> State { State { x } }
            action next(self) -> State { self.update(0) }
        }
        model m { init = State::init; next = State::next; expect = contract(State::update); }
    "#;
    let p = spock_types::load_all_with("spec/m.spock", src, None, &Files).unwrap();
    let a = p.actions.iter().find(|a| a.name == "State::update").unwrap();
    let Step::Let { value, .. } = &a.body else { panic!() };
    assert_eq!(p.files[value.span.file as usize], "spec/limits.spock");
    let K::Builtin(Builtin::Contract { owner, post: false }, args) = &value.kind else { panic!() };
    assert_eq!(owner.name(&p), "State::update");
    let K::Call(_, values) = &args[0].kind else { panic!() };
    assert_eq!(values[0].kind, K::Local(LocalId(1)));
}

#[test]
fn an_implicit_return_contract_is_available_as_a_suite_expectation() {
    let model =
        MODEL.replace("next = State::next;", "next = State::next; expect = contract(zero);");
    let source = format!("type Pos = Int where self > 0; fn zero() -> Pos {{ 0 }}\n{model}");
    let loaded = spock_types::load_with_expect("m.spock", &source, None).unwrap();
    assert_eq!(loaded.expect, spock_types::Expect::Contract(Some("zero".to_owned())));
}

#[test]
fn an_unrelated_refinement_cannot_change_the_resolution_of_builtin_numbers() {
    let source = format!(
        "type Small = Int where true; type u32 = Bool; fn f(x: u32) -> u32 {{ x }}\n{MODEL}"
    );
    let p = load("m.spock", &source, None).unwrap();
    let f = p.fns.iter().find(|f| f.name == "f").unwrap();
    assert!(matches!(p.ty(f.ret), spock_ir::Type::BitVec(_)));
}

#[test]
fn shared_tuple_aliases_keep_shared_predicates_and_compact_names() {
    let mut source = "type A0 = Int where self > 0;\n".to_string();
    for n in 0..12 {
        source.push_str(&format!("type A{} = (A{n}, A{n});\n", n + 1));
    }
    source.push_str("fn accept(values: A12) -> Bool { true }\n");
    source.push_str(MODEL);
    let p = load("m.spock", &source, None).unwrap();
    assert!(p.fns.len() < 60);
    assert!(p.fns.iter().all(|f| f.name.len() < 100));
}
