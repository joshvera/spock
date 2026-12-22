//! `Nat` in the front end (RFD0018): where an `Int` crosses into a `Nat`, and where it doesn't.

use spock_ir::{Builtin, Expr, ExprKind, Program, Type};

const SOURCE: &str = r#"
    const LIMIT: Nat;
    const OFFSET: Int;
    const START: Nat = LIMIT - OFFSET;
    struct State { n: Nat, seen: Set<Nat>, last: Option<Nat>, counts: Map<Int, Nat>, log: Seq<Nat> }
    impl State {
        action init() -> State {
            State { n: 0, seen: {}, last: None, counts: {}, log: [] }
        }
        action step(self, k: Int) -> State {
            Self {
                n: self.n - 1,
                seen: self.seen | {k},
                last: Some(k),
                counts: self.counts.update(k, k),
                log: self.log.push(k),
            }
        }
        action next(self) -> State { any k in {0, 1} { self.step(k) } }
    }
    fn param(n: Nat) -> Int { n }
    fn result(i: Int) -> Nat { i }
    fn literal() -> Nat { 7 }
    fn annotated(i: Int) -> Int { let n: Nat = i; n }
    fn sum(a: Nat, b: Nat) -> Nat { a + b * 2 / 3 % 4 }
    fn difference(a: Nat, b: Nat) -> Int { a - b }
    fn mixed(a: Nat, i: Int) -> Int { a + i }
    fn negated(a: Nat) -> Int { -a }
    fn int_literals() -> Int { 1 + 2 }
    fn branches(c: Bool, n: Nat) -> Int { if c { n } else { -1 } }
    fn same_branches(c: Bool, m: Nat, n: Nat) -> Nat { if c { m } else { n } }
    fn arms(o: Option<Int>, n: Nat) -> Int { match o { Some(i) => n, None => -1 } }
    fn elements(n: Nat) -> Set<Int> { {n, -1} }
    fn nat_elements(m: Nat, n: Nat) -> Set<Nat> { {m, n} }
    fn pairs(n: Nat) -> Map<Int, Int> { {0 -> n, 1 -> -1} }
    fn member(s: Set<Nat>) -> Bool { -1 in s }
    fn has(m: Map<Nat, Bool>) -> Bool { m.contains_key(-1) }
    fn without(s: Set<Nat>, i: Int) -> Set<Nat> { s - {i} }
    fn least(s: Set<Nat>) -> Nat { s.min() }
    fn explicit(i: Int) -> Nat { i.to_nat() }
    fn compare(n: Nat) -> Bool { n == -1 && n < 3 }
    model m { const LIMIT = 3; const OFFSET = 1; init = State::init; next = State::next; }
"#;

fn load(source: &str) -> Program {
    spock_types::load("nat.spock", source, None)
        .unwrap_or_else(|d| panic!("{}", d.render("nat.spock", source)))
}

/// The first error loading `source`.
fn error(source: &str) -> String {
    match spock_types::load("nat.spock", source, None) {
        Ok(_) => panic!("expected an error"),
        Err(d) => d.render("nat.spock", source),
    }
}

fn body<'p>(p: &'p Program, name: &str) -> &'p Expr {
    &p.fns.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("fn {name}")).body
}

/// How many `Int`s cross into a `Nat` in `e`.
fn boundaries(e: &Expr) -> usize {
    let mut n = 0;
    e.visit(&mut |e| n += usize::from(matches!(e.kind, ExprKind::Builtin(Builtin::ToNat, _))));
    n
}

fn shown(p: &Program, e: &Expr) -> String {
    p.show(e.ty)
}

#[test]
fn an_int_crosses_into_a_nat_only_at_a_checked_boundary() {
    let p = load(SOURCE);
    assert!(p.validate().is_ok());
    // A `Nat` is an `Int` without a check; an `Int` becomes a `Nat` through `ToNat`.
    assert_eq!(boundaries(body(&p, "param")), 0);
    assert_eq!(boundaries(body(&p, "result")), 1);
    assert_eq!(boundaries(body(&p, "annotated")), 1);
    assert_eq!(boundaries(body(&p, "explicit")), 1);
    // A literal `>= 0` is a `Nat` as written.
    let literal = body(&p, "literal");
    assert_eq!((boundaries(literal), shown(&p, literal)), (0, "Nat".into()));
    // A constant is checked when it's evaluated.
    let start = p.consts.iter().find(|c| c.name == "START").unwrap();
    assert_eq!(boundaries(start.value.as_ref().unwrap()), 1);
    // In a state: the field, the set element, the option payload and the map value; the
    // sequence element is checked where it's pushed.
    let step = &p.actions.iter().find(|a| a.name == "State::step").unwrap().body;
    let mut crossings = 0;
    step.visit(
        &mut |e| crossings += usize::from(matches!(e.kind, ExprKind::Builtin(Builtin::ToNat, _))),
        &mut |_| {},
    );
    assert_eq!(crossings, 5);
}

#[test]
fn arithmetic_keeps_naturals_natural_and_subtraction_is_an_int() {
    let p = load(SOURCE);
    for (name, ty) in [
        ("sum", "Nat"),
        ("difference", "Int"),
        ("mixed", "Int"),
        ("negated", "Int"),
        // Without a `Nat` operand, arithmetic is as it was: `Int`.
        ("int_literals", "Int"),
        ("least", "Nat"),
    ] {
        assert_eq!(shown(&p, body(&p, name)), ty, "{name}");
    }
    assert_eq!(boundaries(body(&p, "sum")), 0);
    assert_eq!(boundaries(body(&p, "difference")), 0);
}

