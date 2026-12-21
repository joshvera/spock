#!/usr/bin/env python3
"""exprfuzz.py LO HI OLD NEW: random expressions of mixed precedence (+ - * / %, comparisons,
&& || ==>, !, parens, else-if chains with Int branches, let blocks, quantifiers) in an Int fn
and a Bool invariant; `check --ir` must be byte-identical between OLD and NEW (a tree-shape
change: associativity, precedence or nesting), and so must `check --json` minus seconds. Specs
that differ stay in OUT. 1,500 seeds: no difference across 2414e02 (cac121d / 9ab35b0) or
ae6e8a9 (9ab35b0 / 65d6a1a).
usage: exprfuzz.py LO HI OLD NEW [--out DIR]"""
import json, os, random, subprocess, sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import raw_command, without_assessment

lo, hi, OLD, NEW = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3], sys.argv[4]
OUT = sys.argv[sys.argv.index("--out") + 1] if "--out" in sys.argv else "exprfuzz_out"
def I(r, d):
    c = r.randrange(10 if d < 4 else 3)
    if c == 0: return str(r.randrange(0, 9))
    if c == 1: return r.choice(["self.x", "self.y"])
    if c == 2: return f"({r.choice(['self.x', 'self.y'])} + {r.randrange(3)})"
    if c in (3, 4, 5):
        n = r.randrange(2, 6)
        return "(" + f" {r.choice(['+', '-', '*'])} ".join(I(r, d + 1) for _ in range(n)) + ")" if r.random() < 0.5 else \
            " ".join(sum(([I(r, d + 1), r.choice(['+', '-', '*', '+'])] for _ in range(n)), [])[:-1])
    if c == 6: return f"({I(r, d + 1)} {r.choice(['/', '%'])} ({I(r, d + 1)} * 0 + {r.randrange(1, 5)}))"
    if c == 7: return f"(0 - {I(r, d + 1)})"
    if c == 8:
        k = r.randrange(1, 4)
        s = " else ".join(f"if {B(r, d + 1)} {{ ({I(r, d + 1)}) + 0 }}" for _ in range(k))
        return f"({s} else {{ ({I(r, d + 1)}) + 0 }})"
    return f"{{ let v{d} = {I(r, d + 1)}; v{d} * 2 + {I(r, d + 1)} }}"
def B(r, d):
    c = r.randrange(8 if d < 4 else 2)
    if c == 0: return f"{I(r, d + 1)} {r.choice(['<', '<=', '>', '>=', '==', '!='])} {I(r, d + 1)}"
    if c == 1: return r.choice(["true", "false", "self.x == self.y"])
    if c in (2, 3):
        op = r.choice(["&&", "||", "==>", "&&", "||"])
        n = r.randrange(2, 5)
        parts = [B(r, d + 1) for _ in range(n)]
        return "(" + f" {op} ".join(parts) + ")" if r.random() < 0.6 else f" {op} ".join(f"({p})" for p in parts)
    if c == 4: return f"!({B(r, d + 1)})"
    if c == 5: return f"(all v in 0..=2 {{ {B(r, d + 1)} || v >= 0 }})"
    if c == 6:
        k = r.randrange(1, 3)
        s = " else ".join(f"if {B(r, d + 1)} {{ {B(r, d + 1)} }}" for _ in range(k))
        return f"({s} else {{ {B(r, d + 1)} }})"
    return f"({B(r, d + 1)} {r.choice(['&&', '||'])} {I(r, d + 1)} > 2)"
TPL = """struct State {{ x: 0..=3, y: 0..=3 }}
impl State {{
    action init() -> State {{ State {{ x: 0, y: 0 }} }}
    action inc_x(self) -> State {{ require self.x < 3; Self {{ ..self, x: self.x + 1 }} }}
    action inc_y(self) -> State {{ require self.y < 3; Self {{ ..self, y: self.y + 1 }} }}
    action next(self) -> State {{ any {{ self.inc_x(), self.inc_y() }} }}
    fn f(self) -> Int {{ {i} }}
    fn inv(self) -> Bool {{ {b} || self.f() != {k} }}
}}
model m {{ init = State::init; next = State::next; invariants = [State::inv]; deadlock = false; }}
"""
def run(b, f, *a):
    cmd = [b, "check", f, "--no-cache", *a]
    if "--ir" not in a:
        cmd = raw_command(cmd)
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    if "--json" in a:
        try:
            d = without_assessment(json.loads(p.stdout)); d.pop("seconds", None); return json.dumps(d, sort_keys=True)
        except ValueError:
            return f"rc={p.returncode} {p.stderr[-200:]}"
    return f"{p.returncode}\n{p.stdout}{p.stderr}"
os.makedirs(OUT, exist_ok=True)
diffs = vd = ok = 0
for seed in range(lo, hi):
    r = random.Random(seed * 104729 + 7)
    f = os.path.join(OUT, f"e_{seed}.spock")
    open(f, "w").write(TPL.format(i=I(r, 0), b=B(r, 0), k=r.randrange(-5, 20)))
    a, b = run(OLD, f, "--ir"), run(NEW, f, "--ir")
    va, vb = run(OLD, f, "--json"), run(NEW, f, "--json")
    if a != b or va != vb:
        diffs += a != b; vd += va != vb
        print(json.dumps({"seed": seed, "ir_same": a == b, "verdict_same": va == vb, "old": a[:160] if a[:1] != "0" else va[:160], "new": b[:160] if b[:1] != "0" else vb[:160]}), flush=True)
    else:
        os.remove(f); ok += a.startswith("0")
print(f"EXPRFUZZ {hi - lo} specs, {diffs} IR diffs, {vd} verdict diffs, {ok} accepted")
