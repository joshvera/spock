#!/usr/bin/env python3
"""`owes` against an independent oracle (F0010, quiescence; pre-registered in the
conformance testbed's eval/quiescence/PREREG.md, item 3).

Random small models: two or three fields over 0..=k, one driven action `go`, two hidden
environment actions `e0` `e1`, two visible own actions `o0` `o1` and one hidden internal action
`h0`, each with random guards and updates (live_oracle.py's), under random weak or strong
fairness of the system's actions, sometimes of a closure of two of them. A random trace of up to
four lines, every field logged, hidden steps between; `spock trace --session` answers `owes`
after each line.

The oracle shares no code with spock. F is the line's state closed under hidden steps. A state
c in F owes iff no behavior from c taking environment steps only (then stuttering, or forever)
meets every fairness of the system's actions: live_oracle.py's fair-component search (RFD0006's
semantics) on the graph of environment steps from c, where an environment step that is also a
step of a fair action counts as taken. spock's `all` must mean every c owes, and its `none` that
none does; `some` is never wrong, and how often it is given where the truth is `all` is
reported (incompleteness).

--check N also checks the oracle against spock's own liveness checker on N (model, c) pairs: a
derived model from c whose `next` is the environment's actions, with the system's fairness and
the property `eventually(false)`, is violated iff the oracle finds a fair behavior.

--variant widens the models (eval/quiescence/PREREG.md, amendment 1):
- binder: the own actions take a parameter v in 0..=1, and their fairness is per value
  (`all v in 0..=1 { weakly_fair(|s: State| s.o0(v)) }`) or over any value;
- partial: each line after the first logs a random nonempty subset of the fields, so the
  frontier may hold several states; the oracle tracks it exactly;
- idle: partial, and the trace ends with an unnamed line after up to two hidden steps,
  asked as `{"owes": "idle"}`: the oracle's candidates are that line's states, not closed
  under hidden steps (an idle system takes none of its own);
- budget: an extra field n in 0..=10200 that e1 increments, so the environment's graph from a
  candidate passes `owes`' 10,000-state budget: spock must answer `some` there, with the
  candidate `undecided` (neither `all`, which would be unsound, nor `none`, which would settle
  a wait the search couldn't decide). Every line
  logs every field and only the final unnamed line is asked (`{"owes": "idle"}`), so the
  candidates stay few while each one's graph is past the budget.

An idle query's candidates may be more than the oracle's: spock lets an unnamed line follow any
step, the oracle only hidden ones, which is what a rig's idle line means. A wider frontier can
make `all` and `none` rarer, never wrong; it is counted (`wider`), and a narrower one is a
finding.

usage: owes_diff.py FROM TO [--spock BIN] [--check N] [--jobs 4] [--out FILE]
                    [--variant base|binder|partial|idle|budget]"""
import argparse, concurrent.futures as cf, json, os, random, subprocess, sys, tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from live_oracle import Graph, Model  # noqa: E402

COUNT = 10_200

ROLES = {"go": "driven", "e0": "environment", "e1": "environment", "o0": "own", "o1": "own",
         "h0": "internal"}
NAMES = list(ROLES)
HIDDEN = [n for n in NAMES if ROLES[n] in ("environment", "internal")]
ENV = [n for n in NAMES if ROLES[n] == "environment"]
SYSTEM = [n for n in NAMES if ROLES[n] in ("own", "internal")]


