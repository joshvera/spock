//! The parser on every spec in `specs/`, on RFD0001's precedence table, and on its errors.

use spock_syntax::{ast::*, parse, parse_changes, parse_expr, parse_path};

#[test]
fn shifts_do_not_consume_generic_closers_and_bind_between_addition_and_bitwise() {
    let e = parse_expr("!0u8 | 1u8 ^ 2u8 & 3u8 << 4u8 + 5u8 >> 6u8").unwrap();
    assert_eq!(sexp(&e), "(| (! 0u8) (^ 1u8 (& 2u8 (>> (<< 3u8 (+ 4u8 5u8)) 6u8))))");
    assert!(parse("const nested: Set<Set<u8>> = {{0u8}};").is_ok());
    assert!(parse_expr("1u8 > > 0u8").is_err());
    assert!(parse_expr("1u80").is_err());
    assert!(parse_expr("1u8bad").is_err());
    assert!(
        matches!(&parse_expr("-128i8").unwrap().kind, ExprKind::BitVec(raw) if raw == "-128i8")
    );
}

#[test]
fn inline_range_fields_keep_the_range_delimiter_out_of_the_bounds() {
    assert!(parse("struct State { x: 0..=2, y: (1 + 2)..9 * 2, n: u8 }").is_ok());
    assert!(parse("const limits: Set<0..=2> = {1};").is_ok());
}

/// An expression as an s-expression, to test its shape.
fn sexp(e: &Expr) -> String {
    let list = |items: &[Expr]| items.iter().map(sexp).collect::<Vec<_>>().join(" ");
    match &e.kind {
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Int(n) => n.to_string(),
        ExprKind::BitVec(raw) | ExprKind::Float(raw) => raw.clone(),
        ExprKind::Char(c) => format!("{c:?}"),
        ExprKind::Str(s) => format!("{s:?}"),
        ExprKind::Path(p) => p.text(),
        ExprKind::GenericPath { path, member, .. } => match member {
            Some(m) => format!("{}::{}", path.text(), m.text),
            None => path.text(),
        },
        ExprKind::SelfValue => "self".into(),
        ExprKind::SelfPid => "&self".into(),
        ExprKind::Receive { arms } => format!("receive({} arms)", arms.len()),
        ExprKind::Hole => "_".into(),
        ExprKind::Tuple(items) => format!("(tuple {})", list(items)),
        ExprKind::Set(items) => format!("(set {})", list(items)),
        ExprKind::Seq(items) => format!("(seq {})", list(items)),
        ExprKind::Map(pairs) => {
            let pairs: Vec<String> =
                pairs.iter().map(|(k, v)| format!("{} {}", sexp(k), sexp(v))).collect();
            format!("(map {})", pairs.join(" "))
        }
        ExprKind::SeqOf { value, binders, filter } => format!(
            "(seq-of {} {}{})",
            sexp(value),
            binders.iter().map(binder).collect::<Vec<_>>().join(" "),
            filter.as_ref().map_or(String::new(), |f| format!(" if {}", sexp(f)))
        ),
        ExprKind::SetOf { value, binders, filter } => format!(
            "(set-of {} {}{})",
            sexp(value),
            binders.iter().map(binder).collect::<Vec<_>>().join(" "),
            filter.as_ref().map_or(String::new(), |f| format!(" if {}", sexp(f)))
        ),
        ExprKind::MapOf { key, value, binders } => format!(
            "(map-of {} {} {})",
            sexp(key),
            sexp(value),
            binders.iter().map(binder).collect::<Vec<_>>().join(" ")
        ),
        ExprKind::Struct { path, fields, base, .. } => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(f, v)| match v {
                    Some(v) => format!("{}: {}", f.text, sexp(v)),
                    None => f.text.clone(),
                })
                .collect();
            let base = base.as_ref().map_or(String::new(), |b| format!(" ..{}", sexp(b)));
            format!("({} {{{}}}{base})", path.text(), fields.join(", "))
        }
        ExprKind::Call { callee, args } => format!("(call {} {})", sexp(callee), self::args(args)),
        ExprKind::Method { receiver, method, args } => {
            format!("(.{} {} {})", method.text, sexp(receiver), self::args(args))
        }
        ExprKind::Field { base, field } => format!("(. {} {})", sexp(base), field.text),
        ExprKind::Component { base, index, .. } => format!("(. {} {index})", sexp(base)),
        ExprKind::Index { base, index } => format!("([] {} {})", sexp(base), sexp(index)),
        ExprKind::Unary { op, operand } => {
            format!("({} {})", if *op == UnaryOp::Not { "!" } else { "neg" }, sexp(operand))
        }
        ExprKind::Binary { op, lhs, rhs } => format!("({} {} {})", op.text(), sexp(lhs), sexp(rhs)),
        ExprKind::Range { lo, hi, inclusive } => {
            format!("({} {} {})", if *inclusive { "..=" } else { ".." }, sexp(lo), sexp(hi))
        }
        ExprKind::If { cond, then, otherwise } => format!(
            "(if {} {}{})",
            sexp(cond),
            block(then),
            otherwise.as_ref().map_or(String::new(), |o| format!(" {}", sexp(o)))
        ),
        ExprKind::Match { scrutinee, arms } => {
            format!("(match {} {})", sexp(scrutinee), arms.len())
        }
        ExprKind::Block(b) => block(b),
        ExprKind::Within { changes, body } => format!("(within {changes} {})", block(body)),
        ExprKind::Random { name, set, outcome } => {
            format!("(random {} {} {})", name.text, sexp(set), block(outcome))
        }
        ExprKind::Quant { quant, binders, body } => format!(
            "({quant:?} {} {})",
            binders.iter().map(binder).collect::<Vec<_>>().join(" "),
            block(body)
        ),
        ExprKind::Any { binders, body } => {
            let binders: Vec<String> = binders.iter().map(binder).collect();
            let body = match body {
                AnyBody::Arms(arms) => format!("(arms {})", list(arms)),
                AnyBody::Block(b) => block(b),
            };
            if binders.is_empty() {
                format!("(any {body})")
            } else {
                format!("(any {} {body})", binders.join(" "))
            }
        }
        ExprKind::Closure { params, body, .. } => {
            format!("(closure {} {})", params.len(), sexp(body))
        }
        ExprKind::Try(inner) => format!("(try {})", sexp(inner)),
    }
}

