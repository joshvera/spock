#!/usr/bin/env python3
"""Chain fuzzer: actions and invariants made of long chains of `let`s, `require`s and `else
if`s, inside `any` loops and quantifiers, with expressions that can fail (division by zero)
behind guards, against a reference evaluator in Python that shares no code with spock.

The compiler takes a block's lets, an if's else-ifs and an action's requires in a loop since
071d47d, and its hoisting of loop invariants rebuilds those chains from their end: a hoisted
let, require or condition that moves above its guard, or out of a loop that runs zero times,
gives an error the spec doesn't have (Hoist::can_fail), and one that moves into the wrong link
gives other states. Each spec is checked with --workers 1 by NEW, and with --old and --vm also
by OLD and by NEW under SPOCK_VM=1, whose JSON must equal NEW's but for `seconds`.

The oracle: the reachable states (three fields of 0..=3) by BFS, each state's invariant and
successors, and the first level an invariant fails or an evaluation errors. spock must say ok
with exactly as many distinct states, or the same kind of finding; where an invariant fails
and an evaluation errors in the same level, either is accepted (search order).

Semantics the oracle follows (checked against spock): lets are eager, `if` is lazy, `||`,
`&&`, `all` and `any` stop at their first deciding operand in ascending order, `/` and `%`
truncate and fail on 0, `require` false drops the branch, and an error in any branch of a
step is the state's error.

usage: chain_fuzz.py FROM TO [--spock NEW] [--old OLD] [--vm] [--jobs 4] [--chain 12]
                     [--out DIR] [--keep]"""
import argparse, concurrent.futures as cf, json, os, random, subprocess, sys, tempfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import raw_command

FIELDS = ("a", "b", "c")


class EvalError(Exception):
    pass


def tdiv(a, b):
    if b == 0:
        raise EvalError("division by zero")
    q = abs(a) // abs(b)
    return q if (a >= 0) == (b >= 0) else -q


def tmod(a, b):
    return a - b * tdiv(a, b)


# ---- the generator: each node is (spock text, python closure) ----