class Owing(Model):
    """A model with an owner per action. Labels are (index, None), as live_oracle's."""

    def __init__(self, seed, variant="base"):
        r = self.r = random.Random(seed)
        self.variant = variant
        self.fields = ["a", "b", "c"][: r.choice([2, 3])]
        self.k = r.choice([1, 2, 2])
        self.m = self.k + 1
        self.inits = [tuple(r.randint(0, self.k) for _ in self.fields)]
        self.actions = [self.act(n) for n in NAMES]
        if variant == "budget":
            self.add_counter()
        self.fair = []
        for name in SYSTEM:
            x = r.random()
            if x < 0.5:
                kind = "weakly_fair" if x < 0.3 else "strongly_fair"
                i, P = NAMES.index(name), self.actions[NAMES.index(name)]["param"]
                if P is None:
                    self.fair.append((f"{kind}(|s: State| s.{name}())", kind,
                                      [frozenset({(i, None)})]))
                elif r.random() < 0.5:
                    self.fair.append((f"all v in 0..={P} {{ {kind}(|s: State| s.{name}(v)) }}",
                                      kind, [frozenset({(i, v)}) for v in range(P + 1)]))
                else:
                    self.fair.append((f"{kind}(|s: State| any v in 0..={P} {{ s.{name}(v) }})",
                                      kind, [frozenset({(i, v) for v in range(P + 1)})]))
        if r.random() < 0.3:
            a, b = r.sample(SYSTEM, 2)
            kind = r.choice(["weakly_fair", "strongly_fair"])
            self.fair.append((f"{kind}(|s: State| any {{ {self.call(a, 's')}, {self.call(b, 's')} }})",
                              kind, [frozenset(self.labels_of(a) | self.labels_of(b))]))
        self.units = [(kind, u) for _, kind, us in self.fair for u in us]

    def call(self, name, who):
        P = self.actions[NAMES.index(name)]["param"]
        return f"{who}.{name}()" if P is None else f"any v in 0..={P} {{ {who}.{name}(v) }}"

    def labels_of(self, name):
        i = NAMES.index(name)
        P = self.actions[i]["param"]
        return {(i, None)} if P is None else {(i, v) for v in range(P + 1)}

    def add_counter(self):
        """budget: a field n in 0..=COUNT; e1 only increments it, every other action keeps it."""
        self.fields.append("n")
        self.inits = [s + (0,) for s in self.inits]
        n = len(self.fields) - 1
        for a in self.actions:
            old = a["succ"]
            a["succ"] = lambda s, v, old=old: {t[:n] + (s[n],) for t in old(s[:n], v)}
        a = self.actions[NAMES.index("e1")]
        a["text"] = (f"    action e1(self) -> State {{ require self.n < {COUNT}; "
                     "State { ..self, n: self.n + 1 } }\n")
        a["succ"] = lambda s, v: {s[:n] + (s[n] + 1,)} if s[n] < COUNT else set()

    def act(self, name):
        r = self.r
        param = self.variant == "binder" and ROLES[name] == "own"
        guards = [self.atom(param) for _ in range(r.choice([0, 1, 1, 2]))]
        nondet = r.random() < 0.2
        targets = sorted(r.sample(range(len(self.fields)), r.choice([1, 1, 2])))
        ups = [(t,) + self.value(nondet, param) for t in targets]
        req = "".join(f"require {g[0]}; " for g in guards)
        upd = "Self { ..self, " + ", ".join(f"{self.fields[t]}: {s}" for t, s, _ in ups) + " }"
        body = f"any w in 0..=1 {{ {upd} }}" if nondet else upd
        sig = ", v: 0..=1" if param else ""
        text = f"    action {name}(self{sig}) -> State {{ {req}{body} }}\n"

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
        return {"text": text, "param": 1 if param else None, "succ": succ, "name": name}

    def state(self, s, logged=None):
        return {f: v for i, (f, v) in enumerate(zip(self.fields, s))
                if logged is None or i in logged}

    def literal(self, s):
        return "State { " + ", ".join(f"{f}: {v}" for f, v in zip(self.fields, s)) + " }"

    def head(self):
        f, k = self.fields, self.k
        dom = lambda x: f"0..={COUNT}" if x == "n" else f"0..={k}"
        return ("struct State { " + ", ".join(f"{x}: {dom(x)}" for x in f) + " }\n"
                "impl State {\n" + "".join(a["text"] for a in self.actions)
                + "    fn never(self) -> Bool { false }\n")

    def text(self):
        nxt = ", ".join(self.call(n, "self") for n in NAMES)
        fair = ", ".join(t for t, _, _ in self.fair)
        names = lambda ns: ", ".join(f"State::{n}" for n in ns)
        return (self.head()
                + f"    action init() -> State {{ {self.literal(self.inits[0])} }}\n"
                + f"    action next(self) -> State {{ any {{ {nxt} }} }}\n}}\n"
                + f"model m {{ init = State::init; next = State::next; fairness = [{fair}]; "
                + f"hidden = [{names(HIDDEN)}]; inputs = [State::go]; "
                + f"environment = [{names(ENV)}]; deadlock = false; }}\n")

    def derived(self, c):
        """From `c`, the environment's steps only, under the system's fairness: violated iff a
        fair behavior exists."""
        nxt = ", ".join(f"self.{n}()" for n in ENV)
        fair = ", ".join(t for t, _, _ in self.fair)
        return (self.head()
                + f"    action init() -> State {{ {self.literal(c)} }}\n"
                + f"    action next(self) -> State {{ any {{ {nxt} }} }}\n"
                + "    fn prop() -> Temporal { eventually(|s: State| s.never()) }\n}\n"
                + f"model m {{ init = State::init; next = State::next; fairness = [{fair}]; "
                + "properties = [State::prop]; deadlock = false; }\n")

    def succ(self, name, s, v=None):
        """`name`'s successors of `s`: with argument `v`, or for any argument."""
        a = self.actions[NAMES.index(name)]
        if a["param"] is None or v is not None:
            return a["succ"](s, v)
        return set().union(*(a["succ"](s, w) for w in range(a["param"] + 1)))

    def moves(self, name, s):
        """(args, successor) for each step of `name` from `s`."""
        a = self.actions[NAMES.index(name)]
        vs = [None] if a["param"] is None else range(a["param"] + 1)
        return [([] if v is None else [v], t) for v in vs for t in sorted(a["succ"](s, v))]

    def closure(self, starts, names):
        seen, todo = set(starts), list(starts)
        while todo:
            s = todo.pop()
            for n in names:
                for t in self.succ(n, s):
                    if t not in seen:
                        seen.add(t)
                        todo.append(t)
        return seen


