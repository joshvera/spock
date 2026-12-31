use spock_syntax::{Files, SourceRoot, parse};
use spock_types::{Constants, Entry, load_entry, lower, models, models_in_entry};
use std::collections::HashMap;

fn ok(src: &str) -> spock_ir::Program {
    let file = parse(src).expect("parses");
    match lower(&file, "test.spock", None) {
        Ok(p) => p,
        Err(es) => panic!(
            "expected ok, got:\n{}",
            es.iter().map(|d| d.message.as_str()).collect::<Vec<_>>().join("\n")
        ),
    }
}

fn ok_model(src: &str, model: &str) -> spock_ir::Program {
    let file = parse(src).expect("parses");
    match lower(&file, "test.spock", Some(model)) {
        Ok(p) => p,
        Err(es) => panic!(
            "expected ok for {model}, got:\n{}",
            es.iter().map(|d| d.message.as_str()).collect::<Vec<_>>().join("\n")
        ),
    }
}

fn fail(src: &str) -> String {
    let file = parse(src).expect("parses");
    match lower(&file, "test.spock", None) {
        Ok(_) => panic!("expected error, got ok"),
        Err(es) => es.into_iter().map(|d| d.message).collect::<Vec<_>>().join("\n"),
    }
}

#[test]
fn generic_variant_and_alias_monomorphize_independently() {
    let p = ok(r#"
type Result<T, E> =
    | Ok(T)
    | Err(E)

type Pair<A, B> = (A, B);

struct S {
    a: Result<0..=2, Bool>,
    b: Result<Bool, 0..=2>,
    p: Pair<0..=2, Bool>,
}

impl S {
    action init() -> S {
        S {
            a: Result::<0..=2, Bool>::Ok(0),
            b: Err(1),
            p: (0, true),
        }
    }

    action next(self) -> S {
        match self.a {
            Ok(n) => {
                require n < 2;
                S { ..self, a: Result::Ok(n + 1), b: Ok(true) }
            }
            Err(_) => S { ..self, a: Ok(0) },
        }
    }

    fn inv(self) -> Bool {
        match self.b {
            Ok(flag) => flag || self.p.1,
            Err(code) => code <= 2,
        }
    }
}

model m {
    init = S::init;
    next = S::next;
    invariants = S::inv;
}
"#);
    assert!(p.types.iter().any(|t| t.name.starts_with("Result<")));
}

#[test]
fn generic_struct_and_inherent_impl_monomorphize() {
    ok(r#"
struct Bag<K, V> {
    items: Map<K, V>,
}

impl<K, V> Bag<K, V> {
    fn empty() -> Self {
        Bag { items: {} }
    }

    fn put(self, k: K, v: V) -> Self {
        Self { items: self.items.update(k, v) }
    }

    fn count(self) -> Int {
        self.items.len()
    }
}

struct S {
    bag: Bag<0..=1, Bool>,
}

impl S {
    action init() -> S {
        S { bag: Bag::<0..=1, Bool>::empty() }
    }

    action next(self) -> S {
        S { bag: self.bag.put(0, true) }
    }

    fn ok(self) -> Bool {
        self.bag.count() <= 2
    }
}

model m {
    init = S::init;
    next = S::next;
    invariants = S::ok;
}
"#);
}

#[test]
fn generic_trait_expands_and_checks_both_impls_and_pins() {
    let src = r#"
type Node;
type Msg = | Ping | Pong

trait Net<N, M> {
    action init() -> Self;
    action send(self, to: N, m: M) -> Self;
    action recv(self, at: N) -> (Self, M);
    fn pending(&self) -> Int;
    spec fn flight(&self) -> Set<(N, M)>;
}

struct GoodNet<N, M> {
    msgs: Set<(N, M)>,
}

impl<N, M> Net<N, M> for GoodNet<N, M> {
    action init() -> Self { GoodNet { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        GoodNet { msgs: self.msgs | {(to, m)} }
    }
    action recv(self, at: N) -> (Self, M) {
        let pair = one_of(self.msgs);
        require pair.0 == at;
        (GoodNet { msgs: self.msgs - {pair} }, pair.1)
    }
    fn pending(&self) -> Int { self.msgs.len() }
    spec fn flight(&self) -> Set<(N, M)> { self.msgs }
}

struct ShittyNet<N, M> {
    msgs: Set<(N, M)>,
}

impl<N, M> Net<N, M> for ShittyNet<N, M> {
    action init() -> Self { ShittyNet { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        any {
            ShittyNet { msgs: self.msgs | {(to, m)} },
            self,
        }
    }
    action recv(self, at: N) -> (Self, M) {
        let pair = one_of(self.msgs);
        require pair.0 == at;
        (self, pair.1)
    }
    fn pending(&self) -> Int { self.msgs.len() }
    spec fn flight(&self) -> Set<(N, M)> { self.msgs }
}

struct S {
    net: any Net<Node, Msg>,
}

impl S {
    action init() -> S {
        let net = Net::<Node, Msg>::init();
        S { net }
    }

    action next(self) -> S {
        any n: Node {
            any {
                {
                    let net = self.net.send(n, Ping);
                    S { net }
                },
                {
                    let (net, _) = self.net.recv(n);
                    S { net }
                },
            }
        }
    }

    fn inv(self) -> Bool {
        self.net.pending() >= 0 && self.net.flight().len() == self.net.pending()
    }
}

model both {
    type Node = {a, b};
    init = S::init;
    next = S::next;
    invariants = S::inv;
}

model pinned_full {
    type Node = {a, b};
    type Net<Node, Msg> = GoodNet<Node, Msg>;
    init = S::init;
    next = S::next;
    invariants = S::inv;
}

model pinned_short {
    type Node = {a, b};
    type Net<Node, Msg> = ShittyNet;
    init = S::init;
    next = S::next;
    invariants = S::inv;
}
"#;
    let file = parse(src).expect("parses");
    let ms = models(&file);
    assert_eq!(
        ms,
        vec![
            "both[Net<Node, Msg>=GoodNet]",
            "both[Net<Node, Msg>=ShittyNet]",
            "pinned_full",
            "pinned_short",
        ]
    );
    for m in &ms {
        ok_model(src, m);
    }
}

#[test]
fn typed_let_allows_generic_trait_ctor_without_turbofish() {
    ok(r#"
type Node;

trait Net<N> {
    action init() -> Self;
    action touch(self, n: N) -> Self;
}

struct Bag<N> { seen: Set<N> }

impl<N> Net<N> for Bag<N> {
    action init() -> Self { Bag { seen: {} } }
    action touch(self, n: N) -> Self { Bag { seen: self.seen | {n} } }
}

struct S { net: any Net<Node> }

impl S {
    action init() -> S {
        let net: any Net<Node> = Net::init();
        S { net }
    }
    action next(self) -> S {
        any n: Node {
            let net = self.net.touch(n);
            S { net }
        }
    }
}

model m {
    type Node = {a};
    init = S::init;
    next = S::next;
}
"#);
}

#[test]
fn two_distinct_instantiations_of_same_generic_trait_stay_isolated() {
    let src = r#"
type Ctrl = | Heartbeat
type Data = | Payload

trait Pipe<M> {
    action init() -> Self;
    action push(self, m: M) -> Self;
}

struct Bag<M> { items: Set<M> }

impl<M> Pipe<M> for Bag<M> {
    action init() -> Self { Bag { items: {} } }
    action push(self, m: M) -> Self { Bag { items: self.items | {m} } }
}

struct S {
    ctrl: any Pipe<Ctrl>,
    data: any Pipe<Data>,
}

impl S {
    action init() -> S {
        let ctrl = Pipe::<Ctrl>::init();
        let data = Pipe::<Data>::init();
        S { ctrl, data }
    }
    action next(self) -> S {
        let ctrl = self.ctrl.push(Heartbeat);
        let data = self.data.push(Payload);
        S { ctrl, data }
    }
}

model m {
    init = S::init;
    next = S::next;
}
"#;
    ok(src);

    // Swapping `ctrl` and `data` fields must be rejected!
    let swapped = src.replace("S { ctrl, data }", "S { ctrl: data, data: ctrl }");
    let msg = fail(&swapped);
    assert!(msg.contains("expected") || msg.contains("any Pipe"), "{msg}");
}

#[test]
fn generic_trait_enforces_opacity_linearity_and_commit_rule() {
    let base = r#"
trait Store<V> {
    action init() -> Self;
    action put(self, v: V) -> (Self, Bool);
}

struct Mem<V> { last: Option<V> }

impl<V> Store<V> for Mem<V> {
    action init() -> Self { Mem { last: None } }
    action put(self, v: V) -> (Self, Bool) {
        any {
            (Mem { last: Some(v) }, true),
            (self, false),
        }
    }
}

struct S { db: any Store<0..=2> }
"#;

    // 1. Opaque field read rejected.
    let opaque_err = fail(&format!(
        "{base}
impl S {{
    action init() -> S {{ let db = Store::<0..=2>::init(); S {{ db }} }}
    action next(self) -> S {{ let _ = self.db.last; self }}
}}
model m {{ init = S::init; next = S::next; }}"
    ));
    assert!(opaque_err.contains("opaque"), "{opaque_err}");

    // 2. Commit rule after consuming generic trait action rejected.
    let commit_err = fail(&format!(
        "{base}
impl S {{
    action init() -> S {{ let db = Store::<0..=2>::init(); S {{ db }} }}
    action next(self) -> S {{
        let (db, ok) = self.db.put(1);
        require ok;
        S {{ db }}
    }}
}}
model m {{ init = S::init; next = S::next; }}"
    ));
    assert!(commit_err.contains("cannot guard with `require`"), "{commit_err}");

    // 3. `any Trait` inside generic type argument rejected.
    let nested_err = fail(&format!(
        "{base}
type Box<T> = | Wrap(T)
struct Bad {{ b: Box<any Store<0..=2>> }}
impl Bad {{ action init() -> Bad {{ Bad {{ b: Wrap(Store::<0..=2>::init()) }} }} action next(self) -> Bad {{ self }} }}
model m {{ init = Bad::init; next = Bad::next; }}"
    ));
    assert!(nested_err.contains("cannot appear inside"), "{nested_err}");
}

#[test]
fn generic_state_struct_works_as_model_root() {
    ok(r#"
type Node;

struct Ring<N> {
    holder: N,
}

impl<N> Ring<N> {
    action init() -> Self {
        any n: N {
            Ring { holder: n }
        }
    }

    action next(self) -> Self {
        any n: N {
            Self { holder: n }
        }
    }

    fn inv(self) -> Bool {
        self.holder == self.holder
    }
}

model m {
    type Node = {a, b};
    init = Ring::<Node>::init;
    next = Ring::<Node>::next;
    invariants = Ring::<Node>::inv;
}
"#);
}

#[test]
fn cross_module_generic_trait_expands_and_lowers() {
    struct MemFiles(HashMap<String, String>);
    impl Files for MemFiles {
        fn read(&self, path: &str) -> Result<String, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("missing {path}"))
        }
    }
    let net_src = r#"
trait Net<N, M> {
    action init() -> Self;
    action send(self, to: N, m: M) -> Self;
}

struct Good<N, M> { msgs: Set<(N, M)> }

impl<N, M> Net<N, M> for Good<N, M> {
    action init() -> Self { Good { msgs: {} } }
    action send(self, to: N, m: M) -> Self { Good { msgs: self.msgs | {(to, m)} } }
}

struct Lossy<N, M> { msgs: Set<(N, M)> }

impl<N, M> Net<N, M> for Lossy<N, M> {
    action init() -> Self { Lossy { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        any { Lossy { msgs: self.msgs | {(to, m)} }, self }
    }
}
"#;
    let app_src = r#"
use net;

type Node;
type Msg = | Ping

struct App {
    net: any net::Net<Node, Msg>,
}

impl App {
    action init() -> App {
        let net = net::Net::<Node, Msg>::init();
        App { net }
    }
    action next(self) -> App {
        any n: Node {
            let net = self.net.send(n, Ping);
            App { net }
        }
    }
}

model both {
    type Node = {a};
    init = App::init;
    next = App::next;
}
"#;
    let mut map = HashMap::new();
    map.insert("/proj/net.spock".to_owned(), net_src.to_owned());
    map.insert("/proj/app.spock".to_owned(), app_src.to_owned());
    let files = MemFiles(map);
    let root = SourceRoot::new("/proj");
    let app_file = parse(app_src).expect("parses");

    let entry = Entry { path: "/proj/app.spock", source: app_src, root: &root, files: &files };
    let ms = models_in_entry(&app_file, entry);
    assert_eq!(
        ms,
        vec!["both[net::Net<Node, Msg>=net::Good]", "both[net::Net<Node, Msg>=net::Lossy]"]
    );
    for m in &ms {
        load_entry(entry, Some(m), Constants::Bound)
            .unwrap_or_else(|es| panic!("failed for {m}: {es:?}"));
    }
}

#[test]
fn nested_impl_arguments_bind_inner_parameters() {
    let src = r#"
struct Cell<T> { value: T }
impl<T> Cell<Seq<T>> {
    fn first(self) -> T { self.value.head() }
}
struct S { xs: Cell<Seq<Int>> }
impl S {
    action init() -> S { S { xs: Cell { value: [11] } } }
    action next(self) -> S { self }
    fn ok(self) -> Bool { self.xs.first() == 11 }
}
model m { init = S::init; next = S::next; invariants = [S::ok]; }
"#;
    ok(src);
    // A different constructor must not make the Seq method available.
    let other = src.replace("Cell<Seq<Int>>", "Cell<Set<Int>>").replace("[11]", "{11}");
    assert!(fail(&other).contains("first"));
}

#[test]
fn discovery_and_lowering_both_match_nested_trait_impls() {
    let src = r#"
trait Store<M> { action init() -> Self; }
struct Nested<T> { last: Option<T> }
impl<T> Store<Seq<T>> for Nested<T> {
    action init() -> Self { Nested { last: None } }
}
struct Plain<T> { last: Option<T> }
impl<T> Store<T> for Plain<T> {
    action init() -> Self { Plain { last: None } }
}
struct S { db: any Store<Seq<Int>> }
impl S {
    action init() -> S { let db: any Store<Seq<Int>> = Store::init(); S { db } }
    action next(self) -> S { self }
}
model m { init = S::init; next = S::next; }
"#;
    let names = models(&parse(src).unwrap());
    assert_eq!(names, ["m[Store<Seq<Int>>=Nested]", "m[Store<Seq<Int>>=Plain]"]);
    for name in names {
        ok_model(src, &name);
    }
    let no_match = src.replace("Store<Seq<Int>>", "Store<Set<Int>>");
    assert_eq!(models(&parse(&no_match).unwrap()), ["m[Store<Set<Int>>=Plain]"]);
    ok_model(&no_match, "m[Store<Set<Int>>=Plain]");
}

#[test]
fn repeated_impl_parameters_agree_even_inside_aliases_and_tuples() {
    let src = r#"
type Wrapped<T> = Seq<(T, T)>;
trait Slot<M> { action init() -> Self; }
struct EqPair<T> { last: Option<T> }
impl<T> Slot<Seq<(T, T)>> for EqPair<T> {
    action init() -> Self { EqPair { last: None } }
}
struct Any<T> { last: Option<T> }
impl<T> Slot<T> for Any<T> {
    action init() -> Self { Any { last: None } }
}
struct S { db: any Slot<Wrapped<Int>> }
impl S {
    action init() -> S { let db: any Slot<Wrapped<Int>> = Slot::init(); S { db } }
    action next(self) -> S { self }
}
model m { init = S::init; next = S::next; }
"#;
    let names = models(&parse(src).unwrap());
    assert_eq!(names, ["m[Slot<Wrapped<Int>>=EqPair]", "m[Slot<Wrapped<Int>>=Any]"]);
    for name in names {
        ok_model(src, &name);
    }
    let different = src.replace("Wrapped<Int>", "Seq<(Int, Bool)>");
    let names = models(&parse(&different).unwrap());
    assert_eq!(names, ["m[Slot<Seq<(Int, Bool)>>=Any]"]);
    ok_model(&different, &names[0]);
}

#[test]
fn a_short_impl_name_must_not_select_the_first_specialization_twice() {
    let src = r#"
trait Store<M> { action init() -> Self; fn ok(self) -> Bool; }
struct Mem<T> { item: T }
impl Store<Int> for Mem<Bool> {
    action init() -> Self { Mem { item: true } }
    fn ok(self) -> Bool { true }
}
impl Store<Int> for Mem<Int> {
    action init() -> Self { Mem { item: 0 } }
    fn ok(self) -> Bool { false }
}
struct S { db: any Store<Int> }
impl S {
    action init() -> S { let db: any Store<Int> = Store::init(); S { db } }
    action next(self) -> S { self }
    fn ok(self) -> Bool { self.db.ok() }
}
model m { init = S::init; next = S::next; invariants = [S::ok]; }
"#;
    let file = parse(src).unwrap();
    let names = models(&file);
    assert_eq!(names, ["m[Store<Int>=Mem<Bool>]", "m[Store<Int>=Mem<Int>]"]);
    for (name, expected) in names.iter().zip(["Mem<Bool>", "Mem<Int>"]) {
        let p = ok_model(src, name);
        assert_eq!(p.show(p.state_fields()[0].ty), expected);
    }
    let err = lower(&file, "test.spock", Some("m[Store<Int>=Mem]")).unwrap_err();
    assert!(err.iter().any(|d| d.message.contains("ambiguous implementation Mem")));
    let pinned = src.replace("model m {", "model m { type Store<Int> = Mem;");
    assert!(fail(&pinned).contains("ambiguous implementation Mem"));
    ok(&pinned.replace("= Mem;", "= Mem<Int>;"));
}