class Gen:
    def __init__(self, rng, chain):
        self.rng, self.chain, self.n = rng, chain, 0

    def fresh(self, p):
        self.n += 1
        return f"{p}{self.n}"

    def int_(self, d, env):
        r = self.rng
        k = r.random()
        if d <= 0 or k < 0.25:
            c = r.random()
            if c < 0.35 or not env:
                n = r.randint(0, 5)
                return str(n), (lambda e, n=n: n)
            if c < 0.7:
                f = r.choice(FIELDS)
                return f"self.{f}", (lambda e, f=f: e["self"][f])
            v = r.choice(env)
            return v, (lambda e, v=v: e[v])
        if k < 0.55:
            op = r.choice(["/", "%"]) if r.random() < 0.2 else r.choice(["+", "-", "*"])
            (sa, fa), (sb, fb) = self.int_(d - 1, env), self.int_(d - 1, env)
            fn = {"+": lambda x, y: x + y, "-": lambda x, y: x - y, "*": lambda x, y: x * y,
                  "/": tdiv, "%": tmod}[op]
            return f"({sa} {op} {sb})", (lambda e, fa=fa, fb=fb, fn=fn: fn(fa(e), fb(e)))
        if k < 0.78:
            return self.if_chain(d, env, self.int_)
        return self.let_block(d, env, self.int_)

    def bool_(self, d, env):
        r = self.rng
        k = r.random()
        if d <= 0 or k < 0.35:
            op = r.choice(["<", "<=", "==", "!="])
            (sa, fa), (sb, fb) = self.int_(max(d - 1, 0), env), self.int_(max(d - 1, 0), env)
            fn = {"<": lambda x, y: x < y, "<=": lambda x, y: x <= y, "==": lambda x, y: x == y,
                  "!=": lambda x, y: x != y}[op]
            return f"{sa} {op} {sb}", (lambda e, fa=fa, fb=fb, fn=fn: fn(fa(e), fb(e)))
        if k < 0.55:
            # A chain of && or || (short-circuit, left to right).
            op = r.choice(["&&", "||"])
            parts = [self.bool_(d - 1, env) for _ in range(r.randint(2, 4))]
            s = f" {op} ".join(f"({p[0]})" for p in parts)
            fs = [p[1] for p in parts]
            if op == "&&":
                return s, (lambda e, fs=fs: all(f(e) for f in fs))
            return s, (lambda e, fs=fs: any(f(e) for f in fs))
        if k < 0.62:
            sa, fa = self.bool_(d - 1, env)
            return f"!({sa})", (lambda e, fa=fa: not fa(e))
        if k < 0.75:
            q = r.choice(["all", "exists"])
            v = self.fresh("q")
            (sl, fl), (sh, fh) = self.int_(1, env), self.int_(1, env)
            sb, fb = self.bool_(d - 1, env + [v])

            def quant(e, fl=fl, fh=fh, fb=fb, v=v, q=q):
                lo, hi = fl(e), fh(e)
                for x in range(lo, hi + 1):
                    b = fb({**e, v: x})
                    if q == "all" and not b:
                        return False
                    if q == "exists" and b:
                        return True
                return q == "all"
            return f"{q} {v} in {sl}..={sh} {{ {sb} }}", quant
        if k < 0.88:
            return self.if_chain(d, env, self.bool_)
        return self.let_block(d, env, self.bool_)

    def if_chain(self, d, env, leaf):
        """if c0 { e0 } else if c1 { e1 } ... else { en }: lazy, first true condition wins."""
        n = self.rng.randint(1, self.chain)
        conds = [self.bool_(max(d - 2, 0), env) for _ in range(n)]
        arms = [leaf(d - 1, env) for _ in range(n + 1)]
        s = " else ".join(f"if {c[0]} {{ {a[0]} }}" for c, a in zip(conds, arms)) + f" else {{ {arms[-1][0]} }}"
        cs, fs = [c[1] for c in conds], [a[1] for a in arms]

        def ev(e, cs=cs, fs=fs):
            for c, f in zip(cs, fs):
                if c(e):
                    return f(e)
            return fs[-1](e)
        return f"({s})", ev

    def let_block(self, d, env, leaf):
        n = self.rng.randint(1, self.chain)
        names, lets, env2 = [], [], list(env)
        for _ in range(n):
            v = self.fresh("l")
            s, f = self.int_(max(d - 2, 0), env2)
            lets.append((v, s, f))
            env2.append(v)
        sb, fb = leaf(d - 1, env2)
        text = "{ " + " ".join(f"let {v} = {s};" for v, s, _ in lets) + f" {sb} }}"

        def ev(e, lets=lets, fb=fb):
            e = dict(e)
            for v, _, f in lets:
                e[v] = f(e)  # eager: evaluated even if unused
            return fb(e)
        return text, ev

    # ---- steps: return (text, closure(env) -> list of states) ----

    def step(self, d, env):
        r = self.rng
        k = r.random()
        if d <= 0 or k < 0.15:
            return self.term(env)
        if k < 0.42:
            # A chain of lets and requires, interleaved, then a step.
            n = r.randint(1, self.chain)
            items, env2 = [], list(env)
            for _ in range(n):
                if r.random() < 0.5:
                    v = self.fresh("s")
                    s, f = self.int_(2, env2)
                    items.append(("let", v, s, f))
                    env2.append(v)
                else:
                    s, f = self.bool_(2, env2)
                    items.append(("req", None, s, f))
            ss, fs = self.step(d - 1, env2)
            text = " ".join(f"let {v} = {s};" if kind == "let" else f"require {s};" for kind, v, s, _ in items) + " " + ss

            def ev(e, items=items, fs=fs):
                e = dict(e)
                for kind, v, _, f in items:
                    if kind == "let":
                        e[v] = f(e)
                    elif not f(e):
                        return
                yield from fs(e)
            return text, ev
        if k < 0.62:
            n = r.randint(1, self.chain)
            conds = [self.bool_(2, env) for _ in range(n)]
            arms = [self.step(d - 1, env) for _ in range(n + 1)]
            s = " else ".join(f"if {c[0]} {{ {a[0]} }}" for c, a in zip(conds, arms)) + f" else {{ {arms[-1][0]} }}"
            cs, fs = [c[1] for c in conds], [a[1] for a in arms]

            def ev(e, cs=cs, fs=fs):
                for c, f in zip(cs, fs):
                    if c(e):
                        yield from f(e)
                        return
                yield from fs[-1](e)
            return s, ev
        if k < 0.85:
            v = self.fresh("v")
            # Bounds that may be empty: a loop that runs zero times must not fail.
            (sl, fl), (sh, fh) = self.int_(1, env), self.int_(1, env)
            sb, fb = self.step(d - 1, env + [v])

            def ev(e, fl=fl, fh=fh, fb=fb, v=v):
                lo, hi = fl(e), fh(e)
                if hi - lo > 50:
                    raise EvalError("wide")  # the oracle skips the spec
                for x in range(lo, hi + 1):
                    yield from fb({**e, v: x})
            return f"any {v} in {sl}..={sh} {{ {sb} }}", ev
        # any { s1, s2 }
        (s1, f1), (s2, f2) = self.step(d - 1, env), self.step(d - 1, env)
        def both(e, f1=f1, f2=f2):
            yield from f1(e)
            yield from f2(e)
        return f"any {{ {{ {s1} }}, {{ {s2} }} }}", both

    def term(self, env):
        picks = [f for f in FIELDS if self.rng.random() < 0.6] or [self.rng.choice(FIELDS)]
        ups = [(f,) + self.int_(2, env) for f in picks]
        text = "Self { ..self, " + ", ".join(f"{f}: ((({s}) % 4) + 4) % 4" for f, s, _ in ups) + " }"

        def ev(e, ups=ups):
            st = dict(e["self"])
            new = {f: tmod(tmod(fn(e), 4) + 4, 4) for f, _, fn in ups}
            st.update(new)
            yield tuple(st[f] for f in FIELDS)
        return text, ev


