//! Contracts keep their owner and span at every call boundary (RFD0009).
use spock_ir::{Builtin, ContractOwner, Expr, ExprKind as K, LocalId, Program, Step};
use spock_types::{Expect, load, load_with_expect};

const MODEL: &str = r#"
fn add(n: Int) -> Int
    requires n >= 0
    requires n < 5
    ensures result == n + 1
    ensures result > 0
{ let n = n + 1; n }

struct State { x: Int }
impl State {
    action init() -> State ensures result.x == 0 { State { x: 0 } }
    action inc(self, k: Int) -> State
        requires k > 0
        ensures result.x >= self.x
    {
        require self.x < 5;
        any { State { x: add(self.x) }, State { x: self.x + k } }
    }
    action next(self) -> State { self.inc(1) }
}
model m { init = State::init; next = State::next; }
"#;

fn loaded(s: &str) -> Program {
    load("test.spock", s, None).unwrap_or_else(|e| panic!("{}", e.render("test.spock", s)))
}

fn assertion<'a>(p: &Program, e: &'a Expr, name: &str, post: bool, params: u32) -> &'a [Expr] {
    let K::Builtin(Builtin::Contract { owner, post: is_post }, args) = &e.kind else {
        panic!("{e:?}")
    };
    assert_eq!(owner.name(p), name);
    assert_eq!(*is_post, post);
    assert_eq!(args.len(), 1 + params as usize + usize::from(post));
    for i in 0..params {
        assert!(matches!(args[1 + i as usize].kind, K::Local(id) if id == LocalId(i)));
    }
    args
}

#[test]
fn function_entry_and_return_bind_once_and_keep_their_source_order() {
    let p = loaded(MODEL);
    p.validate().unwrap();
    assert!(p.has_contracts());
    let f = p.fns.iter().find(|f| f.name == "add").unwrap();
    let mut body = &f.body;
    for text in ["requires n >= 0", "requires n < 5"] {
        let K::Let { value, body: then, .. } = &body.kind else { panic!() };
        assertion(&p, value, "add", false, 1);
        assert_eq!(&MODEL[value.span.lo as usize..value.span.hi as usize], text);
        body = then;
    }
    let K::Let { local: result, body: post, .. } = &body.kind else { panic!() };
    body = post;
    for text in ["ensures result == n + 1", "ensures result > 0"] {
        let K::Let { value, body: then, .. } = &body.kind else { panic!() };
        let args = assertion(&p, value, "add", true, 1);
        assert!(matches!(args[2].kind, K::Local(id) if id == *result));
        assert_eq!(&MODEL[value.span.lo as usize..value.span.hi as usize], text);
        body = then;
    }
    assert!(matches!(body.kind, K::Local(id) if id == *result));
}

#[test]
fn actions_check_entry_before_guards_and_return_at_each_yield() {
    let p = loaded(MODEL);
    let inc = p.actions.iter().find(|a| a.name == "State::inc").unwrap();
    let Step::Let { value, then, .. } = &inc.body else { panic!() };
    assertion(&p, value, "State::inc", false, 2);
    assert!(matches!(&**then, Step::If { .. }));
    let mut checked = 0;
    for step in then.nodes() {
        if let Step::Yield(e) = step {
            let K::Let { body, .. } = &e.kind else { panic!() };
            let K::Let { value, .. } = &body.kind else { panic!() };
            assertion(&p, value, "State::inc", true, 2);
            checked += 1;
        }
    }
    assert_eq!(checked, 2);

    let init = &p.actions[p.model.init.index()];
    let mut found = false;
    init.body.visit(
        &mut |e| {
            if matches!(e.kind, K::Builtin(Builtin::Contract { .. }, _)) {
                assertion(&p, e, "State::init", true, 0);
                found = true;
            }
        },
        &mut |_| {},
    );
    assert!(found);
}