class EnvGraph(Graph):
    """live_oracle's graph from `c` over the environment's steps only. A step's labels are every
    action it is a step of, so an environment step that is also a fair action's counts as
    taken; enabled is over every action."""

    def __init__(self, model, c):
        self.mod = model
        self.steps, self.enabled = {}, {}
        seen, todo = {c}, [c]
        while todo:
            s = todo.pop()
            self.enabled[s] = {lab for lab in model.labels()
                               if any(t != s for t in model.actions[lab[0]]["succ"](s, lab[1]))}
            for n in ENV:
                for t in model.succ(n, s):
                    if t == s:
                        continue
                    labels = {lab for lab in model.labels()
                              if t in model.actions[lab[0]]["succ"](s, lab[1])}
                    self.steps.setdefault((s, t), set()).update(labels)
                    if t not in seen:
                        seen.add(t)
                        todo.append(t)
        self.states = seen
        self.succ = {s: set() for s in seen}
        for (s, t) in self.steps:
            self.succ[s].add(t)

    def fair_exists(self):
        return any(self.fair_parts(comp, None) for comp in self.sccs(self.states))


def owes(model, c):
    return not EnvGraph(model, c).fair_exists()


def trace(model, r, lines=4):
    """A random run: the initial line, then visible steps with up to two hidden steps before
    each; for idle, then up to two hidden steps and an unnamed line. Each line's state is the
    state after its step: every field, or (partial, idle) a random nonempty subset after the
    first line. Returns the lines and, per line, whether it is the idle one."""
    partial = model.variant in ("partial", "idle")
    final = model.variant in ("idle", "budget")
    every = range(len(model.fields))

    def logged():
        if not partial or r.random() < 0.4:
            return None
        return set(r.sample(list(every), r.randint(1, len(model.fields))))

    def hidden(s):
        for _ in range(r.randint(0, 2)):
            moves = [t for n in HIDDEN for t in model.succ(n, s) if t != s]
            if moves:
                s = r.choice(sorted(moves))
        return s

    s = model.inits[0]
    out = [{"action": None, "args": [], "state": model.state(s)}]
    for _ in range(lines - 1):
        s = hidden(s)
        moves = [(n, args, t) for n in ("go", "o0", "o1") for args, t in model.moves(n, s)
                 if t != s]
        if not moves:
            break
        n, args, s = r.choice(moves)
        out.append({"action": f"State::{n}", "args": args, "state": model.state(s, logged())})
    idle = [False] * len(out)
    if final:
        s = hidden(s)
        out.append({"action": None, "args": [], "state": model.state(s, logged())})
        idle.append(True)
    return out, idle


