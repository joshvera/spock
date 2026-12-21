#!/usr/bin/env python3
"""Symmetry metamorphic fuzz: a symmetric spec checked with and without symmetry must agree
on the verdict and on the length of the shortest counterexample."""
import random, sys, subprocess, json, os
import argparse, concurrent.futures as cf
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import add_common_args, isolate_cache, out_dir, raw_command

S = None
OUT = None

ACTIONS = [
    # (name, params, guard, body)
    ("own", "p: Proc", "self.owner == None", "Self { ..self, owner: Some(p) }"),
    ("release", "p: Proc", "self.owner == Some(p)", "Self { ..self, owner: None }"),
    ("vote", "p: Proc, q: Proc", "!(q in self.votes[p])", "Self { ..self, votes: self.votes.update(p, self.votes[p] | {q}) }"),
    ("unvote", "p: Proc, q: Proc", "q in self.votes[p]", "Self { ..self, votes: self.votes.update(p, self.votes[p] - {q}) }"),
    ("log", "p: Proc", "self.log.len() < 3", "Self { ..self, log: self.log.push(p) }"),
    ("pop", "p: Proc", "self.log.len() > 0 && self.log.head() == p", "Self { ..self, log: self.log.tail() }"),
    ("pair", "p: Proc, q: Proc", "p != q && self.pairs.len() < 3", "Self { ..self, pairs: self.pairs | {(p, q)} }"),
    ("unpair", "p: Proc, q: Proc", "(p, q) in self.pairs", "Self { ..self, pairs: self.pairs - {(p, q)} }"),
    ("msg", "p: Proc", "self.msgs.len() < 3", "Self { ..self, msgs: self.msgs | {Req { from: p, to: self.owner }} }"),
    ("ack", "p: Proc", "Req { from: p, to: None } in self.msgs", "Self { ..self, msgs: self.msgs - {Req { from: p, to: None }}, cnt: self.cnt.update(p, self.cnt[p] + 1) }"),
    ("cntup", "p: Proc", "self.cnt[p] < 2", "Self { ..self, cnt: self.cnt.update(p, self.cnt[p] + 1) }"),
    ("kv", "p: Proc, q: Proc", "!((p, q) in self.kv.keys())", "Self { ..self, kv: self.kv.update((p, q), self.cnt[p]) }"),
]

INVS = [
    "self.log.len() < 3",
    "self.pairs.len() < 3",
    "all p: Proc { self.votes[p].len() < 3 }",
    "!(exists p: Proc { self.votes[p].len() == 2 && self.owner == Some(p) })",
    "self.msgs.len() < 2",
    "all p: Proc { self.cnt[p] < 2 }",
    "!(exists p: Proc, q: Proc { p != q && (p, q) in self.pairs && (q, p) in self.pairs })",
    "!(self.log.len() == 2 && self.log[0] != self.log[1])",
    "self.kv.len() < 3",
    "!(exists p: Proc { self.kv.keys() <= {(p, p)} && self.kv.len() == 1 })",
    "(self.owner == None) || self.pairs.len() < 2",
    "!(exists p: Proc { Req { from: p, to: Some(p) } in self.msgs })",
]

HEAD = """type Proc;
type Msg = | Req { from: Proc, to: Option<Proc> }
struct State {
    owner: Option<Proc>,
    votes: Map<Proc, Set<Proc>>,
    log: Seq<Proc>,
    pairs: Set<(Proc, Proc)>,
    msgs: Set<Msg>,
    cnt: Map<Proc, 0..=3>,
    kv: Map<(Proc, Proc), Int>,
}
impl State {
    action init() -> State {
        State { owner: None, votes: { p -> {} for p: Proc }, log: [], pairs: {}, msgs: {}, cnt: { p -> 0 for p: Proc }, kv: {} }
    }
"""


def gen(seed):
    r = random.Random(seed)
    acts = r.sample(ACTIONS, r.randint(2, 6))
    src = [HEAD]
    calls = []
    for name, params, guard, body in acts:
        src.append(f"    action {name}(self{', ' if params else ''}{params}) -> State {{ require {guard}; {body} }}")
        if params == "p: Proc":
            calls.append(f"any p: Proc {{ self.{name}(p) }}")
        elif params:
            calls.append(f"any p: Proc, q: Proc {{ self.{name}(p, q) }}")
        else:
            calls.append(f"self.{name}()")
    src.append("    action next(self) -> State { any { " + ", ".join(calls) + " } }")
    invs = r.sample(INVS, r.randint(1, 3))
    for i, e in enumerate(invs):
        src.append(f"    fn inv{i}(self) -> Bool {{ {e} }}")
    src.append("    fn bound(self) -> Bool { self.log.len() <= 3 && self.msgs.len() <= 3 && self.kv.len() <= 4 }")
    src.append("}")
    n = r.randint(2, 4)
    atoms = ", ".join(f"p{i}" for i in range(n))
    inv = ", ".join(f"State::inv{i}" for i in range(len(invs)))
    dl = r.choice(["deadlock = false;", ""])
    src.append(f"model plain {{ type Proc = {{{atoms}}}; init = State::init; next = State::next; {dl} invariants = [{inv}]; constraints = [State::bound]; }}")
    src.append("model sym { ..plain; symmetry = [Proc]; }")
    return "\n".join(src) + "\n"


def run(path, model, w):
    p = subprocess.run(raw_command([S, "check", path, "--model", model, "--no-cache", "--json", "--workers", str(w), "--max-distinct", "300000"]), capture_output=True, text=True, timeout=120)
    try:
        d = json.loads(p.stdout)
    except Exception:
        return ("CRASH", p.stderr[:300])
    o = d["outcome"]
    return (o["kind"], o.get("name"), len(o.get("trace") or d.get("trace") or []), d["distinct"])


def main(lo, hi):
    for seed in range(lo, hi):
        path = f"{OUT}/s_{seed}.spock"
        open(path, "w").write(gen(seed))
        a = run(path, "plain", 4)
        b = run(path, "sym", 4)
        c = run(path, "sym", 1)
        bad = a[:3] != b[:3] or b != c or (a[0] == "ok" and b[3] > a[3])
        if a[0] == "error" or b[0] == "error":
            bad = True
        if bad:
            print(seed, a, b, c, flush=True)
        else:
            os.remove(path)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description="usage: symmetry_fuzz.py FROM TO")
    ap.add_argument("lo", type=int); ap.add_argument("hi", type=int)
    add_common_args(ap, "symmetry_fuzz")
    a = ap.parse_args()
    isolate_cache()
    S, OUT = a.spock, out_dir("symmetry_fuzz", a.out)
    main(a.lo, a.hi)
