#!/usr/bin/env python3
"""Liveness against an independent oracle: small random models (2-3 fields, up to 64 states,
2-4 actions, some with a parameter, some nondeterministic, some initial states) with one
temporal property, `eventually(p)`, `always(eventually(p))`, `eventually(always(p))` or
`leads_to(p, q)`, under random weakly_fair and strongly_fair actions: an action, each value of
its parameter (`all v in .. { weakly_fair(fn(s: State) { s.a(v) }) }`), one value, or any of them.
A Python model checker that shares no code with spock decides each (RFD0006's semantics: every
state stutters, a step to the same state is a stutter, enabled means a successor that changes
the state, weak fairness is met in a component by a node where the action isn't enabled or a
step of it inside, strong fairness by a step of it inside or no node where it's enabled, else
the component is searched again without the nodes where it's enabled, as Emerson and Lei).
spock must give the same verdict and distinct count, and its lasso must be a behavior of the
model that violates the property and meets every fairness: each step a step of its action and
arguments, the loop back a step or a stutter, the property's negation on the lasso, and each
fairness on its loop.

--baseline OLD and --vm also run the model with another spock and with SPOCK_VM=1, --workers N
with N workers, and --kept 0,1,7 with SPOCK_LIVE_KEPT_EDGES at each value (the product's
successors kept, walked again always, or let go partway): their JSON must equal the first run's
but for `seconds`.

usage: live_oracle.py FROM TO [--spock BIN] [--baseline BIN] [--vm] [--workers 4] [--kept 0,1,7]
                      [--big] [--jobs 4] [--out DIR]"""
import argparse, concurrent.futures as cf, itertools, json, os, random, subprocess, sys, tempfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import raw_command

KINDS = ("eventually", "always_eventually", "eventually_always", "leads_to")