#[test]
fn siblings_without_a_declared_type_widen_to_int_instead_of_failing() {
    let p = load(SOURCE);
    for (name, ty) in [
        ("branches", "Int"),
        ("same_branches", "Nat"),
        ("arms", "Int"),
        ("elements", "Set<Int>"),
        ("nat_elements", "Set<Nat>"),
        ("pairs", "Map<Int, Int>"),
    ] {
        let e = body(&p, name);
        assert_eq!(shown(&p, e), ty, "{name}");
        assert_eq!(boundaries(e), 0, "{name}");
    }
}

#[test]
fn a_value_only_compared_with_nats_may_be_negative() {
    let p = load(SOURCE);
    for name in ["member", "has", "compare"] {
        assert_eq!(boundaries(body(&p, name)), 0, "{name}");
    }
    // `s - {i}` only drops elements: no check on `i`, and the result is still `Set<Nat>`.
    let without = body(&p, "without");
    assert_eq!((boundaries(without), shown(&p, without)), (0, "Set<Nat>".into()));
}

#[test]
fn a_negative_literal_never_crosses() {
    let wrap = |f: &str| SOURCE.replace("fn literal() -> Nat { 7 }", f);
    for (f, found) in [
        ("fn literal() -> Nat { -7 }", "found -7"),
        ("fn literal() -> Nat { param(-1) }", "found -1"),
        ("fn literal() -> Nat { let n: Nat = -2; n }", "found -2"),
    ] {
        let message = error(&wrap(f));
        assert!(message.contains(&format!("expected `Nat`, {found}")), "{f}: {message}");
        assert!(message.contains("a `Nat` is never negative"), "{message}");
    }
    let wrong = SOURCE.replace(
        "fn param(n: Nat) -> Int { n }",
        "fn param(n: Nat) -> Int { n }\nfn x() -> Nat { param(-1) }",
    );
    assert!(error(&wrong).contains("found -1"));
}

#[test]
fn unbounded_types_and_unrebuildable_positions_are_rejected() {
    let with = |item: &str| SOURCE.replace("fn literal() -> Nat { 7 }", item);
    let all = error(&with("fn literal() -> Bool { all n: Nat { n >= 0 } }"));
    assert!(all.contains("`Nat` has infinitely many values"), "{all}");
    // A sequence's elements and a map's keys aren't rebuilt, so an `Int` in them stays out.
    let seq = error(&with("fn literal(s: Seq<Int>) -> Seq<Nat> { s }"));
    assert!(seq.contains("expected `Seq<Nat>`, found `Seq<Int>`"), "{seq}");
    let keys = error(&with("fn literal(m: Map<Int, Bool>) -> Map<Nat, Bool> { m }"));
    assert!(keys.contains("expected `Map<Nat, Bool>`, found `Map<Int, Bool>`"), "{keys}");
    // But a `Nat` goes where an `Int` does, inside them too.
    load(&with(
        "fn literal(s: Seq<Nat>, m: Map<Nat, Nat>) -> (Seq<Int>, Map<Int, Int>) { (s, m) }",
    ));
}

#[test]
fn nat_is_a_built_in_type_name() {
    let message =
        error(&SOURCE.replace("const LIMIT: Nat;", "const LIMIT: Nat;\ntype Nat = 0..=3;"));
    assert!(message.contains("Nat is a built-in type"), "{message}");
    let p = load(SOURCE);
    assert!(p.tys.contains(&Type::Nat));
    assert!(p.uses_nat());
}

const TRACE_SPEC: &str = r#"
    struct State { n: Nat }
    impl State {
        action init() -> State { State { n: 0 } }
        action next(self) -> State { Self { n: self.n + 1 } }
    }
    model m { init = State::init; next = State::next; deadlock = false; }
"#;

#[test]
fn deep_natural_container_inference_walks_each_type_once() {
    let depth = 4_000;
    let nested = format!("{}n{}", "{ ".repeat(depth), " }".repeat(depth));
    let function =
        format!("fn deep(n: Nat) -> Bool {{ let values = {nested}; values.len() >= 0 }}\nmodel m");
    let p = load(&TRACE_SPEC.replace("model m", &function));
    assert!(p.validate().is_ok());
    assert_eq!(boundaries(body(&p, "deep")), 0);
}

#[test]
fn a_trace_never_says_a_nat_is_negative() {
    let p = load(TRACE_SPEC);
    let ok = spock_types::trace(&p, "run.jsonl", "{\"state\":{\"n\":0}}\n{\"state\":{\"n\":1}}\n");
    assert!(ok.is_ok());
    // Negating zero is still zero, not a negative natural.
    assert!(spock_types::trace(&p, "run.txt", "1  State::init\n   n = -0\n").is_ok());
    let json = spock_types::trace(&p, "run.jsonl", "{\"state\":{\"n\":-1}}\n").unwrap_err();
    assert!(json[0].message.contains("expected Nat, found -1"), "{:?}", json[0].message);
    let text = spock_types::trace(&p, "run.txt", "1  State::init\n   n = -1\n").unwrap_err();
    assert!(text[0].message.contains("a Nat is never negative"), "{:?}", text[0].message);
}