def matches(model, t, line):
    return all(t[model.fields.index(f)] == v for f, v in line["state"].items())


def frontier(model, lines):
    """The exact states the run could be in after each line, before closing under hidden
    steps: spock's frontier, computed independently."""
    F = {s for s in model.inits if matches(model, s, lines[0])}
    out = [F]
    for line in lines[1:]:
        before = model.closure(F, HIDDEN)
        if line["action"] is None:
            F = {t for t in before if matches(model, t, line)}
        else:
            name = line["action"].split("::")[1]
            v = line["args"][0] if line["args"] else None
            F = {t for s in before for t in model.succ(name, s, v) if matches(model, t, line)}
        out.append(F)
    return out


def session(spock, path, requests, timeout=60):
    p = subprocess.run([spock, "trace", "--session", "--model", "m", path],
                       input="".join(json.dumps(q) + "\n" for q in requests),
                       capture_output=True, text=True, timeout=timeout)
    return [json.loads(l) for l in p.stdout.splitlines() if l.strip()], p


def one(seed, spock, check, variant="base"):
    model = Owing(seed, variant)
    r = random.Random(seed * 7919 + 1)
    lines, idle = trace(model, r)
    frontiers = None if variant == "budget" else frontier(model, lines)
    rec = {"seed": seed, "queries": []}
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "m.spock")
        with open(path, "w") as f:
            f.write(model.text())
        requests = []
        for line, seen in zip(lines, idle):
            requests.append({"push": line})
            if variant != "budget" or seen:
                requests.append({"owes": "idle" if seen else True})
        try:
            answers, p = session(spock, path, requests)
        except subprocess.TimeoutExpired:
            rec["error"] = "timeout"
            return rec
        if len(answers) != len(requests):
            rec["error"] = f"load: rc={p.returncode} {p.stderr.strip()[-300:]}"
            return rec
        if variant == "budget":
            pushes = [a["outcome"] for a in answers[:-1]]
            bad = [p for p in pushes if p.get("kind") != "took"]
            owed = answers[-1]["outcome"]
            if bad:
                rec["error"] = f"line: {bad[0]}"
                return rec
            rec["queries"].append({"line": len(lines), "spock": owed.get("holds"),
                                   "candidates": owed.get("candidates"), "F": None,
                                   "idle": True, "owing": None,
                                   "undecided": owed.get("undecided")})
            return rec
        for k, line in enumerate(lines):
            took, owed = answers[2 * k]["outcome"], answers[2 * k + 1]["outcome"]
            if took.get("kind") != "took":
                rec["error"] = f"line {k + 1}: {took}"
                return rec
            F = frontiers[k] if idle[k] else model.closure(frontiers[k], HIDDEN)
            q = {"line": k + 1, "spock": owed.get("holds"), "candidates": owed.get("candidates"),
                 "F": len(F), "idle": idle[k]}
            q["owing"] = sum(owes(model, c) for c in F)
            if owed.get("kind") != "owes":
                q["spock"] = f"error: {owed}"
            rec["queries"].append(q)
        if check and variant != "budget":
            c = r.choice(sorted(F))
            dpath = os.path.join(d, "derived.spock")
            with open(dpath, "w") as f:
                f.write(model.derived(c))
            p = subprocess.run([spock, "check", dpath, "--json", "--no-cache"],
                               capture_output=True, text=True, timeout=60)
            try:
                kind = json.loads(p.stdout)["outcome"]["kind"]
            except (ValueError, KeyError):
                kind = f"rc={p.returncode} {p.stderr.strip()[-200:]}"
            rec["check"] = {"c": list(c), "spock": kind, "oracle_fair": not owes(model, c)}
    return rec