fn args(args: &[Arg]) -> String {
    args.iter()
        .map(|a| match &a.name {
            Some(name) => format!("{}: {}", name.text, sexp(&a.value)),
            None => sexp(&a.value),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn binder(b: &Binder) -> String {
    let name = match &b.pattern.kind {
        PatternKind::Path(p) => p.text(),
        _ => "pat".into(),
    };
    match &b.domain {
        Domain::In(e) => format!("[{name} in {}]", sexp(e)),
        Domain::Type(_) => format!("[{name}: type]"),
    }
}

fn block(b: &Block) -> String {
    if b.stmts.is_empty() {
        format!("{{{}}}", sexp(&b.tail))
    } else {
        format!("{{{} stmts; {}}}", b.stmts.len(), sexp(&b.tail))
    }
}

fn shape(source: &str) -> String {
    sexp(&parse_expr(source).unwrap_or_else(|e| panic!("{source}: {e}")))
}

fn error(source: &str) -> String {
    match parse(source) {
        Ok(_) => panic!("{source} parsed"),
        Err(e) => e.message,
    }
}

#[test]
fn every_spec_parses() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs");
    let mut count = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "spock") {
            let source = std::fs::read_to_string(&path).unwrap();
            if let Err(e) = parse(&source) {
                panic!("{}", e.render(&path.display().to_string(), &source));
            }
            count += 1;
        }
    }
    assert!(count > 0, "no specs in {dir}");
}

#[test]
fn precedence_follows_rfd0001() {
    assert_eq!(shape("a ==> b ==> c"), "(==> a (==> b c))");
    assert_eq!(shape("a || b && c"), "(|| a (&& b c))");
    assert_eq!(shape("!a && b"), "(&& (! a) b)");
    assert_eq!(shape("x in s | t"), "(in x (| s t))");
    assert_eq!(shape("s | t & u"), "(| s (& t u))");
    assert_eq!(shape("x in 0..n + 1"), "(in x (.. 0 (+ n 1)))");
    assert_eq!(shape("a - b - c"), "(- (- a b) c)");
    assert_eq!(shape("a + b * c % d"), "(+ a (% (* b c) d))");
    assert_eq!(shape("-x.f[i]"), "(neg ([] (. x f) i))");
    assert_eq!(shape("s ++ [x] == t"), "(== (++ s (seq x)) t)");
    assert_eq!(shape("self.pc[p] == Read"), "(== ([] (. self pc) p) Read)");
}

#[test]
fn a_change_bound_scopes_only_its_block() {
    assert_eq!(shape("within(2) { possibly(a) } && b"), "(&& (within 2 {(call possibly a)}) b)");
    assert_eq!(shape("within(a)"), "(call within a)");
}

#[test]
fn a_struct_literal_takes_its_base_first() {
    assert_eq!(shape("Self { ..self, x: 1, pc }"), "(Self {x: 1, pc} ..self)");
    assert_eq!(shape("S { ..s.t[k] }"), "(S {} ..([] (. s t) k))");
    assert_eq!(shape("m.update(k, v).update(j, w)"), "(.update (.update m k v) j w)");
}