class Model:
    """A random model: its spock text and, for the oracle, Python closures. An action may take a
    parameter `v`, and may choose `w` inside; its sub-actions, the labels of its steps, are
    (action, v) for each value of v, or (action, None)."""

    def __init__(self, seed, big=False):
        r = self.r = random.Random(seed)
        if big:
            # Up to 625 states and 6 actions: products of thousands of nodes, for the ways a
            # product keeps its successors or walks them again.
            self.fields = ["a", "b", "c", "d"][: r.choice([3, 3, 4])]
            self.k = r.choice([2, 3, 4]) if len(self.fields) == 3 else r.choice([2, 3, 4])
        else:
            self.fields = ["a", "b", "c"][: r.choice([2, 2, 3])]
            self.k = r.choice([1, 2, 2, 3]) if len(self.fields) == 2 else r.choice([1, 1, 2])
        self.m = self.k + 1
        n_init = r.choice([1, 1, 2])
        self.inits = sorted({tuple(r.randint(0, self.k) for _ in self.fields) for _ in range(n_init)})
        self.actions = [self.action(i) for i in range(r.randint(2, 6 if big else 4))]
        self.p = self.pred()
        self.q = self.pred()
        self.kind = r.choice(KINDS)
        # Each fairness: (its text, its kind, the units it makes: sets of sub-actions).
        self.fair = []
        for i, act in enumerate(self.actions):
            x = r.random()
            if x >= 0.6:
                continue
            kind = "weakly_fair" if x < 0.4 else "strongly_fair"
            P = act["param"]
            if P is None:
                self.fair.append((f"{kind}(State::i{i})", kind, [frozenset({(i, None)})]))
                continue
            form = r.choice(["each", "one", "any"])
            if form == "each":
                self.fair.append((f"all v in 0..={P} {{ {kind}(fn(s: State) {{ s.i{i}(v) }}) }}", kind,
                                  [frozenset({(i, v)}) for v in range(P + 1)]))
            elif form == "one":
                c = r.randint(0, P)
                self.fair.append((f"{kind}(fn(s: State) {{ s.i{i}({c}) }})", kind, [frozenset({(i, c)})]))
            else:
                self.fair.append((f"{kind}(fn(s: State) {{ any v in 0..={P} {{ s.i{i}(v) }} }})", kind,
                                  [frozenset((i, v) for v in range(P + 1))]))
        self.units = [(kind, u) for _, kind, us in self.fair for u in us]

    def atom(self, param=False):
        """A comparison of fields, constants and, in an action with a parameter, `v`."""
        r, f = self.r, self.fields
        op = r.choice(["==", "!=", "<", "<="])
        if param and r.random() < 0.35:
            if r.random() < 0.5:
                c = r.randint(0, 2)
                return f"v {op} {c}", (lambda s, e, op=op, c=c: CMP[op](e["v"], c))
            y = f.index(r.choice(f))
            return f"v {op} self.{f[y]}", (lambda s, e, op=op, y=y: CMP[op](e["v"], s[y]))
        x = r.choice(f)
        if r.random() < 0.6:
            c = r.randint(0, self.k)
            return f"self.{x} {op} {c}", (lambda s, e, i=f.index(x), op=op, c=c: CMP[op](s[i], c))
        y = r.choice(f)
        return f"self.{x} {op} self.{y}", (lambda s, e, i=f.index(x), j=f.index(y), op=op: CMP[op](s[i], s[j]))

    def pred(self):
        r = self.r
        parts = [self.atom() for _ in range(r.randint(1, 2))]
        if len(parts) == 1:
            text, f = parts[0]
            return text, (lambda s, f=f: f(s, {}))
        op = r.choice(["&&", "||"])
        (sa, fa), (sb, fb) = parts
        if op == "&&":
            return f"({sa}) && ({sb})", (lambda s, fa=fa, fb=fb: fa(s, {}) and fb(s, {}))
        return f"({sa}) || ({sb})", (lambda s, fa=fa, fb=fb: fa(s, {}) or fb(s, {}))

    def value(self, nondet, param):
        """An update's value in 0..=k: a constant, a field, or a sum mod k + 1, plus the
        parameter `v` and the choice `w` where there are."""
        r, f, m = self.r, self.fields, self.m
        extra = (" + w" if nondet else "") + (" + v" if param and r.random() < 0.5 else "")
        add = lambda e: (e.get("w", 0) if nondet else 0) + (e["v"] if " + v" in extra else 0)
        x = r.random()
        if x < 0.2 and not extra:
            c = r.randint(0, self.k)
            return str(c), (lambda s, e, c=c: c)
        if x < 0.45:
            i, c = r.randrange(len(f)), r.randint(0, self.k)
            return f"(self.{f[i]} + {c}{extra}) % {m}", (lambda s, e, i=i, c=c, add=add: (s[i] + c + add(e)) % m)
        i, j = r.randrange(len(f)), r.randrange(len(f))
        return f"(self.{f[i]} + self.{f[j]}{extra}) % {m}", (lambda s, e, i=i, j=j, add=add: (s[i] + s[j] + add(e)) % m)

    def action(self, n):
        r = self.r
        P = r.choice([1, 2]) if r.random() < 0.4 else None
        guards = [self.atom(P is not None) for _ in range(r.choice([0, 1, 1, 2]))]
        nondet = r.random() < 0.3
        targets = sorted(r.sample(range(len(self.fields)), r.choice([1, 1, 2])))
        ups = [(t,) + self.value(nondet, P is not None) for t in targets]
        req = "".join(f"require {g[0]}; " for g in guards)
        upd = "Self { ..self, " + ", ".join(f"{self.fields[t]}: {s}" for t, s, _ in ups) + " }"
        body = f"any w in 0..=1 {{ {upd} }}" if nondet else upd
        param = f", v: 0..={P}" if P is not None else ""
        text = f"    action i{n}(self{param}) -> State {{ {req}{body} }}\n"

        def succ(s, v, guards=guards, ups=ups, nondet=nondet):
            e = {"v": v}
            if not all(g[1](s, e) for g in guards):
                return set()
            out = set()
            for w in ((0, 1) if nondet else (0,)):
                e["w"] = w
                t = list(s)
                for i, _, f in ups:
                    t[i] = f(s, e)
                out.add(tuple(t))
            return out
        return {"text": text, "param": P, "succ": succ}

    def labels(self):
        for i, a in enumerate(self.actions):
            for v in (range(a["param"] + 1) if a["param"] is not None else (None,)):
                yield (i, v)

    def text(self):
        f, k = self.fields, self.k
        if len(self.inits) == 1:
            init = "State { " + ", ".join(f"{x}: {v}" for x, v in zip(f, self.inits[0])) + " }"
        else:
            alts = ", ".join("State { " + ", ".join(f"{x}: {v}" for x, v in zip(f, s)) + " }" for s in self.inits)
            init = f"any {{ {alts} }}"
        acts = "".join(a["text"] for a in self.actions)
        nxt = ", ".join(f"self.i{i}()" if a["param"] is None else f"any v in 0..={a['param']} {{ self.i{i}(v) }}"
                        for i, a in enumerate(self.actions))
        p, q = "fn(s: State) { s.p() }", "fn(s: State) { s.q() }"
        prop = {"eventually": f"eventually({p})", "always_eventually": f"always(eventually({p}))",
                "eventually_always": f"eventually(always({p}))", "leads_to": f"leads_to({p}, {q})"}[self.kind]
        fair = ", ".join(t for t, _, _ in self.fair)
        return (f"struct State {{ " + ", ".join(f"{x}: 0..={k}" for x in f) + " }\n"
                f"impl State {{\n    action init() -> State {{ {init} }}\n{acts}"
                f"    action next(self) -> State {{ any {{ {nxt} }} }}\n"
                f"    fn p(self) -> Bool {{ {self.p[0]} }}\n    fn q(self) -> Bool {{ {self.q[0]} }}\n"
                f"    fn prop() -> Temporal {{ {prop} }}\n}}\n"
                f"model m {{ init = State::init; next = State::next; fairness = [{fair}]; "
                f"properties = [State::prop]; deadlock = false; }}\n")