def verdict(q):
    """Which bar a query breaks, if any, and whether it is incomplete."""
    if q["owing"] is None:
        if q["spock"] == "all":
            return "BUDGET-ALL"
        if q["spock"] == "none":
            return "BUDGET-NONE"
        return "ok" if q["spock"] == "some" and q["undecided"] else "ERROR"
    every, none = q["owing"] == q["F"], q["owing"] == 0
    if q["spock"] == "all" and not every:
        return "UNSOUND-ALL"
    if q["spock"] == "none" and not none:
        return "UNSOUND-NONE"
    if q["spock"] not in ("all", "some", "none"):
        return "ERROR"
    if q["candidates"] < q["F"] or (q["candidates"] > q["F"] and not q["idle"]):
        return "FRONTIER"
    if q["candidates"] > q["F"]:
        return "wider"
    if every and q["spock"] != "all":
        return "incomplete"
    return "ok"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("start", type=int)
    ap.add_argument("end", type=int)
    ap.add_argument("--spock", default=os.environ.get("SPOCK_BIN", "target/release/spock"))
    ap.add_argument("--check", type=int, default=0, help="oracle-vs-liveness checks (first N)")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--out")
    ap.add_argument("--variant", default="base",
                    choices=["base", "binder", "partial", "idle", "budget"])
    a = ap.parse_args()
    version = subprocess.run([a.spock, "--version"], capture_output=True, text=True).stdout.strip()
    counts, checks, bad = {}, {"agree": 0, "disagree": 0, "error": 0}, []
    loaded = 0
    out = open(a.out, "w") if a.out else None
    with cf.ProcessPoolExecutor(a.jobs) as ex:
        futs = [ex.submit(one, s, a.spock, s - a.start < a.check, a.variant)
                for s in range(a.start, a.end)]
        for fut in cf.as_completed(futs):
            rec = fut.result()
            if out:
                out.write(json.dumps(rec) + "\n")
            if "error" in rec and not rec["queries"]:
                counts["model-error"] = counts.get("model-error", 0) + 1
                if counts["model-error"] <= 5:
                    print(f"seed {rec['seed']}: {rec['error']}", file=sys.stderr)
                continue
            loaded += 1
            for q in rec["queries"]:
                v = verdict(q)
                counts[v] = counts.get(v, 0) + 1
                if v.isupper():
                    bad.append((rec["seed"], q, v))
            if "check" in rec:
                ch = rec["check"]
                if ch["spock"] not in ("property", "ok"):
                    checks["error"] += 1
                    print(f"seed {rec['seed']} check: {ch['spock']}", file=sys.stderr)
                elif (ch["spock"] == "property") == ch["oracle_fair"]:
                    checks["agree"] += 1
                else:
                    checks["disagree"] += 1
                    bad.append((rec["seed"], ch, "ORACLE"))
    total = a.end - a.start
    summary = {"spock": version, "variant": a.variant, "models": total, "loaded": loaded, "queries": counts,
               "checks": checks, "findings": len(bad)}
    print(json.dumps(summary))
    for seed, q, v in bad[:20]:
        print(f"{v} seed {seed}: {q}")
    if out:
        out.write(json.dumps({"summary": summary}) + "\n")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