#[test]
fn an_underscore_is_a_hole_for_traces() {
    assert_eq!(shape("read(_)"), "(call read _)");
    assert_eq!(shape("{a -> _}"), "(map a _)");
}

/// A path as a trace writes it: `procs[p].pc`.
fn path(steps: &[PathStep]) -> String {
    steps
        .iter()
        .map(|step| match step {
            PathStep::Field(f) => format!(".{}", f.text),
            PathStep::Component(i, _) => format!(".{i}"),
            PathStep::Index(e) => format!("[{}]", sexp(e)),
        })
        .collect()
}

#[test]
fn a_traces_changes_are_paths_and_their_values() {
    let changes = parse_changes("x = 1, procs[p].pc = Done, last.1 = _,").expect("changes");
    let read: Vec<String> =
        changes.iter().map(|c| format!("{} = {}", path(&c.path), sexp(&c.value))).collect();
    assert_eq!(read, [".x = 1", ".procs[p].pc = Done", ".last.1 = _"]);
    assert_eq!(path(&parse_path("pc[(a, 1)]").expect("a path")), ".pc[(tuple a 1)]");
    let err = parse_changes("x = 1 y = 2").expect_err("no comma");
    assert_eq!(err.message, "expected `,` and another change, found `y`");
    let err = parse_changes("[k] = 1").expect_err("a path starts at a field");
    assert_eq!(err.message, "expected a field of the state, found `[`");
}

#[test]
fn braces_are_sets_maps_comprehensions_or_blocks() {
    assert_eq!(shape("{}"), "(set )");
    assert_eq!(shape("{m}"), "(set m)");
    assert_eq!(shape("{a, b,}"), "(set a b)");
    assert_eq!(shape("{a -> 1, b -> 2}"), "(map a 1 b 2)");
    assert_eq!(shape("{p -> Read for p: Proc}"), "(map-of p Read [p: type])");
    assert_eq!(shape("{x + 1 for x in s if x > 0}"), "(set-of (+ x 1) [x in s] if (> x 0))");
    assert_eq!(shape("{ let y = 1; y }"), "{1 stmts; y}");
}

#[test]
fn struct_literals_and_their_restriction() {
    assert_eq!(shape("State { ..self, x: 0, pc }"), "(State {x: 0, pc} ..self)");
    assert_eq!(shape("Prepared { rm }"), "(Prepared {rm})");
    // After `if`, `{` starts the block, as in Rust.
    assert_eq!(shape("if x == y { a } else { b }"), "(if (== x y) {a} {b})");
    assert_eq!(shape("all p in procs { ok(p) }"), "(All [p in procs] {(call ok p)})");
    assert_eq!(shape("exists p in procs { ok(p) }"), "(Exists [p in procs] {(call ok p)})");
    assert_eq!(shape("any p: Proc { self.step(p) }"), "(any [p: type] {(.step self p)})");
    assert_eq!(shape("choose x in s { x > 0 }"), "(Choose [x in s] {(> x 0)})");
}

#[test]
fn any_chooses_steps_with_or_without_binders() {
    assert_eq!(shape("any { self.a(), self.b() }"), "(any (arms (.a self ) (.b self )))");
    assert_eq!(shape("any { self.a() }"), "(any (arms (.a self )))");
    assert_eq!(
        shape("any p: Proc { self.read(p), self.write(p) }"),
        "(any [p: type] (arms (.read self p) (.write self p)))"
    );
    assert_eq!(
        shape("any p: Proc, q in s { self.a(p), { require ok; self.b(q) }, }"),
        "(any [p: type] [q in s] (arms (.a self p) {1 stmts; (.b self q)}))"
    );
    // One step, or statements and a step, is the `any`'s block, as before arms existed.
    assert_eq!(shape("any p: Proc { self.a(p) }"), "(any [p: type] {(.a self p)})");
    assert_eq!(
        shape("any p: Proc { let q = p; self.a(q) }"),
        "(any [p: type] {1 stmts; (.a self q)})"
    );
    // A brace first is a block arm, as after `=>`.
    assert_eq!(
        shape("any p: Proc { { require ok; self.a(p) } }"),
        "(any [p: type] {{1 stmts; (.a self p)}})"
    );
    // The nested spelling stays legal, and keeps its shape.
    assert_eq!(
        shape("any p: Proc { any { self.read(p), self.write(p) } }"),
        "(any [p: type] {(any (arms (.read self p) (.write self p)))})"
    );
}