CMP = {"==": lambda x, y: x == y, "!=": lambda x, y: x != y, "<": lambda x, y: x < y,
       "<=": lambda x, y: x <= y}


# ---- the oracle ----

class Graph:
    def __init__(self, model):
        self.mod = model
        seen, todo = set(model.inits), list(model.inits)
        self.steps = {}  # (s, t) -> set of actions, t != s
        self.enabled = {}  # s -> set of actions with a successor != s
        while todo:
            s = todo.pop()
            en = set()
            for label in model.labels():
                for t in model.actions[label[0]]["succ"](s, label[1]):
                    if t != s:
                        en.add(label)
                        self.steps.setdefault((s, t), set()).add(label)
                        if t not in seen:
                            seen.add(t)
                            todo.append(t)
            self.enabled[s] = en
        self.states = seen
        self.succ = {s: set() for s in seen}
        for (s, t) in self.steps:
            self.succ[s].add(t)

    def sccs(self, nodes):
        """Tarjan on the subgraph of `nodes` (every node has its stutter, so each is a cycle)."""
        index, low, on, stack, out, n = {}, {}, set(), [], [], [0]
        sys.setrecursionlimit(10000)

        def go(v):
            index[v] = low[v] = n[0]
            n[0] += 1
            stack.append(v)
            on.add(v)
            for w in self.succ[v]:
                if w not in nodes:
                    continue
                if w not in index:
                    go(w)
                    low[v] = min(low[v], low[w])
                elif w in on:
                    low[v] = min(low[v], index[w])
            if low[v] == index[v]:
                comp = set()
                while True:
                    w = stack.pop()
                    on.discard(w)
                    comp.add(w)
                    if w == v:
                        break
                out.append(comp)
        for v in sorted(nodes):
            if v not in index:
                go(v)
        return out

    def taken(self, comp, unit):
        return any(acts & unit for (s, t), acts in self.steps.items() if s in comp and t in comp)

    def on(self, s, unit):
        return bool(self.enabled[s] & unit)

    def fair_parts(self, comp, accept):
        """The parts of `comp` where a behavior can stay forever, meet every fairness, and visit
        `accept` (a predicate on states, or None) infinitely often."""
        out = []
        todo = [comp]
        while todo:
            c = todo.pop()
            if accept is not None and not any(accept(s) for s in c):
                continue
            ok = True
            for kind, u in self.mod.units:
                if kind == "weakly_fair":
                    if not (any(not self.on(s, u) for s in c) or self.taken(c, u)):
                        ok = False
                        break
            if not ok:
                continue
            bad_sf = [u for kind, u in self.mod.units if kind == "strongly_fair"
                      and not self.taken(c, u) and any(self.on(s, u) for s in c)]
            if not bad_sf:
                out.append(c)
                continue
            u = bad_sf[0]
            rest = {s for s in c if not self.on(s, u)}
            todo.extend(self.sccs(rest))
        return out

    def reach(self, starts, within):
        seen, todo = set(s for s in starts if s in within), [s for s in starts if s in within]
        while todo:
            s = todo.pop()
            for t in self.succ[s]:
                if t in within and t not in seen:
                    seen.add(t)
                    todo.append(t)
        return seen

    def violated(self):
        m, p, q = self.mod, self.mod.p[1], self.mod.q[1]
        allst = self.states
        if m.kind == "eventually":
            notp = {s for s in allst if not p(s)}
            region = self.reach(m.inits, notp)
            return any(self.fair_parts(c, None) for c in self.sccs(region))
        if m.kind == "always_eventually":
            notp = {s for s in allst if not p(s)}
            region = notp & self.reach(m.inits, allst)
            return any(self.fair_parts(c, None) for c in self.sccs(region))
        if m.kind == "eventually_always":
            region = self.reach(m.inits, allst)
            return any(self.fair_parts(c, lambda s: not p(s)) for c in self.sccs(region))
        # leads_to(p, q): a reachable p && !q state from which !q holds forever, fairly.
        notq = {s for s in allst if not q(s)}
        starts = [s for s in self.reach(m.inits, allst) if p(s) and not q(s)]
        region = self.reach(starts, notq)
        return any(self.fair_parts(c, None) for c in self.sccs(region))

    def check_lasso(self, trace, back_to):
        """Why spock's lasso isn't a fair behavior that violates the property, or None."""
        m, f = self.mod, self.mod.fields
        if not trace:
            return "no trace"
        st = [tuple(e["state"][x] for x in f) for e in trace]
        if st[0] not in m.inits:
            return f"first state {st[0]} isn't initial"
        for i in range(1, len(st)):
            name = trace[i]["action"] or ""
            a = int(name.rsplit("::i", 1)[1]) if "::i" in name else None
            args = trace[i].get("args") or []
            label = (a, args[0] if args else None)
            acts = self.steps.get((st[i - 1], st[i]), set())
            if a is None or label not in acts:
                return f"step {i} {st[i - 1]} -> {st[i]} isn't a step of {name}{tuple(args)}"
        if back_to is None or not 0 <= back_to < len(st):
            return f"back_to {back_to}"
        loop = st[back_to:]
        if back_to == len(st) - 1:
            edges = []  # it stutters forever
        else:
            if (st[-1], st[back_to]) not in self.steps:
                return f"no step back from {st[-1]} to {st[back_to]}"
            edges = list(zip(loop, loop[1:])) + [(st[-1], st[back_to])]
        p, q = m.p[1], m.q[1]
        if m.kind == "eventually" and any(p(s) for s in st):
            return "a state satisfies p"
        if m.kind == "always_eventually" and any(p(s) for s in loop):
            return "a loop state satisfies p"
        if m.kind == "eventually_always" and all(p(s) for s in loop):
            return "every loop state satisfies p"
        if m.kind == "leads_to" and not any(
                p(st[i]) and not any(q(s) for s in st[i:]) and not any(q(s) for s in loop)
                for i in range(len(st))):
            return "no p state after which q never holds"
        taken = lambda u: any(self.steps.get(e, set()) & u for e in edges)
        for kind, u in m.units:
            en = [self.on(s, u) for s in loop]
            if kind == "weakly_fair" and all(en) and not taken(u):
                return f"{kind}({sorted(u, key=str)}) fails on the loop"
            if kind == "strongly_fair" and any(en) and not taken(u):
                return f"{kind}({sorted(u, key=str)}) fails on the loop"
        return None


