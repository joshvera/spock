#!/usr/bin/env python3
"""Differential fuzz of how an `if`'s type flows into the values around it (52db0cf types an if
by its last else, before by its then-branch; neither is the join of the branches). Each seed is a
16-state model (x, y in 0..=3, all reachable) whose one invariant puts a random int-valued
if / else-if (0..=3 fields, literals outside 0..=3, arithmetic) into a context that keeps the
if's type: a set, membership of an out-of-range literal, an Option, a sequence, a tuple, a map
value, a struct field, min/max, a quantifier's domain, choose, a let. A Python evaluator gives the
expected verdict over the 16 states. Checks: the engine at OLD and NEW against it; prove at NEW
(proving an invariant that fails is unsound); check --symbolic at NEW (a violation on a model
that holds is spurious, ok on one that fails is a miss: depth 8 covers the model's diameter 6).
At 2414e02 both orders widen to Int (a mixed Int/range if); 2,000 seeds found nothing at 2e61f7c,
9ab35b0 or 65d6a1a against cac121d.
usage: iffuzz.py LO HI OUT --old SPOCK --new SPOCK [--no-smt] [--keep]"""
import argparse, json, os, random, subprocess, sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import raw_command

_ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
_ap.add_argument("lo", type=int)
_ap.add_argument("hi", type=int)
_ap.add_argument("out")
_ap.add_argument("--old", required=True, help="the spock to compare against")
_ap.add_argument("--new", required=True, help="the spock under test (also runs prove and --symbolic)")
_ap.add_argument("--no-smt", action="store_true", help="skip prove and check --symbolic")
_ap.add_argument("--keep", action="store_true", help="keep every spec, not only findings")
_a = _ap.parse_args()
OLD, NEW = _a.old, _a.new
lo, hi, out = _a.lo, _a.hi, _a.out
smt = not _a.no_smt
os.makedirs(out, exist_ok=True)
STATES = [(x, y) for x in range(4) for y in range(4)]
LITS = [-2, -1, 0, 1, 2, 3, 4, 5, 7, 9]

def leaf(r):
    c = r.randrange(9)
    if c in (0, 1): return ("self.x", lambda x, y: x)
    if c in (2, 3): return ("self.y", lambda x, y: y)
    if c in (4, 5):
        k = r.choice(LITS); return (str(k), lambda x, y, k=k: k)
    if c == 6: return ("(self.x + self.y)", lambda x, y: x + y)
    if c == 7: return ("(self.x - 1)", lambda x, y: x - 1)
    return ("(self.y * 2)", lambda x, y: y * 2)
def cond(r):
    k = r.randrange(4); c = r.randrange(4)
    if c == 0: return (f"self.x > {k}", lambda x, y, k=k: x > k)
    if c == 1: return (f"self.y == {k}", lambda x, y, k=k: y == k)
    if c == 2: return ("self.x < self.y", lambda x, y: x < y)
    k = r.randrange(7); return (f"self.x + self.y >= {k}", lambda x, y, k=k: x + y >= k)
def E(r, d=0):
    if d >= 2 or r.random() < 0.25: return leaf(r)
    n = r.choice([1, 1, 2, 3])
    arms = [(cond(r), E(r, d + 1)) for _ in range(n)]
    last = E(r, d + 1)
    text = "(" + " else ".join(f"if {c[0]} {{ {e[0]} }}" for c, e in arms) + f" else {{ {last[0]} }})"
    def f(x, y, arms=arms, last=last):
        for c, e in arms:
            if c[1](x, y): return e[1](x, y)
        return last[1](x, y)
    return (text, f)
