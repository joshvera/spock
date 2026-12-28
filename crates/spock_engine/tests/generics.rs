mod common;

use spock_engine::Outcome;

use common::{check_both, load};

fn run(src: &str, model: &str) -> Outcome {
    let program = load(src, model);
    check_both(&program).outcome
}

#[test]
fn generic_net_trait_passes_good_net_and_catches_bug_in_shitty_net() {
    let src = r#"
type Node;
type Msg = | Token

trait Net<N, M> {
    action init() -> Self;
    action send(self, to: N, m: M) -> Self;
    action recv(self, at: N) -> (Self, M);
    spec fn pending(&self) -> Int;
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
    spec fn pending(&self) -> Int { self.msgs.len() }
}

struct ShittyNet<N, M> {
    msgs: Set<(N, M)>,
}

impl<N, M> Net<N, M> for ShittyNet<N, M> {
    action init() -> Self { ShittyNet { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        ShittyNet { msgs: self.msgs | {(to, m)} }
    }
    action recv(self, at: N) -> (Self, M) {
        let pair = one_of(self.msgs);
        require pair.0 == at;
        // Bug: duplicates delivery by keeping `pair` in flight!
        (self, pair.1)
    }
    spec fn pending(&self) -> Int { self.msgs.len() }
}

struct Ring {
    holders: Set<Node>,
    net: any Net<Node, Msg>,
}

impl Ring {
    action init() -> Ring {
        any n: Node {
            let net = Net::<Node, Msg>::init();
            Ring { holders: {n}, net }
        }
    }

    action next(self) -> Ring {
        any {
            any from: Node, to: Node {
                require from in self.holders;
                let net = self.net.send(to, Token);
                Ring { holders: self.holders - {from}, net }
            },
            any at: Node {
                let (net, _) = self.net.recv(at);
                Ring { holders: self.holders | {at}, net }
            },
        }
    }

    fn at_most_one_holder(self) -> Bool {
        self.holders.len() <= 1
    }
}

model ring {
    type Node = {a, b};
    init = Ring::init;
    next = Ring::next;
    invariants = Ring::at_most_one_holder;
}
"#;
    assert!(matches!(run(src, "ring[Net<Node, Msg>=GoodNet]"), Outcome::Ok));
    assert!(matches!(
        run(src, "ring[Net<Node, Msg>=ShittyNet]"),
        Outcome::InvariantViolated { .. }
    ));
}

#[test]
fn generic_result_and_wrapper_composition_model_check() {
    let src = r#"
type Key;
type Val = 0..=2;
type DbErr = | Timeout | Full
type Res<T, E> = | Ok(T) | Err(E)

trait Store<K, V> {
    action init() -> Self;
    action put(self, k: K, v: V) -> (Self, Res<V, DbErr>);
    spec fn value_of(&self, k: K) -> Option<V>;
}

struct Mem<K, V> {
    data: Map<K, V>,
}

impl<K, V> Store<K, V> for Mem<K, V> {
    action init() -> Self { Mem { data: {} } }
    action put(self, k: K, v: V) -> (Self, Res<V, DbErr>) {
        (Mem { data: self.data.update(k, v) }, Ok(v))
    }
    spec fn value_of(&self, k: K) -> Option<V> {
        if k in self.data.keys() { Some(self.data[k]) } else { None }
    }
}

struct Flaky<K, V> {
    inner: Mem<K, V>,
}

impl<K, V> Store<K, V> for Flaky<K, V> {
    action init() -> Self {
        let inner = Mem::<K, V>::init();
        Flaky { inner }
    }
    action put(self, k: K, v: V) -> (Self, Res<V, DbErr>) {
        any {
            {
                let (inner, res) = self.inner.put(k, v);
                (Flaky { inner }, res)
            },
            (self, Err(Timeout)),
        }
    }
    spec fn value_of(&self, k: K) -> Option<V> {
        self.inner.value_of(k)
    }
}

struct App {
    db: any Store<Key, Val>,
    acked: Map<Key, Val>,
}

impl App {
    action init() -> App {
        let db = Store::<Key, Val>::init();
        App { db, acked: {} }
    }

    action next(self) -> App {
        any k: Key, v: Val {
            let (db, res) = self.db.put(k, v);
            match res {
                Ok(written) => App { db, acked: self.acked.update(k, written) },
                Err(_) => App { ..self, db },
            }
        }
    }

    fn acked_matches_db(self) -> Bool {
        all k: Key {
            k in self.acked.keys() ==> self.db.value_of(k) == Some(self.acked[k])
        }
    }
}

model m {
    type Key = {k1};
    init = App::init;
    next = App::next;
    invariants = App::acked_matches_db;
}
"#;
    for m in ["m[Store<Key, Val>=Mem]", "m[Store<Key, Val>=Flaky]"] {
        assert!(matches!(run(src, m), Outcome::Ok), "expected Ok for {m}");
    }
}