#[test]
fn exists_is_a_boolean_quantifier_and_any_is_not_one() {
    assert_eq!(shape("exists x: X { p(x) }"), "(Exists [x: type] {(call p x)})");
    assert_eq!(
        shape("all x in s { exists y in t { x == y } }"),
        "(All [x in s] {(Exists [y in t] {(== x y)})})"
    );
    // `exists` is a keyword now, so it isn't a name.
    assert_eq!(
        error("fn exists() -> Bool { true }"),
        "expected a name, found the keyword `exists`"
    );
    assert_eq!(error("fn f() -> Bool { exists { true } }"), "expected a pattern, found `{`");
    assert_eq!(error("action a(self) -> S { any { } }"), "`any { }` needs a branch");
    assert_eq!(error("action a(self) -> S { any p: P { } }"), "a block ends with its value");
    assert_eq!(
        error("action a(self) -> S { any p: P { self.a(p); } }"),
        "only `let` and `require` end with `;`: a block ends with its value"
    );
    assert_eq!(
        error("action a(self) -> S { any p: P { self.a(p) self.b(p) } }"),
        "expected `,` or `}`, found `self`"
    );
    assert_eq!(
        error("action a(self) -> S { any p: P { let q = p; self.a(q), self.b(q) } }"),
        "expected `}`, found `,`"
    );
}

#[test]
fn steps_updates_closures_and_calls() {
    assert_eq!(
        shape("any { self.a(), { require ok; self } }"),
        "(any (arms (.a self ) {1 stmts; self}))"
    );
    assert_eq!(shape("{ require let Some(x) = m; let y = x; y }"), "{2 stmts; y}");
    assert_eq!(shape("|s: State| s.x > 0"), "(closure 1 (> (. s x) 0))");
    assert_eq!(
        shape("weakly_fair(|s: State| s.next(), changes: v)"),
        "(call weakly_fair (closure 1 (.next s )) changes: v)"
    );
    assert_eq!(shape("Pc::Read"), "Pc::Read");
    assert_eq!(shape("t.0.1"), "(. (. t 0) 1)");
    assert_eq!(shape("(a, b)"), "(tuple a b)");
    assert_eq!(shape("match m { Some(x) => x, None => 0 }"), "(match m 2)");
}

#[test]
fn items_parse() {
    let file = parse(
        "const N: Int;
         const LAST: Int = N - 1;
         type Node = 0..N;
         type Two = 1..=2;
         type Msg = | Prepared { rm: Node } | Commit | Value(Int, Bool)
         type Pair = (Int, Set<Node>);
         type Proc;
         fn f(x: Int) -> Int { x }",
    )
    .unwrap();
    assert_eq!(file.items.len(), 8);
    let Item::Type(TypeItem { def: TypeDef::Variant(ctors), .. }) = &file.items[4] else {
        panic!("a variant")
    };
    assert_eq!(ctors.len(), 3);
    let Item::Type(TypeItem { def: TypeDef::Alias(ty), .. }) = &file.items[2] else {
        panic!("an alias")
    };
    assert!(matches!(ty.kind, TypeExprKind::Range { inclusive: false, .. }));
}

#[test]
fn errors_say_what_to_write() {
    assert_eq!(error("const N;"), "constant N needs a type: `const N: Int;`");
    assert_eq!(error("fn f(x) -> Int { x }"), "parameter x needs a type: `x: Int`");
    assert_eq!(error("fn f() { 1 }"), "f needs a result type: `-> Bool`");
    assert_eq!(
        error("fn f() -> Int { 1; }"),
        "only `let`, `require`, `send` and `send_all` end with `;`: a block ends with its value"
    );
    assert_eq!(error("fn f() -> Bool { a < b < c }"), "comparisons don't chain: add parentheses");
    assert_eq!(error("struct S { x: Int y: Int }"), "expected `,` or `}`, found `y`");
    assert_eq!(
        error("let x = 1;"),
        "expected `use`, `const`, `type`, `struct`, `trait`, `impl`, `fn`, `action`, `spec`, `model` or `test`, found `let`"
    );
    assert_eq!(error("fn f(n: Int) -> Int { let in = 1; in }"), "expected a pattern, found `in`");
    let arm = "after `=>`, braces start a block, so a set or a map here needs parentheses: \
               `({ .. })`";
    for body in ["{ (v, t) for t in s }", "{}", "{ v, 1 }", "{ v -> 1 }"] {
        let source = format!(
            "fn f(o: Option<Int>, s: Set<Int>) -> Set<Int> {{ match o {{ Some(v) => {body}, None => ({{}}) }} }}"
        );
        assert_eq!(error(&source), arm, "{body}");
    }
    // A block that doesn't parse otherwise keeps its own error.
    assert_eq!(
        error("fn f(o: Option<Int>) -> Int { match o { Some(v) => { v; }, None => 0 } }"),
        "only `let`, `require`, `send` and `send_all` end with `;`: a block ends with its value"
    );
    assert_eq!(
        error("model bug extends fixed { const X = 1; }"),
        "write `..base;` first inside the model: `model bug { ..base; .. }`"
    );
    assert_eq!(
        error("model bug { const X = 1; ..fixed; }"),
        "`..base;` comes first: `model bug { ..base; .. }`"
    );
}

