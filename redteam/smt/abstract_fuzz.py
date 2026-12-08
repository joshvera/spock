#!/usr/bin/env python3
"""Abstract-type fuzzer for spock prove and spock check --symbolic.

Each seed is a random spec over `type Node;` (an optional `const A: Node`, fields from
Set<Node>, Bool, Set<(Node, Node)>, Map<Node, Bool>, Option<Node>; actions bind nodes with
`any v: Node` and pairs with `any v in self.r`; predicates include `.len()` compared with
0, 1 or 2, either way round), with a model `every` (abstract: every size)
and models size1..size4. spock check on the sizes 1..--max-size is the truth:
  PROVE        prove `every` says proved, check finds an invariant violated at some size.
  SYMBOLIC     check finds a violation in <= 4 states, and --symbolic on `every` at that depth
               says ok. Re-run through z3tap + crosscheck: "Z3-LIE" means z3 answered unsat to
               a query that is sat with Node finite (sizes 1..--max-size), i.e. a solver bug
               that spock's own cross-check should have caught, not an encoding bug.
  EPR-vs-SMT   prove says proved, prove --dump-smt (no EPR fast path, fresh solver) fails.
  PROVE-ERRONEOUS  prove says proved, and check stops some size with an evaluation error
                   (not integer overflow: prove's Int is unbounded by design, RFD0009).
  SOLVER-ERROR prove / --symbolic  a solver error, i.e. spock sent a malformed query (a free
               constant, an unknown function): an encoder bug.
Finds are appended to OUT/FOUND.log and their specs kept as OUT/f_<seed>.spock.

usage: abstract_fuzz.py FROM TO [--jobs N] [--max-size 4] [--spock BIN] [--out DIR]
"""
import argparse
import concurrent.futures as cf
import glob
import json
import os
import random
import shutil
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, ".."))
sys.path.insert(0, HERE)
from common import add_common_args, check_only_error, isolate_cache, no_triage, out_dir  # noqa: E402
from common import run as run_group  # noqa: E402
import crosscheck  # noqa: E402

S = None
OUT = None