#[test]
fn contracts_on_a_recursive_function_and_a_random_outcome_survive_lowering() {
    let p = loaded(
        r#"
fn countdown(x: Int) -> Int requires x >= 0 ensures result == 0 {
    if x > 0 { countdown(x - 1) } else { x }
}
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State ensures result.x == 0 {
        random i in {1, 2} { State { x: countdown(i) } }
    }
}
model m { init = State::init; next = State::next; }
"#,
    );
    assert!(p.fns.iter().any(|f| f.name == "countdown" && f.recursive));
    let next = &p.actions[p.model.next.index()];
    let Step::Random { outcome, .. } = &next.body else { panic!() };
    let mut owner = None;
    outcome.visit(&mut |e| {
        if let K::Builtin(Builtin::Contract { owner: id, post: true }, _) = e.kind {
            owner = Some(id);
        }
    });
    assert_eq!(owner, Some(ContractOwner::Action(p.model.next)));
}

#[test]
fn only_postconditions_see_the_result_and_neither_clause_sees_body_locals() {
    for (from, to, why) in [
        ("requires n >= 0", "requires n + 1", "Bool"),
        ("ensures result > 0", "ensures result", "Bool"),
        ("requires n >= 0", "requires result > 0", "result"),
        ("requires k > 0", "requires result.x > 0", "result"),
        ("ensures result.x == 0", "ensures self.x == 0", "self"),
        ("ensures result == n + 1", "ensures hidden", "hidden"),
    ] {
        let src =
            MODEL.replace("let n = n + 1;", "let hidden = true; let n = n + 1;").replace(from, to);
        let err = load("test.spock", &src, None).unwrap_err();
        assert!(err.message.contains(why), "{from} -> {to}: {err:?}");
    }
    let bad = format!(
        "fn f() -> Temporal ensures true {{ eventually(fn(s: State) {{ true }}) }}\n{MODEL}"
    );
    let err = load("test.spock", &bad, None).unwrap_err();
    assert!(err.message.contains("temporal formula"), "{err:?}");
}

#[test]
fn contract_expectations_require_the_declared_owner() {
    let setting = |target: &str| {
        let src = MODEL
            .replace("next = State::next;", &format!("next = State::next; expect = {target};"));
        load_with_expect("test.spock", &src, None).map(|loaded| loaded.expect)
    };
    assert_eq!(setting("contract").unwrap(), Expect::Contract(None));
    for name in ["add", "State::inc", "State::init"] {
        let text = format!("contract({name})");
        let expected = setting(&text).unwrap();
        assert_eq!(expected, Expect::Contract(Some(name.into())));
        assert_eq!(expected.to_string(), text);
    }
    for bad in ["contract(missing)", "contract(State::next)", "contract(add, add)"] {
        assert!(setting(bad).is_err(), "{bad}");
    }
}

#[test]
fn monomorphized_functions_keep_their_own_contracts() {
    let p = loaded(
        &MODEL
            .replace("fn add(", "fn same<T>(v: T) -> T ensures result == v { v }\nfn add(")
            .replace("let n = n + 1;", "let n = same::<Int>(n + 1);"),
    );
    let mut hits = 0;
    for f in &p.fns {
        f.body.visit(&mut |e| {
            if let K::Builtin(Builtin::Contract { owner, .. }, _) = e.kind
                && owner.name(&p).contains("same")
            {
                assert_eq!(owner.name(&p), f.name);
                hits += 1;
            }
        });
    }
    assert_eq!(hits, 1);
}

#[test]
fn validation_rejects_substituted_owners_parameters_and_results() {
    for change in 0..3 {
        let mut p = loaded(MODEL);
        let init = p.model.init;
        let f = p.fns.iter_mut().find(|f| f.name == "add").unwrap();
        let mut current = &mut f.body;
        loop {
            let K::Let { value, body, .. } = &mut current.kind else { panic!() };
            current = body;
            let K::Builtin(Builtin::Contract { owner, post }, args) = &mut value.kind else {
                continue;
            };
            match change {
                0 => *owner = ContractOwner::Action(init),
                1 => args[1].kind = K::Local(LocalId(1)),
                2 if *post => args[2].kind = K::Local(LocalId(0)),
                _ => continue,
            }
            break;
        }
        let error = p.validate().unwrap_err();
        assert!(error.message.contains("contract"), "{error:?}");
    }
}