def spec(seed, chain):
    rng = random.Random(seed)
    g = Gen(rng, chain)
    st, fst = g.step(3, [])
    inv, finv = g.bool_(3, [])
    if rng.random() < 0.7:
        # Mostly an invariant that holds for a while: inv's chains still run first, for errors.
        k = rng.randint(2, 7)
        inv, finv = f"({inv}) || (self.a + self.b + self.c < {k})", (lambda e, f=finv, k=k: f(e) or sum(e["self"].values()) < k)
    text = f"""struct State {{ a: 0..=3, b: 0..=3, c: 0..=3 }}
impl State {{
    action init() -> State {{ State {{ a: 0, b: 0, c: 0 }} }}
    action step(self) -> State {{ {st} }}
    fn inv(self) -> Bool {{ {inv} }}
}}
model m {{ init = State::init; next = State::step; invariants = [State::inv]; deadlock = false; }}
"""
    return text, fst, finv


def expand(fst, state):
    """The successors a state's step yields, in spock's order, up to its first error."""
    out = []
    try:
        for t in fst({"self": dict(zip(FIELDS, state))}):
            out.append(t)
    except EvalError as x:
        if str(x) == "wide":
            raise
        return out, True
    return out, False


def oracle(fst, finv):
    """('ok', distinct) | ('find', {(kind, trace length)}): BFS from the initial state. spock checks a
    state's invariants when a step makes it, so the first finding is in the first level where
    a new state fails its invariant (or errors in it) or a state's step errors; which of those
    comes first depends on the order of the states, so any of them is accepted. A state's step
    yields its successors in order, and stops at its first error: the states it made before
    the error are made in spock too."""
    def inv(state):
        try:
            return "ok" if finv({"self": dict(zip(FIELDS, state))}) else "invariant"
        except EvalError:
            return "error"
    init = (0, 0, 0)
    try:
        first = inv(init)
        if first != "ok":
            return ("find", {(first, 1)})
        seen, level, frontier = {init}, 0, [init]
        while frontier and level < 200:
            # The counterexample: for a step's error, the states to the one stepping (level + 1);
            # for a new state's invariant, the states to it (level + 2).
            kinds, nxt = set(), []
            for s in frontier:
                succ, failed = expand(fst, s)
                if failed:
                    kinds.add(("error", level + 1))
                for t in succ:
                    if t not in seen:
                        seen.add(t)
                        nxt.append(t)
                        k = inv(t)
                        if k != "ok":
                            kinds.add((k, level + 2))
            if kinds:
                return ("find", kinds)
            frontier, level = nxt, level + 1
        return ("ok", len(seen))
    except RecursionError:
        return ("skip",)
    except EvalError:  # a loop the oracle won't run ("wide")
        return ("skip",)