class Gen:
    def __init__(self, rnd: random.Random):
        self.r = rnd
        self.fields = {"s": "Set<Node>", "b": "Bool"}
        if rnd.random() < 0.6:
            self.fields["r"] = "Set<(Node, Node)>"
        if rnd.random() < 0.5:
            self.fields["m"] = "Map<Node, Bool>"
        if rnd.random() < 0.4:
            self.fields["o"] = "Option<Node>"
        if rnd.random() < 0.3:
            self.fields["t"] = "Set<Node>"
        self.has_a = rnd.random() < 0.5
        self.fresh = 0

    def var(self):
        self.fresh += 1
        return f"v{self.fresh}"

    # ---- expressions -------------------------------------------------------------
    def node(self, env):
        opts = list(env)
        if self.has_a:
            opts.append("A")
        if not opts:
            return None
        return self.r.choice(opts)

    def sets(self):
        return [f"self.{f}" for f, t in self.fields.items() if t == "Set<Node>"]

    def set_expr(self, env, d):
        r = self.r
        base = self.sets()
        if d <= 0 or r.random() < 0.35:
            c = r.random()
            if c < 0.7:
                return r.choice(base)
            if c < 0.8:
                b = r.choice(base)
                return f"({b} - {b})"
            n = self.node(env)
            return "{" + n + "}" if n else r.choice(base)
        c = r.randrange(9)
        if c == 0:
            return f"({self.set_expr(env, d - 1)} | {self.set_expr(env, d - 1)})"
        if c == 1:
            return f"({self.set_expr(env, d - 1)} & {self.set_expr(env, d - 1)})"
        if c == 2:
            return f"({self.set_expr(env, d - 1)} - {self.set_expr(env, d - 1)})"
        if c == 3:
            return "{ n for n: Node }"
        if c == 4:
            v = self.var()
            return f"{{ {v} for {v}: Node if {self.bool_expr(env + [v], d - 1)} }}"
        if c == 5:
            v = self.var()
            s = self.set_expr(env, d - 1)
            return f"{{ {v} for {v} in {s} if {self.bool_expr(env + [v], d - 1)} }}"
        if c == 6 and "r" in self.fields:
            p = self.var()
            k = r.choice(["0", "1"])
            return f"{{ {p}.{k} for {p} in self.r }}"
        if c == 7 and "m" in self.fields:
            v = self.var()
            return f"{{ {v} for {v}: Node if self.m[{v}] }}"
        if c == 8 and "r" in self.fields:
            p = self.var()
            k = r.choice(["0", "1"])
            n = self.node(env)
            if n:
                o = "1" if k == "0" else "0"
                return f"{{ {p}.{k} for {p} in self.r if {p}.{o} == {n} }}"
        return r.choice(base)

    def bool_expr(self, env, d):
        r = self.r
        if d <= 0 or r.random() < 0.2:
            return self.atom_bool(env)
        c = r.randrange(14)
        if c == 0:
            return f"!({self.bool_expr(env, d - 1)})"
        if c == 1:
            return f"({self.bool_expr(env, d - 1)} && {self.bool_expr(env, d - 1)})"
        if c == 2:
            return f"({self.bool_expr(env, d - 1)} || {self.bool_expr(env, d - 1)})"
        if c == 3:
            return f"({self.bool_expr(env, d - 1)} ==> {self.bool_expr(env, d - 1)})"
        if c in (4, 5):
            v = self.var()
            q = "all" if c == 4 else "exists"
            return f"{q} {v}: Node {{ {self.bool_expr(env + [v], d - 1)} }}"
        if c in (6, 7):
            v = self.var()
            q = "all" if c == 6 else "exists"
            return f"{q} {v} in {self.set_expr(env, d - 1)} {{ {self.bool_expr(env + [v], d - 1)} }}"
        if c == 8:
            return f"({self.set_expr(env, d - 1)} == {self.set_expr(env, d - 1)})"
        if c == 9:
            return f"({self.set_expr(env, d - 1)} != {self.set_expr(env, d - 1)})"
        if c == 10:
            return f"({self.set_expr(env, d - 1)} <= {self.set_expr(env, d - 1)})"
        if c == 11:
            n = self.node(env)
            if n:
                return f"({n} in {self.set_expr(env, d - 1)})"
        if c == 12 and "r" in self.fields:
            p = self.var()
            q = r.choice(["all", "exists"])
            return f"{q} {p} in self.r {{ {self.pair_pred(env, p, d - 1)} }}"
        if c == 13:
            # The cardinality comparisons SMT encodes exactly on unbounded sets (72c9b2a).
            s = self.set_expr(env, d - 1)
            op, k = r.choice([("<=", 1), ("<", 2), (">=", 2), (">", 1), ("==", 1), ("!=", 1),
                              ("==", 0), (">=", 1)])
            if r.random() < 0.3:
                flip = {"<=": ">=", "<": ">", ">=": "<=", ">": "<", "==": "==", "!=": "!="}
                return f"({k} {flip[op]} {s}.len())"
            return f"({s}.len() {op} {k})"
        return self.atom_bool(env)

    def pair_pred(self, env, p, d):
        r = self.r
        c = r.randrange(4)
        if c == 0:
            return f"{p}.0 != {p}.1"
        if c == 1:
            return f"!(({p}.1, {p}.0) in self.r)"
        if c == 2:
            return f"{p}.0 in {self.set_expr(env, d)}"
        return f"{p}.1 in {self.set_expr(env, d)}"

    def atom_bool(self, env):
        r = self.r
        opts = ["self.b", "true"]
        n = self.node(env)
        if n:
            opts += [f"{n} in {r.choice(self.sets())}"]
            m = self.node(env)
            opts += [f"{n} == {m}", f"{n} != {m}"]
            if "m" in self.fields:
                opts.append(f"self.m[{n}]")
            if "r" in self.fields:
                opts.append(f"({n}, {m}) in self.r")
            if "o" in self.fields:
                opts += [f"self.o == Some({n})"]
        if "o" in self.fields:
            opts.append("self.o == None")
        opts.append(f"{r.choice(self.sets())}.is_empty()" if False else "self.b")
        return r.choice(opts)

    # ---- actions -----------------------------------------------------------------
    def update(self, env):
        r = self.r
        n = self.node(env)
        choices = list(self.fields)
        if n is None:
            choices = [f for f in choices if self.fields[f] in ("Set<Node>", "Bool")]
            n = "NONODE"
        f = r.choice(choices)
        t = self.fields[f]
        if t == "Set<Node>":
            c = r.randrange(5)
            if n == "NONODE":
                c = r.choice([2, 3])
            if c == 0:
                return f"{f}: self.{f} | {{{n}}}"
            if c == 1:
                return f"{f}: self.{f} - {{{n}}}"
            if c == 2:
                return f"{f}: self.{f} - self.{f}"
            if c == 3:
                return f"{f}: {self.set_expr(env, 2)}"
            return f"{f}: {{{n}}}"
        if t == "Bool":
            return f"b: {r.choice(['!self.b', 'true', 'false', self.bool_expr(env, 1)])}"
        if t == "Set<(Node, Node)>":
            m = self.node(env) or n
            c = r.randrange(4)
            if c == 0:
                return f"r: self.r | {{({n}, {m})}}"
            if c == 1:
                return f"r: self.r - {{({n}, {m})}}"
            if c == 2:
                return "r: {}"
            return f"r: {{ p for p in self.r if p.0 != {n} }}"
        if t == "Map<Node, Bool>":
            return f"m: self.m.update({n}, {r.choice(['true', 'false', self.bool_expr(env, 1)])})"
        if t == "Option<Node>":
            return f"o: {r.choice(['None', f'Some({n})'])}"
        raise ValueError(t)

    def action(self, name):
        r = self.r
        env = []
        params = r.randrange(0, 3)
        head = ""
        tail = ""
        for _ in range(params):
            v = self.var()
            env.append(v)
            head += f"any {v}: Node {{ "
            tail += " }"
        if "r" in self.fields and r.random() < 0.35:
            v = self.var()  # a tuple-valued witness: two nodes the cross-check bound must count
            env += [f"{v}.0", f"{v}.1"]
            head += f"any {v} in self.r {{ "
            tail += " }"
        g = ""
        if r.random() < 0.8:
            g = f"require {self.bool_expr(env, 2)}; "
        ups = {}
        for _ in range(r.randrange(1, 3)):
            u = self.update(env)
            ups[u.split(":")[0]] = u
        body = f"Self {{ ..self, {', '.join(ups.values())} }}"
        return f"    action {name}(self) -> State {{ {head}{g}{body}{tail} }}"

    def init(self):
        r = self.r
        env = []
        head = ""
        tail = ""
        for _ in range(r.randrange(0, 2)):
            v = self.var()
            env.append(v)
            head += f"any {v}: Node {{ "
            tail += " }"
        vals = []
        for f, t in self.fields.items():
            n = self.node(env)
            if t == "Set<Node>":
                opts = ["{}", "{ n for n: Node }"] + ([f"{{{n}}}"] if n else [])
                vals.append(f"{f}: {r.choice(opts)}")
            elif t == "Bool":
                vals.append(f"b: {r.choice(['true', 'false'])}")
            elif t == "Set<(Node, Node)>":
                opts = ["{}", "{ (a, b) for a: Node, b: Node }",
                        "{ (a, b) for a: Node, b: Node if a != b }"] + ([f"{{({n}, {n})}}"] if n else [])
                vals.append(f"r: {r.choice(opts)}")
            elif t == "Map<Node, Bool>":
                vals.append(f"m: {{ n -> {r.choice(['true', 'false'])} for n: Node }}")
            elif t == "Option<Node>":
                opts = ["None"] + ([f"Some({n})"] if n else [])
                vals.append(f"o: {r.choice(opts)}")
        g = ""
        if len(env) >= 1 and r.random() < 0.3:
            a = self.node(env); b = self.node(env)
            g = f"require {a} {r.choice(['==', '!='])} {b}; "
        return f"    action init() -> State {{ {head}{g}State {{ {', '.join(vals)} }}{tail} }}"

    def spec(self):
        r = self.r
        n_actions = r.randrange(1, 4)
        acts = [self.action(f"a{i}") for i in range(n_actions)]
        invs = [f"    fn inv{i}(self) -> Bool {{ {self.bool_expr([], 3)} }}" for i in range(r.randrange(1, 3))]
        fields = ", ".join(f"{f}: {t}" for f, t in self.fields.items())
        nxt = "any { " + ", ".join(f"self.a{i}()" for i in range(n_actions)) + " }"
        inv_list = ", ".join(f"State::inv{i}" for i in range(len(invs)))
        lines = ["type Node;"]
        if self.has_a:
            lines.append("const A: Node;")
        lines.append(f"struct State {{ {fields} }}")
        lines.append("impl State {")
        lines.append(self.init())
        lines += acts
        lines.append(f"    action next(self) -> State {{ {nxt} }}")
        lines += invs
        lines.append("}")
        common = f"init = State::init; next = State::next; deadlock = false; invariants = [{inv_list}];"
        lines.append(f"model every {{ {common} }}")
        for k in range(1, 5):
            atoms = ", ".join(f"n{i}" for i in range(1, k + 1))
            a = "const A = n1; " if self.has_a else ""
            lines.append(f"model size{k} {{ type Node = {{{atoms}}}; {a}{common} }}")
        return "\n".join(lines) + "\n"