def pred(r):
    e, ef = E(r)
    vals = sorted({ef(x, y) for x, y in STATES})
    k = r.choice(vals) if r.random() < 0.5 else r.choice(LITS)
    k2 = r.choice(LITS)
    outside = r.choice([v for v in LITS if v > 3 or v < 0])
    menu = [
        (f"{{ {e} }} == {{ {k} }}", lambda x, y: ef(x, y) == k),
        (f"{k} in {{ {e} }}", lambda x, y: ef(x, y) == k),
        (f"!({outside} in {{ {e} }})", lambda x, y: ef(x, y) != outside),
        (f"!({outside} in {{ {e}, 1 }})", lambda x, y: ef(x, y) != outside),
        (f"{e} in {{ {k}, {k2}, 3 }}", lambda x, y: ef(x, y) in (k, k2, 3)),
        (f"Some({e}) == Some({k})", lambda x, y: ef(x, y) == k),
        (f"Some({e}) != Some({outside})", lambda x, y: ef(x, y) != outside),
        (f"[{e}][0] == {k}", lambda x, y: ef(x, y) == k),
        (f"({e}, 0).0 == {k}", lambda x, y: ef(x, y) == k),
        (f"{{ i -> {e} for i: 0..=1 }}[0] == {k}", lambda x, y: ef(x, y) == k),
        (f"{{ {e}, {k} }}.min() == {k}", lambda x, y: min(ef(x, y), k) == k),
        (f"{{ {e}, {k} }}.max() == {k}", lambda x, y: max(ef(x, y), k) == k),
        (f"all v in {{ {e}, {k} }} {{ v >= 0 }}", lambda x, y: ef(x, y) >= 0 and k >= 0),
        (f"exists v in {{ {e} }} {{ v == {k} }}", lambda x, y: ef(x, y) == k),
        (f"(choose v in {{ {e}, {k} }} {{ v == {k} }}) == {k}", lambda x, y: True),
        (f"Pt {{ a: {e}, b: {k} }}.a == {k}", lambda x, y: ef(x, y) == k),
        (f"{{ let v = {e}; {{ v }}.len() == 1 && v == {k} }}", lambda x, y: ef(x, y) == k),
        (f"{e} == {k}", lambda x, y: ef(x, y) == k),
        (f"{e} + 1 > {k}", lambda x, y: ef(x, y) + 1 > k),
        (f"(if self.x > 1 {{ {{ {e} }} }} else {{ {{ {k} }} }}).len() == 1", lambda x, y: True),
        (f"(if self.y > 1 {{ Some({e}) }} else {{ None }}) != Some({k})", lambda x, y: not (y > 1 and ef(x, y) == k)),
        (f"{{ {e} }}.len() == 1", lambda x, y: True),
        (f"{e} in {{ {', '.join(map(str, vals))} }}", lambda x, y: True),
        (f"{{ {e}, {outside} }}.len() == (if {e} == {outside} {{ 1 }} else {{ 2 }})", lambda x, y: True),
        (f"{{ {e} }}.max() <= {max(vals)} && {{ {e} }}.min() >= {min(vals)}", lambda x, y: True),
    ]
    return r.choice(menu)
TPL = """struct Pt {{ a: Int, b: Int }}
struct State {{ x: 0..=3, y: 0..=3 }}
impl State {{
    action init() -> State {{ State {{ x: 0, y: 0 }} }}
    action inc_x(self) -> State {{ require self.x < 3; Self {{ ..self, x: self.x + 1 }} }}
    action inc_y(self) -> State {{ require self.y < 3; Self {{ ..self, y: self.y + 1 }} }}
    action next(self) -> State {{ any {{ self.inc_x(), self.inc_y() }} }}
    fn inv(self) -> Bool {{ {p} }}
}}
model m {{ init = State::init; next = State::next; invariants = [State::inv]; deadlock = false; }}
"""
def run(cmd, t=60):
    try:
        p = subprocess.run(raw_command(cmd), capture_output=True, text=True, timeout=t)
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired:
        return "timeout", "", ""
def engine(b, f):
    rc, o, e = run([b, "check", f, "--json", "--no-cache"])
    try:
        d = json.loads(o); k = d["outcome"]["kind"]; return k, d.get("depth")
    except (ValueError, KeyError):
        return f"rc={rc}:{e.strip()[-160:]}", None
finds = 0; tally = {}
for seed in range(lo, hi):
    r = random.Random(seed * 7907 + 3)
    text, g = pred(r)
    expect = "ok" if all(g(x, y) for x, y in STATES) else "invariant"
    edepth = None if expect == "ok" else min(x + y for x, y in STATES if not g(x, y))
    f = os.path.join(out, f"if_{seed}.spock")
    open(f, "w").write(TPL.format(p=text))
    (ka, da), (kb, db) = engine(OLD, f), engine(NEW, f)
    tally[expect] = tally.get(expect, 0) + 1
    bad = []
    if kb != expect: bad.append(("engine NEW", kb, "expected", expect))
    if ka != kb: bad.append(("engine OLD/NEW", ka, kb))
    if smt and expect in ("ok", "invariant"):
        rc, o, e = run([NEW, "prove", f, "--no-cache", "--timeout", "10", "--triage-depth", "0"], 120)
        if expect == "invariant" and rc == 0: bad.append(("PROVE PROVED A FAILING INVARIANT", o[-200:]))
        if rc not in (0, 10, 12, 13, 15): bad.append(("prove rc", rc, (o + e)[-200:]))
        rc2, o2, e2 = run([NEW, "check", f, "--no-cache", "--symbolic", "--depth", "8"], 120)
        if expect == "ok" and rc2 == 12: bad.append(("symbolic violation on a model that holds", o2[-240:]))
        if expect == "invariant" and rc2 == 0: bad.append(("symbolic missed a violation", o2[-200:]))
        if rc2 not in (0, 12): bad.append(("symbolic rc", rc2, (o2 + e2)[-200:]))
        tally[f"prove:{rc}"] = tally.get(f"prove:{rc}", 0) + 1
    if bad:
        finds += 1; print(json.dumps({"seed": seed, "expect": expect, "bad": bad}), flush=True)
    elif not _a.keep:
        os.remove(f)
print(json.dumps({"IFFUZZ": hi - lo, "findings": finds, "tally": tally}))