def run(binary, path, vm=False):
    env = dict(os.environ)
    if vm:
        env["SPOCK_VM"] = "1"
    try:
        p = subprocess.run(raw_command([binary, "check", path, "--json", "--no-cache", "--workers", "1"]),
                           capture_output=True, text=True, timeout=60, env=env)
    except subprocess.TimeoutExpired:
        return None, "timeout"
    try:
        d = json.loads(p.stdout)
    except ValueError:
        return None, f"rc={p.returncode} {p.stderr.strip()[-300:]}"
    d.pop("seconds", None)
    return d, None


def one(seed):
    text, fst, finv = spec(seed, ARGS.chain)
    want = oracle(fst, finv)
    if want[0] == "skip":
        return seed, "skip", ""
    fd, path = tempfile.mkstemp(suffix=".spock", dir=WORK)
    with os.fdopen(fd, "w") as f:
        f.write(text)
    got, bad = run(ARGS.spock, path)
    problems = []
    if bad:
        problems.append(f"NEW {bad}")
    else:
        kind = got["outcome"]["kind"]
        if want[0] == "ok":
            if kind != "ok" or got["distinct"] != want[1]:
                problems.append(f"oracle ok {want[1]} states, spock {kind} {got['distinct']} ({got['outcome']})")
        else:
            # The counterexample's length: the states to the one whose step errs, or to the one
            # that fails (`depth` is how deep the search had got, which depends on the order).
            exp, n = want[1], len(got.get("trace") or [])
            if (kind, n) not in exp:
                problems.append(f"oracle {sorted(exp)}, spock {kind} with {n} states: {got['outcome']}")
        same = json.dumps(got, sort_keys=True)
        for label, binary, vm in (("OLD", ARGS.old, False), ("VM", ARGS.spock, True)):
            if (label == "OLD" and not ARGS.old) or (label == "VM" and not ARGS.vm):
                continue
            other, obad = run(binary, path, vm)
            o = obad or json.dumps(other, sort_keys=True)
            if o != same:
                problems.append(f"{label} differs: {o[:300]} vs NEW {same[:300]}")
    if problems:
        keep = os.path.join(OUT, f"seed_{seed}.spock")
        with open(keep, "w") as f:
            f.write(text)
        os.unlink(path)
        return seed, "FINDING", "; ".join(problems)
    if not ARGS.keep:
        os.unlink(path)
    return seed, (want[0] if want[0] == "ok" else got["outcome"]["kind"]), ""


def main():
    global ARGS, OUT, WORK
    ap = argparse.ArgumentParser()
    ap.add_argument("lo", type=int)
    ap.add_argument("hi", type=int)
    ap.add_argument("--spock", default=os.environ.get("SPOCK", "spock"))
    ap.add_argument("--old")
    ap.add_argument("--vm", action="store_true")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--chain", type=int, default=12)
    ap.add_argument("--out")
    ap.add_argument("--keep", action="store_true")
    ARGS = ap.parse_args()
    OUT = ARGS.out or tempfile.mkdtemp(prefix="chain_fuzz_")
    os.makedirs(OUT, exist_ok=True)
    WORK = os.path.join(OUT, "work")
    os.makedirs(WORK, exist_ok=True)
    os.environ.setdefault("SPOCK_CACHE_DIR", os.path.join(OUT, "cache"))
    sys.setrecursionlimit(20000)
    tally, findings = {}, 0
    with cf.ThreadPoolExecutor(ARGS.jobs) as ex:
        for seed, kind, msg in ex.map(one, range(ARGS.lo, ARGS.hi)):
            tally[kind] = tally.get(kind, 0) + 1
            if kind == "FINDING":
                findings += 1
                print(f"FINDING seed {seed}: {msg}", flush=True)
    print(f"CHAIN_FUZZ {ARGS.hi - ARGS.lo} seeds, {findings} finding(s), {dict(sorted(tally.items()))}, out {OUT}")
    sys.exit(1 if findings else 0)


if __name__ == "__main__":
    main()