MAX_SIZE = 4


def run(args, timeout):
    code, out, err = run_group(args, timeout)
    return code, out + err


def check_json(path, model):
    try:
        _, out, _ = run_group([S, "check", path, "--model", model, "--no-cache", "--workers", "1",
                               "--max-distinct", "200000", "--json"], 60)
        d = json.loads(out)
        o = d["outcome"]
        return o["kind"], len(d.get("trace", [])), o.get("name", o.get("message", ""))
    except Exception as e:  # noqa: BLE001
        return "crash", 0, str(e)[:100]


def z3_lies(cmd):
    """Re-runs cmd with z3tap on PATH; returns how many of its queries z3 lied about."""
    tap = tempfile.mkdtemp(prefix="z3tap-")
    env = dict(os.environ, PATH=os.path.join(HERE, "bin") + os.pathsep + os.environ["PATH"],
               Z3TAP_DIR=tap)
    run_group(cmd, 300, env)
    lies = 0
    for log in glob.glob(f"{tap}/*.smt2"):
        for q in crosscheck.queries(log):
            if "(check-sat)" not in q:
                continue
            sorts = crosscheck.SORT.findall(q)
            if sorts and crosscheck.answer(q, 20) == "unsat" and any(
                    crosscheck.answer(crosscheck.finite(q, sorts, k), 20) == "sat"
                    for k in range(1, MAX_SIZE + 1)):
                lies += 1
    shutil.rmtree(tap, ignore_errors=True)
    return lies