#[test]
fn a_model_may_start_from_another() {
    let file = parse("model bug { ..fixed; const X = false; }").expect("parses");
    let [Item::Model(m)] = file.items.as_slice() else { panic!("{:?}", file.items) };
    assert_eq!(m.name.text, "bug");
    assert_eq!(m.base.as_ref().map(|b| b.text.as_str()), Some("fixed"));
    assert_eq!(m.entries.len(), 1);
}

#[test]
fn i64_min_parses_in_exprs_patterns_and_changes() {
    let e = spock_syntax::parse_expr("-9223372036854775808").expect("i64::MIN expr");
    assert!(matches!(e.kind, spock_syntax::ast::ExprKind::Int(i64::MIN)));

    let err = spock_syntax::parse_expr("9223372036854775808").unwrap_err();
    assert_eq!(err.message, "this integer doesn't fit in 64 bits");

    let changes = spock_syntax::parse_changes("x = -9223372036854775808").expect("i64::MIN change");
    assert_eq!(changes.len(), 1);
    assert!(matches!(changes[0].value.kind, spock_syntax::ast::ExprKind::Int(i64::MIN)));

    let pat =
        parse("fn f(x: Int) -> Bool { match x { -9223372036854775808 => true, _ => false } }");
    assert!(pat.is_ok(), "{pat:?}");
}

#[test]
fn deep_types_and_patterns_return_a_diagnostic() {
    let n = 13_000;
    let deep_type = format!("struct State {{ x: {}0..=1{} }}", "Set<".repeat(n), ">".repeat(n));
    let err = parse(&deep_type).expect_err("deep type should error");
    assert!(err.message.contains("type is nested deeper than"), "{}", err.message);

    let deep_pat = format!(
        "fn f(x: Int) -> Bool {{ match x {{ {}x{} => true }} }}",
        "Some(".repeat(n),
        ")".repeat(n)
    );
    let err = parse(&deep_pat).expect_err("deep pattern should error");
    assert!(err.message.contains("pattern is nested deeper than"), "{}", err.message);

    // P1-X residual: 10,000-level nested tuple type parses and drops cleanly without
    // overflowing the stack or quadratic backtracking in `try_range_type`.
    let mut ty = String::from("0..=1");
    for _ in 0..10_000 {
        ty = format!("({ty}, 0..=1)");
    }
    let deep_tuple = format!("fn deep(v: {ty}) -> Bool {{ true }}");
    let m = parse(&deep_tuple).expect("10,000-level tuple type should parse and drop cleanly");
    drop(m);

    // Parenthesized range bounds inside tuples still parse cleanly.
    let paren_range = "struct S { x: ((N - 1)..=N, 0..=(N - 1)) }";
    assert!(parse(paren_range).is_ok());
}

#[test]
fn sequence_comprehensions_and_sums_parse() {
    assert_eq!(shape("[x + 1 for x in s if x > 0]"), "(seq-of (+ x 1) [x in s] if (> x 0))");
    assert_eq!(shape("sum x in s { x * 2 }"), "(Sum [x in s] {(* x 2)})");
    assert_eq!(shape("sum p: Node { 1 }"), "(Sum [p: type] {1})");
    // `sum` is a keyword only before a binder: a function named `sum` still parses.
    assert_eq!(shape("sum(a, b)"), "(call sum a b)");
    assert!(parse("fn sum(a: Int, b: Int) -> Int { a + b }").is_ok());
}

#[test]
fn a_derived_field_parses_as_a_method_of_its_struct() {
    let file = parse("struct R { a: Int, twice: Int = 2 * self.a, b: Bool }").unwrap();
    let [Item::Struct(s)] = &file.items[..] else { panic!("{:?}", file.items) };
    let stored: Vec<_> = s.fields.iter().map(|f| f.name.text.as_str()).collect();
    assert_eq!(stored, ["a", "b"]);
    let [twice] = &s.derived[..] else { panic!("{:?}", s.derived) };
    assert_eq!(twice.name.text, "twice");
    assert!(twice.self_param.is_some());
}