def run(binary, path, env_extra=None, workers=1):
    env = dict(os.environ)
    env.update(env_extra or {})
    try:
        p = subprocess.run(raw_command([binary, "check", path, "--json", "--no-cache", "--workers", str(workers)]),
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
    model = Model(seed, ARGS.big)
    text = model.text()
    g = Graph(model)
    want = g.violated()
    fd, path = tempfile.mkstemp(suffix=".spock", dir=WORK)
    with os.fdopen(fd, "w") as fo:
        fo.write(text)
    got, bad = run(ARGS.spock, path)
    problems = []
    if bad:
        problems.append(f"spock {bad}")
    else:
        kind = got["outcome"]["kind"]
        if kind not in ("ok", "property"):
            problems.append(f"spock {got['outcome']}")
        elif (kind == "property") != want:
            problems.append(f"oracle {'violated' if want else 'holds'}, spock {kind} ({model.kind}, fairness {[t for t, _, _ in model.fair]}, {len(g.states)} states)")
        elif want:
            why = g.check_lasso(got.get("trace") or [], got.get("back_to"))
            if why:
                problems.append(f"lasso: {why}")
        if got["distinct"] != len(g.states):
            problems.append(f"distinct {got['distinct']}, oracle {len(g.states)}")
        same = json.dumps(got, sort_keys=True)
        others = []
        if ARGS.baseline:
            others.append(("OLD", ARGS.baseline, None, 1))
        if ARGS.vm:
            others.append(("VM", ARGS.spock, {"SPOCK_VM": "1"}, 1))
        if ARGS.workers > 1:
            others.append((f"W{ARGS.workers}", ARGS.spock, None, ARGS.workers))
        for n in ARGS.kept:
            others.append((f"KEPT{n}", ARGS.spock, {"SPOCK_LIVE_KEPT_EDGES": n}, 1))
        for label, b, env, w in others:
            o, obad = run(b, path, env, w)
            o = obad or json.dumps(o, sort_keys=True)
            if o != same:
                problems.append(f"{label} differs: {o[:240]} | {same[:240]}")
    keep = problems or ARGS.keep
    if keep:
        with open(os.path.join(OUT, f"seed_{seed}.spock"), "w") as fo:
            fo.write(text)
    os.unlink(path)
    label = ("violated" if want else "holds") + ":" + model.kind
    return seed, ("FINDING" if problems else label), "; ".join(problems)


def main():
    global ARGS, OUT, WORK
    ap = argparse.ArgumentParser()
    ap.add_argument("lo", type=int)
    ap.add_argument("hi", type=int)
    ap.add_argument("--spock", default=os.environ.get("SPOCK", "spock"))
    ap.add_argument("--baseline")
    ap.add_argument("--vm", action="store_true")
    ap.add_argument("--workers", type=int, default=1)
    ap.add_argument("--kept", type=lambda v: [x for x in v.split(",") if x], default=[],
                    help="also run with SPOCK_LIVE_KEPT_EDGES at each of these (0: the product walks "
                         "its successors again always; a few: it lets them go partway)")
    ap.add_argument("--big", action="store_true", help="models of up to 625 states and 6 actions")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--out")
    ap.add_argument("--keep", action="store_true")
    ARGS = ap.parse_args()
    OUT = ARGS.out or tempfile.mkdtemp(prefix="live_oracle_")
    WORK = os.path.join(OUT, "work")
    os.makedirs(WORK, exist_ok=True)
    os.environ.setdefault("SPOCK_CACHE_DIR", os.path.join(OUT, "cache"))
    tally, findings = {}, 0
    with cf.ThreadPoolExecutor(ARGS.jobs) as ex:
        for seed, kind, msg in ex.map(one, range(ARGS.lo, ARGS.hi)):
            tally[kind] = tally.get(kind, 0) + 1
            if kind == "FINDING":
                findings += 1
                print(f"FINDING seed {seed}: {msg}", flush=True)
    print(f"LIVE_ORACLE {ARGS.hi - ARGS.lo} seeds, {findings} finding(s), {dict(sorted(tally.items()))}, out {OUT}")
    sys.exit(1 if findings else 0)


if __name__ == "__main__":
    main()
