#!/usr/bin/env python3
"""Symmetry metamorphic fuzz: a symmetric spec checked with and without symmetry must agree
on the verdict, on the length of the shortest counterexample and, with --cover guards, on each
guard goal's status.

Beyond total reads, the generated specs use the shapes where evaluation order can leak a
symmetry (#55, #56): partial map reads under `all`/`any`, `choose` with a unique match,
`enabled` over `any p: Proc`, state constraints and step properties. A `choose` with ties
and a sequence comprehension over atoms stop a symmetric check with an error (RFD0007): a
seed that uses one (tagged `tie`) must still agree, or be `safe`, where only the symmetric
check errs.

    symmetry_fuzz.py FROM TO          generated seeds FROM..TO
    symmetry_fuzz.py --corpus         the checked-in cases in symmetry_corpus/

Each corpus file starts with `// expect: agree` or `// expect: break #N` (a known break).
A disagreement on an `agree` case, or an unexpected one on a seed, exits 1."""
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

# Expressions that read the partial map `pm` (keys may be missing), use `choose`, or ask
# `enabled` over `any p: Proc`. Each is guarded so the initial state doesn't error.
PARTIAL = [
    "self.pm.len() == 0 || !(all p: Proc { self.pm[p] == 0 })",
    "self.pm.len() == 0 || any p: Proc { self.pm[p] == 1 }",
    "self.pm.len() == 0 || (choose p: Proc { self.pm[p] == 1 }) in self.x",
    "self.pm.len() == 0 || enabled(self.probe())",
    "!enabled(self.probe()) || self.x.len() < 2",
    "self.x.len() != 1 || (choose p: Proc { p in self.x }) in self.pm.keys()",
    "all p: Proc { !(p in self.pm.keys()) || self.pm[p] < 2 }",
]
# Code that reads the order of the atoms: a `choose` whose condition several atoms can meet
# (#56), and a sequence comprehension over a type or a set of atoms. A symmetric check stops
# with an error at them, as the symmetric evaluator refuses them (RFD0007), so they must
# never give an answer the plain check doesn't.
TIES = [
    "self.x.len() == 0 || (choose p: Proc { true }) in self.x",
    "self.pm.len() < 2 || self.pm[choose p: Proc { p in self.pm.keys() }] == 0",
    "self.x.len() == 0 || [p for p: Proc].head() in self.x",
    "self.log.len() < 2 || self.log != [p for p in self.x]",
]
# Step properties: (self, next).
STEP = [
    "next.pm.len() >= self.pm.len() || self.x.len() == 2",
    "self.pm.len() == 0 || !(any p: Proc { self.pm[p] == 1 }) || next.x.len() >= self.x.len()",
    "!enabled(self.probe()) || next.pm.len() <= 2",
    "self.x.len() != 1 || next.x.len() != 1 || (choose p: Proc { p in self.x }) in next.x",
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
    pm: Map<Proc, Int>,
    x: Set<Proc>,
}
impl State {
    action init() -> State {
        State { owner: None, votes: { p -> {} for p: Proc }, log: [], pairs: {}, msgs: {}, cnt: { p -> 0 for p: Proc }, kv: {}, pm: {}, x: {} }
    }
    action probe(self) -> State { any p: Proc { self.hit(p) } }
    action hit(self, p: Proc) -> State { require self.pm[p] == 1; self }
"""

PARTIAL_ACTIONS = [
    ("put", "p: Proc", "self.pm.len() < 2", "Self { ..self, pm: self.pm.update(p, 1) }"),
    ("bump", "p: Proc", "p in self.pm.keys() && self.pm[p] < 2", "Self { ..self, pm: self.pm.update(p, self.pm[p] + 1) }"),
    ("add", "p: Proc", "!(p in self.x) && self.x.len() < 2", "Self { ..self, x: self.x | {p} }"),
]


def gen(seed):
    """The spec for `seed`, and whether it uses a `choose` with ties (#56)."""
    r = random.Random(seed)
    acts = r.sample(ACTIONS, r.randint(2, 5)) + r.sample(PARTIAL_ACTIONS, r.randint(1, 3))
    pool = PARTIAL + (TIES if r.random() < 0.2 else [])
    used = []
    def pick():
        e = r.choice(pool)
        used.append(e)
        return e
    # A guard that reads the partial map, a choose or `enabled`.
    if r.random() < 0.6:
        acts.append(("gate", "p: Proc", f"!(p in self.x) && ({pick()})", "Self { ..self, x: self.x | {p} }"))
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
    invs = r.sample(INVS, r.randint(0, 2)) + [pick() for _ in range(r.randint(0, 2))]
    if not invs:
        invs = [r.choice(INVS)]
    for i, e in enumerate(invs):
        src.append(f"    fn inv{i}(self) -> Bool {{ {e} }}")
    src.append("    fn bound(self) -> Bool { self.log.len() <= 3 && self.msgs.len() <= 3 && self.kv.len() <= 4 }")
    constraints = ["State::bound"]
    if r.random() < 0.4:
        src.append(f"    fn keep(self) -> Bool {{ {pick()} }}")
        constraints.append("State::keep")
    steps = []
    if r.random() < 0.4:
        e = r.choice(STEP)
        used.append(e)
        src.append(f"    fn sp(self, next: State) -> Bool {{ {e} }}")
        steps.append("State::sp")
    src.append("}")
    n = r.randint(2, 4)
    atoms = ", ".join(f"p{i}" for i in range(n))
    inv = ", ".join(f"State::inv{i}" for i in range(len(invs)))
    dl = r.choice(["deadlock = false;", ""])
    sp = f" step_properties = [{', '.join(steps)}];" if steps else ""
    src.append(f"model plain {{ type Proc = {{{atoms}}}; init = State::init; next = State::next; {dl} invariants = [{inv}]; constraints = [{', '.join(constraints)}];{sp} }}")
    src.append("model sym { ..plain; symmetry = [Proc]; }")
    tie = any(e in TIES or "choose p: Proc { true }" in e for e in used)
    return "\n".join(src) + "\n", tie


def run(path, model, w, cover=False):
    args = [S, "check", path, "--model", model, "--no-cache", "--json", "--workers", str(w), "--max-distinct", "300000"]
    if cover:
        args += ["--cover", "guards"]
    try:
        p = subprocess.run(raw_command(args), capture_output=True, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        return ("TIMEOUT",)
    try:
        d = json.loads(p.stdout)
    except Exception:
        return ("CRASH", p.stderr[:300])
    o = d["outcome"]
    if o.get("cause") == "budget":
        return ("BUDGET",)
    if cover:
        # Each guard goal's status, by where it is (ids differ: they hash the model's name).
        goals = (d.get("coverage") or {}).get("guards") or []
        return (o["kind"], tuple(sorted(
            (g["action"], g["require"], g.get("part"), g.get("form"), g["status"]) for g in goals)))
    return (o["kind"], o.get("name"), len(o.get("trace") or d.get("trace") or []), d["distinct"])


def compare(path):
    """Why `plain` and `sym` disagree on `path`, or None. A symmetric error the plain run hides
    behind an earlier false element is allowed (RFD0007, "The symmetric evaluator"): returns "safe"."""
    a = run(path, "plain", 4)
    b = run(path, "sym", 4)
    c = run(path, "sym", 1)
    # A run the state budget stopped decides nothing to compare.
    if "BUDGET" in (a[0], b[0], c[0]):
        return "budget"
    if a[0] in ("CRASH", "TIMEOUT") or b[0] in ("CRASH", "TIMEOUT"):
        return f"{a} {b}"
    if b != c:
        return f"workers differ: {b} {c}"
    if a[:3] != b[:3]:
        # The symmetric check erring where the plain one answers or errs elsewhere is the
        # safe side: a refusal (RFD0007), or an error the plain run hides behind an earlier
        # false element.
        if b[0] == "error":
            return "safe"
        return f"verdict: plain {a} sym {b}"
    if a[0] == "ok" and b[3] > a[3]:
        return f"more states: plain {a} sym {b}"
    if a[0] == "ok":
        ga, gb = run(path, "plain", 4, cover=True), run(path, "sym", 4, cover=True)
        if "BUDGET" not in (ga[0], gb[0]) and ga != gb:
            return f"guards: plain {ga} sym {gb}"
    return None


def main(lo, hi):
    failed = 0
    for seed in range(lo, hi):
        path = f"{OUT}/s_{seed}.spock"
        text, tie = gen(seed)
        open(path, "w").write(text)
        why = compare(path)
        if why is None or why == "budget":
            os.remove(path)
        elif why == "safe":
            print(seed, "safe (tie)" if tie else "safe", why, flush=True)
        else:
            failed += 1
            print(seed, "FAIL", why, flush=True)
    return failed


def corpus():
    d = os.path.join(os.path.dirname(os.path.abspath(__file__)), "symmetry_corpus")
    failed = 0
    for name in sorted(os.listdir(d)):
        path = os.path.join(d, name)
        expect = open(path).readline().strip().removeprefix("// expect:").strip()
        why = compare(path)
        ok = why is None or why == "safe" if expect == "agree" else True
        print(f"{name}: expect {expect}: {'agrees' if why is None else why}", flush=True)
        failed += not ok
    return failed


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description="usage: symmetry_fuzz.py FROM TO | --corpus")
    ap.add_argument("lo", type=int, nargs="?"); ap.add_argument("hi", type=int, nargs="?")
    ap.add_argument("--corpus", action="store_true", help="run symmetry_corpus/ instead")
    add_common_args(ap, "symmetry_fuzz")
    a = ap.parse_args()
    isolate_cache()
    S, OUT = a.spock, out_dir("symmetry_fuzz", a.out)
    if a.corpus:
        sys.exit(1 if corpus() else 0)
    if a.lo is None or a.hi is None:
        ap.error("give FROM TO, or --corpus")
    sys.exit(1 if main(a.lo, a.hi) else 0)