#[test]
fn one_element_tuples_are_refused_in_expressions_as_in_patterns_and_types() {
    let err = parse_expr("(1,)").unwrap_err();
    assert!(err.message.contains("no one-element tuple"), "{}", err.message);
    // Patterns and types already read `(x,)` as `x`.
    assert!(parse("fn f(x: (Int,)) -> Int { let (y,) = x; y }").is_ok());
    assert!(
        matches!(parse_expr("(1, 2,)").unwrap().kind, ExprKind::Tuple(ref xs) if xs.len() == 2)
    );
}

#[test]
fn traits_any_types_and_borrow_self_parse_and_format() {
    let source = "\
trait Net {
    action init() -> Self;
    fn pending(&self) -> Int;
    spec fn in_flight(&self) -> Set<Int>;
    action send(self, m: Int) -> (Self, Bool);
}

struct GoodNet {
    buf: Set<Int>,
}

impl Net for GoodNet {
    action init() -> GoodNet { GoodNet { buf: {} } }

    fn pending(&self) -> Int { self.buf.len() }

    spec fn in_flight(&self) -> Set<Int> { self.buf }

    action send(self, m: Int) -> (GoodNet, Bool) {
        (Self { buf: self.buf | {m} }, true)
    }
}

struct State {
    net: any Net,
}

model pinned {
    type Net = GoodNet;
    init = State::init;
    next = State::next;
}
";
    let file = parse(source).expect("parses");
    assert!(matches!(file.items[0], Item::Trait(_)));
    let Item::Impl(ref imp) = file.items[2] else { panic!("expected impl") };
    assert_eq!(imp.trait_path.as_ref().map(|p| p.text()), Some("Net".to_owned()));
    assert_eq!(imp.ty.text, "GoodNet");
    assert_eq!(imp.items[1].self_param.map(|s| s.mode), Some(spock_syntax::ast::SelfMode::Borrow));
    assert!(imp.items[2].is_spec);
    assert_eq!(imp.items[3].self_param.map(|s| s.mode), Some(spock_syntax::ast::SelfMode::Move));

    let formatted = spock_syntax::format(source).expect("formats");
    assert!(formatted.contains("fn pending(&self) -> Int"), "{formatted}");
    assert!(formatted.contains("spec fn in_flight(&self) -> Set<Int>"), "{formatted}");
    assert!(formatted.contains("net: any Net"), "{formatted}");
    assert_eq!(spock_syntax::format(&formatted).expect("idempotent"), formatted);
}

#[test]
fn generic_types_structs_traits_impls_and_turbofish_parse_and_format() {
    let source = "\
type Result<T, E> =
    | Ok(T)
    | Err(E)

trait Net<Node, Msg> {
    action init() -> Self;
    action send(self, to: Node, m: Msg) -> (Self, Result<Bool, Int>);
}

struct Bag<Node, Msg> {
    flight: Set<(Node, Msg)>,
}

impl<Node, Msg> Net<Node, Msg> for Bag<Node, Msg> {
    action init() -> Self { Bag::<Node, Msg> { flight: {} } }

    action send(self, to: Node, m: Msg) -> (Self, Result<Bool, Int>) {
        (Self { flight: self.flight | {(to, m)} }, Result::<Bool, Int>::Ok(true))
    }
}

struct State {
    net: any Net<Int, Bool>,
}

impl State {
    action init() -> State {
        let net = Net::<Int, Bool>::init();
        State { net }
    }
}

model pinned {
    type Net<Int, Bool> = Bag<Int, Bool>;
    init = State::init;
    next = State::next;
}
";
    let file = parse(source).expect("parses");
    let Item::Type(ref ty) = file.items[0] else { panic!("expected type") };
    assert_eq!(ty.type_params.len(), 2);
    let Item::Trait(ref tr) = file.items[1] else { panic!("expected trait") };
    assert_eq!(tr.type_params.len(), 2);
    let Item::Struct(ref st) = file.items[2] else { panic!("expected struct") };
    assert_eq!(st.type_params.len(), 2);
    let Item::Impl(ref imp) = file.items[3] else { panic!("expected impl") };
    assert_eq!(imp.type_params.len(), 2);
    assert_eq!(imp.trait_args.len(), 2);
    assert_eq!(imp.ty_args.len(), 2);

    let formatted = spock_syntax::format(source).expect("formats");
    assert!(formatted.contains("trait Net<Node, Msg>"), "{formatted}");
    assert!(formatted.contains("impl<Node, Msg> Net<Node, Msg> for Bag<Node, Msg>"), "{formatted}");
    assert!(formatted.contains("net: any Net<Int, Bool>"), "{formatted}");
    assert!(formatted.contains("Net::<Int, Bool>::init()"), "{formatted}");
    assert!(formatted.contains("Bag::<Node, Msg> { flight: {} }"), "{formatted}");
    assert_eq!(spock_syntax::format(&formatted).expect("idempotent"), formatted);
}