def one(seed):
    stats = {}
    g = Gen(random.Random(seed))
    src = g.spec()
    path = f"{OUT}/f_{seed}.spock"
    with open(path, "w") as f:
        f.write(src)
    code, out = run([S, "prove", path, "--model", "every", "--timeout", "2", "--workers", "1"] + no_triage(S), 60)
    stats[f"prove{code}"] = 1
    found = []
    if "solver error" in out:
        # A malformed query (a free constant, an unknown function) is an encoder bug.
        found.append(("SOLVER-ERROR prove", out.split("solver error", 1)[1][:120]))
    checks = {k: check_json(path, f"size{k}") for k in range(1, MAX_SIZE + 1)}
    viol = {k: v for k, v in checks.items() if v[0] == "invariant"}
    if code == 0 and viol:
        found.append(("PROVE", viol))
    errs = {k: v for k, v in checks.items() if v[0] == "error" and not check_only_error(v[2])}
    if code == 0 and errs:
        found.append(("PROVE-ERRONEOUS", errs))
    short = {k: v for k, v in viol.items() if v[1] <= 4}
    if short:
        depth = min(v[1] for v in short.values()) - 1
        cmd = [S, "check", path, "--model", "every", "--symbolic", "--depth", str(depth), "--timeout", "5"]
        sc, so = run(cmd, 90)
        stats[f"sym{sc}"] = 1
        if "solver error" in so:
            found.append(("SOLVER-ERROR --symbolic", so.split("solver error", 1)[1][:120]))
        if sc == 0:
            lies = z3_lies(cmd)
            found.append(("SYMBOLIC" + (f" Z3-LIE x{lies}" if lies else ""), short))
    if code == 0:
        dc, do = run([S, "prove", path, "--model", "every", "--timeout", "5", "--workers", "1",
                      "--dump-smt"] + no_triage(S), 90)
        if dc == 12:
            found.append(("EPR-vs-SMT", dc))
    if not found:
        os.remove(path)
    return seed, found, stats


def main():
    global S, OUT
    ap = argparse.ArgumentParser()
    ap.add_argument("lo", type=int)
    ap.add_argument("hi", type=int)
    ap.add_argument("--jobs", type=int, default=1)
    ap.add_argument("--max-size", type=int, default=4, choices=range(1, 5),
                    help="judge with check at sizes 1..N (the spec has size1..size4)")
    add_common_args(ap, "abstract_fuzz")
    a = ap.parse_args()
    global MAX_SIZE
    MAX_SIZE = a.max_size
    isolate_cache()
    S, OUT = a.spock, out_dir("abstract_fuzz", a.out)
    total = {}
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for seed, found, stats in pool.map(one, range(a.lo, a.hi)):
            for k, v in stats.items():
                total[k] = total.get(k, 0) + v
            if found:
                with open(f"{OUT}/FOUND.log", "a") as f:
                    f.write(json.dumps({"seed": seed, "found": found}, default=str) + "\n")
                print("FOUND", seed, found, flush=True)
    print("stats", total, flush=True)


if __name__ == "__main__":
    main()