#[test]
fn rust_style_use_imports_parse_and_format() {
    let source = "\
use base::net;
use base::net::Rpc;
use base::net::Rpc as MyRpc;
use base::net::{Rpc, GoodRpc as G};
use base::net::*;
use base::voting {
    type Value = Int;
    const N = 3;
}
";
    let file = parse(source).expect("parses");
    assert_eq!(file.items.len(), 6);
    let formatted = spock_syntax::format(source).expect("formats");
    assert!(formatted.contains("use base::net;"), "{formatted}");
    assert!(formatted.contains("use base::net::Rpc;"), "{formatted}");
    assert!(formatted.contains("use base::net::Rpc as MyRpc;"), "{formatted}");
    assert!(formatted.contains("use base::net::{Rpc, GoodRpc as G};"), "{formatted}");
    assert!(formatted.contains("use base::net::*;"), "{formatted}");
    assert_eq!(spock_syntax::format(&formatted).expect("idempotent"), formatted);
}

#[test]
fn actors_parse_and_format() {
    let src = r#"type RM;

type TMPhase =
    | Collecting
    | Committed
    | Aborted

type RMPhase =
    | Working
    | Prepared
    | RMCommitted
    | RMAborted

struct TMState {
    phase: TMPhase,
    prepared: Set<RM>,
}

struct RMState {
    phase: RMPhase,
}

actor TM(TMState) {
    init() {
        TMState { phase: Collecting, prepared: {} }
    }

    done(self) {
        self.phase == Committed || self.phase == Aborted
    }

    action commit(self) {
        require all rm: RM { rm in self.prepared };
        send_all(RM, Commit);
        TMState { ..self, phase: Committed }
    }

    loop(self) {
        any {
            receive {
                Prepared(rm: RM) => TMState { ..self, prepared: self.prepared | {rm} },
            },
            self.commit(),
        }
    }
}

actor ResourceManager(RMState) {
    init() {
        RMState { phase: Working }
    }

    done(self) {
        self.phase == RMCommitted || self.phase == RMAborted
    }

    loop(self) {
        if self.phase == Working {
            any {
                {
                    send(tm, Prepared(&self));
                    RMState { phase: Prepared }
                },
                RMState { phase: RMAborted },
            }
        } else {
            receive {
                Commit => RMState { phase: RMCommitted },
                Abort => RMState { phase: RMAborted },
            }
        }
    }
}
"#;
    let file = parse(src).expect("actor spec parses");
    assert!(
        file.items
            .iter()
            .any(|i| matches!(i, spock_syntax::ast::Item::Actor(a) if a.name.text == "TM"))
    );
    assert!(file.items.iter().any(
        |i| matches!(i, spock_syntax::ast::Item::Actor(a) if a.name.text == "ResourceManager")
    ));
    let formatted = spock_syntax::format(src).expect("actor spec formats");
    let reformatted = spock_syntax::format(&formatted).expect("format is idempotent");
    assert_eq!(formatted, reformatted);
    parse(&formatted).expect("formatted actor spec re-parses");
}

#[test]
fn parses_guarantees_temporal_quantifiers_and_refinement_hiding() {
    let show = |s: &str| sexp(&parse_expr(s).unwrap());
    // guarantees(F, G) parses as an ordinary Call.
    assert_eq!(show("guarantees(env, sys)"), "(call guarantees env sys)");
    // exists_var and forall_var parse as Quant::ExistsVar / Quant::ForallVar.
    assert_eq!(
        show("exists_var x: Bool { always(fn(s: State, n: State) { after(x) == x }) }"),
        "(ExistsVar [x: type] {(call always (closure 2 {(== (call after x) x)}))})"
    );
    assert_eq!(
        show("forall_var a: Proc, b in S { always(State::ok) }"),
        "(ForallVar [a: type] [b in S] {(call always State::ok)})"
    );
    // Refinement hiding: single and multiple hidden variables.
    let file = parse(
        r#"
model m {
    init = State::init;
    next = State::next;
    refines = [
        abs::main via State::as_abs hiding guess: Val,
        other::main via State::as_other hiding (h1: Bool, h2 in {0, 1},),
    ];
}
"#,
    )
    .expect("refines hiding parses");
    let spock_syntax::ast::Item::Model(m) = &file.items[0] else { panic!() };
    let spock_syntax::ast::ModelEntry::Refines { refinements, .. } = &m.entries[2] else {
        panic!()
    };
    assert_eq!(refinements.len(), 2);
    assert_eq!(refinements[0].hiding.len(), 1);
    assert_eq!(refinements[1].hiding.len(), 2);

    // Empty `hiding ()` is rejected.
    assert!(
        parse("model m { init = State::init; next = State::next; refines = [a::main via f hiding ()]; }")
            .is_err()
    );
}

#[test]
fn parenthesized_range_bounds_may_hold_commas_and_errors_point_into_the_bound() {
    for source in [
        "struct S { x: (f(1, 2))..3 }",
        "struct S { x: (N.max(1, 2) - 1)..=N }",
        "const C: Map<(Int, Int), 0..3> = {};",
        "struct S { x: ((N))..3 }",
    ] {
        assert!(parse(source).is_ok(), "{source}");
    }
    let source = "struct S { x: 0..(1 +) }";
    let err = parse(source).unwrap_err();
    assert_eq!(&source[err.span.lo as usize..err.span.hi as usize], ")", "{}", err.message);
    let source = "struct S { x: (1 +)..3 }";
    let err = parse(source).unwrap_err();
    assert_eq!(&source[err.span.lo as usize..err.span.hi as usize], ")", "{}", err.message);
}

#[test]
fn a_range_alias_may_start_with_a_call() {
    let file = parse("type T = f(1)..3; type V = f(1) + 1..3; type U = | A(Int);").unwrap();
    assert!(matches!(&file.items[0], Item::Type(TypeItem { def: TypeDef::Alias(_), .. })));
    assert!(matches!(&file.items[2], Item::Type(TypeItem { def: TypeDef::Variant(_), .. })));
    assert!(parse("type T = A(Int) | B;").is_ok());
}

#[test]
fn a_closure_body_in_a_scrutinee_leaves_the_brace_to_the_block() {
    let e = parse_expr("if |x: Int| y { 1 } else { 2 }").unwrap();
    let ExprKind::If { cond, .. } = &e.kind else { panic!("{e:?}") };
    let ExprKind::Closure { body, .. } = &cond.kind else { panic!("{cond:?}") };
    assert!(matches!(body.kind, ExprKind::Path(_)), "{body:?}");
    assert!(parse_expr("f(|x: Int| S { a: x })").is_ok());
}

#[test]
fn the_most_negative_literal_takes_no_postfix_without_parentheses() {
    let err = parse_expr("-9223372036854775808.abs()").unwrap_err();
    assert!(err.message.contains("(-9223372036854775808)"), "{}", err.message);
    assert!(parse_expr("(-9223372036854775808).abs()").is_ok());
    assert!(matches!(parse_expr("-9223372036854775808").unwrap().kind, ExprKind::Int(i64::MIN)));
    assert!(matches!(
        parse_expr("-9223372036854775807.abs()").unwrap().kind,
        ExprKind::Unary { .. }
    ));
}

#[test]
fn temporal_ext_contextual_identifiers_remain_valid_ordinary_names() {
    let show = |s: &str| sexp(&parse_expr(s).unwrap());
    let src = r#"
fn guarantees(exists_var: Int, forall_var: Int) -> Int {
    let after = exists_var + forall_var;
    let hiding = after + 1;
    hiding
}

fn caller(x: Int) -> Int {
    let exists_var = x;
    let forall_var = exists_var + 1;
    let after = fn(y: Int) { y };
    guarantees(exists_var, forall_var) + after(x)
}
"#;
    let file = parse(src).expect("contextual names parse as ordinary identifiers");
    assert_eq!(file.items.len(), 2);
    // Also check `exists_var in S` is ordinary `in` binary expression, not a quantifier.
    assert_eq!(show("exists_var in S"), "(in exists_var S)");
    assert_eq!(show("forall_var + 1"), "(+ forall_var 1)");
    assert_eq!(show("exists_var(1, 2)"), "(call exists_var 1 2)");
}

#[test]
fn contract_clause_spans_and_positions() {
    use spock_syntax::ast::{ContractKind, Item};
    let source = "fn size(x: Int) -> Int requires x >= 1 ensures result >= x { x }";
    let file = spock_syntax::parse(source).unwrap();
    let Item::Fn(f) = &file.items[0] else { panic!() };
    let [pre, post] = f.contracts.as_slice() else { panic!() };
    assert_eq!(pre.kind, ContractKind::Requires);
    assert_eq!(post.kind, ContractKind::Ensures);
    assert_eq!(&source[pre.span.lo as usize..pre.span.hi as usize], "requires x >= 1");
    assert_eq!(&source[post.span.lo as usize..post.span.hi as usize], "ensures result >= x");
    for invalid in [
        "fn f() -> Int requires { 1 }",
        "fn f() -> Int ensures true; { 1 }",
        "fn f() -> Int { requires true; 1 }",
        "trait T { fn f() -> Int ensures true; }",
    ] {
        assert!(spock_syntax::parse(invalid).is_err(), "{invalid}");
    }
}
