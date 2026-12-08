#!/usr/bin/env python3
"""Known-answer graphs for test generation (RFD0016): every goal, case and walk is checked
against a Python BFS that shares no code with spock.

Each seed builds a FuzzTLA-style graph (a spine of 20 to 32 nodes, up to 2 extra successors
per node), deals its edges to 2 to 5 actions `a<k>(self, d)` that move `at` to `d`, and
writes each action's edge set as requires: the exact pair set, sometimes split into a source
and a destination test, or a map read after a `keys()` test (undefined where the test
fails, so its guard has only the short-circuit form), plus random extra requires over
`self.at`, `self.b` and `d` (bounds, residues, `d > self.at`, `self.b`), some joined with
`&&`. Extra requires prune edges, so parts of the spine go unreachable and some goals with
them. A Bool `b` doubles the states. Some seeds add movers, actions `next` doesn't bind that
some actions tail-call with their requires of their own (a PlusCal port's labels), on `self`
or on a state the action made (`let s = Self { ..self, b: !self.b }; s.mv(d)`, the caller's
own step, where the mover's requires get no goal); and some a state constraint.

The oracle is a BFS over `(at, b)`. Per seed, for `--cover guards` (which implies actions):

- STATUS / FORM / LENGTH: every goal's status (reached or unreachable after a complete
  search), its form (unique cause, else short circuit) and its witness length equal the
  oracle's shortest.
- GOALS: the goals are exactly one per action and one per require (per conjunct).
- TRACE: every witness is a behavior of the model, and ends where the goal holds.
- CASE: every case file replays in the oracle (each input taken or refused as it says) and
  ends at the goal; `spock cases check` accepts the directory, and refuses it once one
  input's `expect` is flipped (so the check isn't vacuous).
- TRAP: each goal reported unreachable stays unreachable as an invariant `!(exists d { goal })`
  in a plain `spock check`, and one reached goal's trap is violated at its witness's depth.
- BUDGET: with `--max-distinct` below the state count, a goal reached has the full search's
  witness, a `budget_exhausted` goal has no witness of `searched_depth` inputs or fewer, and
  no goal is called unreachable.
- REWRITE: harmless rewrites keep every goal's id: items reordered (redteam/rewrite.py's
  R2: the impl's actions, the file's items, the model's settings), branches of `next`
  reordered (R9), a helper fn and comments, and a require that is always true inserted
  into one action (which adds goals, and must not renumber the others). Except for the
  reordering of `next`, which may break ties between equally short witnesses, the cases'
  inputs stay the same too.
- PARITY: the cover JSON and the case files are identical at 1 and 3 workers, on the VM's
  loop (`SPOCK_VM=1`) and with the plain seen set (`SPOCK_PACK=0`).
- WALK / REACH (the shrinker's inputs, F0003): `spock walk` gives a behavior of the model,
  the same one for the same seed; `spock reach` on it gives, for each place, a behavior of
  the model to a state the rest of the walk replays from, as short as the oracle's.
- CRASH / EXIT: no panic, every run exits with its documented code.

Each seed prints one JSON line to OUT/log.jsonl (nodes, edges, reachable states, depth,
actions fired, goals reached and unreachable, budget, walk length) so a clean run can be
shown not to be vacuous; `--summary` prints the totals. Findings print one line each, and
the seed's files stay in OUT/seed-<n>/.

usage: graph_fuzz.py FROM TO [--jobs N] [--spock BIN] [--out DIR] [--checks a,b,..]"""
import argparse, concurrent.futures as cf, copy, json, os, random, shutil, sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import add_common_args, isolate_cache, out_dir, panicked, run
import rewrite  # noqa: E402  (redteam/rewrite.py: the rewrite fuzzer's rewrites)

UNREACHED = ("unreachable", "unreachable_within_constraints")
CHECKS = ["cover", "cases", "trap", "budget", "rewrite", "parity", "walk"]
TIMEOUT = 60


# ---------------------------------------------------------------------------------------
# Predicates: Spock text and a Python function of (at, b, d), with no shared code.

class Pred:
    """A condition: its Spock text, and a Python function of (at, b, d) that returns None
    where the condition is undefined (a map read at a missing key). `pos` and `neg` are
    texts that are false where it is undefined, as `Builtin::Defined` makes a goal, for the
    trap invariants."""

    def __init__(self, text, fn, pos=None, neg=None):
        self.text, self.fn = text, fn
        self.pos = pos or f"({text})"
        self.neg = neg or f"!({text})"

    def __call__(self, at, b, d):
        return self.fn(at, b, d)


def set_lit(xs):
    return "{" + ", ".join(str(x) for x in sorted(xs)) + "}"


def pair_pred(pairs, n):
    codes = sorted(a * 64 + d for a, d in pairs)
    cs = frozenset(codes)
    return Pred(f"self.at * 64 + d in {set_lit(codes)}", lambda at, b, d: at * 64 + d in cs)


def src_pred(srcs):
    s = frozenset(srcs)
    return Pred(f"self.at in {set_lit(s)}", lambda at, b, d: at in s)


def dst_pred(dsts):
    s = frozenset(dsts)
    return Pred(f"d in {set_lit(s)}", lambda at, b, d: d in s)


def flipped(c):
    """`c` read on `Self { ..self, b: !self.b }`."""
    sub = lambda t: t.replace("self.b", "(!self.b)")
    return Pred(sub(c.text), lambda at, b, d: c(at, not b, d), pos=sub(c.pos), neg=sub(c.neg))


def map_preds(pairs):
    """A functional edge set as a map: `self.at in M.keys()`, then `M[self.at] == d`, which
    is undefined where the first is false (RFD0016's short circuit form)."""
    m = {}
    for a, d in sorted(pairs):
        m.setdefault(a, d)
    lit = "{" + ", ".join(f"{a} -> {d}" for a, d in sorted(m.items())) + "}"
    keys = Pred(f"self.at in {lit}.keys()", lambda at, b, d: at in m)
    idx = f"{lit}[self.at] == d"
    read = Pred(idx, lambda at, b, d: (m[at] == d) if at in m else None,
                pos=f"(self.at in {lit}.keys() && {lit}[self.at] == d)",
                neg=f"(self.at in {lit}.keys() && !({lit}[self.at] == d))")
    return [keys, read]


def noise_pred(rng, n):
    """A random extra require: most are often true, some always true or never true."""
    c = rng.randrange(n)
    m = rng.choice([2, 3, 4])
    r = rng.randrange(m)
    k = rng.randrange(1, 4)
    options = [
        (f"self.at < {c + n // 2}", lambda at, b, d, c=c: at < c + n // 2),
        (f"self.at >= {c // 3}", lambda at, b, d, c=c: at >= c // 3),
        (f"d > self.at", lambda at, b, d: d > at),
        (f"d != self.at", lambda at, b, d: d != at),
        (f"d - self.at <= {k}", lambda at, b, d, k=k: d - at <= k),
        (f"(self.at + d) % {m} != {r}", lambda at, b, d, m=m, r=r: (at + d) % m != r),
        (f"d != {c}", lambda at, b, d, c=c: d != c),
        ("self.b", lambda at, b, d: b),
        ("!self.b", lambda at, b, d: not b),
        (f"self.at < {2 * n}", lambda at, b, d: at < 2 * n),  # always true
        (f"self.at * 2 != {2 * c + 1}", lambda at, b, d, c=c: at * 2 != 2 * c + 1),  # always true
    ]
    text, fn = rng.choice(options)
    return Pred(text, fn)


def always_pred(rng, n):
    """A require that holds wherever it's evaluated, for the insert-require rewrite."""
    return rng.choice([Pred("self.at >= 0", lambda at, b, d: at >= 0),
                       Pred(f"d <= {n - 1}", lambda at, b, d: d <= n - 1),
                       Pred("self.at + 0 == self.at", lambda at, b, d: True)])


# ---------------------------------------------------------------------------------------
# A model: N nodes, actions with requires (each a list of conjuncts) and a write to b.

B_WRITES = [("self.b", lambda at, b, d: b), ("!self.b", lambda at, b, d: not b),
            ("d % 2 == 0", lambda at, b, d: d % 2 == 0), ("false", lambda at, b, d: False)]


def gen_model(seed):
    rng = random.Random(seed)
    n = rng.randint(20, 32)
    edges = set()
    for i in range(n - 1):
        edges.add((i, i + 1))
    for i in range(n):
        for _ in range(rng.randint(0, 2)):
            edges.add((i, rng.randrange(n)))
    k = rng.randint(2, 5)
    dealt = [set() for _ in range(k)]
    for e in sorted(edges):
        dealt[rng.randrange(k)].add(e)
    actions = []
    for a in range(k):
        pairs = dealt[a] or {(rng.randrange(n), rng.randrange(n))}
        conds = []
        if rng.random() < 0.25:
            conds += map_preds(pairs)
        else:
            if rng.random() < 0.5:
                conds.append(src_pred({s for s, _ in pairs}))
            if rng.random() < 0.3:
                conds.append(dst_pred({d for _, d in pairs}))
            conds.append(pair_pred(pairs, n))
        for _ in range(rng.choice([0, 0, 1, 1, 2])):
            conds.insert(rng.randrange(len(conds) + 1), noise_pred(rng, n))
        # Group conjuncts into requires: mostly one each, sometimes two joined by &&.
        requires, i = [], 0
        while i < len(conds):
            if i + 1 < len(conds) and rng.random() < 0.25:
                requires.append([conds[i], conds[i + 1]])
                i += 2
            else:
                requires.append([conds[i]])
                i += 1
        bw = B_WRITES[rng.randrange(len(B_WRITES))]
        actions.append({"name": f"a{a}", "requires": requires, "b": Pred(*bw)})
    # Movers: actions `next` doesn't bind, which some actions tail-call with their `d`, as a
    # PlusCal port's `process` calls its labels. Their requires are guards too.
    movers = []
    if rng.random() < 0.4:
        for j in range(rng.randint(1, 2)):
            reqs = [[noise_pred(rng, n)] for _ in range(rng.choice([0, 1, 1, 2]))]
            bw = B_WRITES[rng.randrange(len(B_WRITES))]
            movers.append({"name": f"mv{j}", "requires": reqs, "b": Pred(*bw)})
        for a in actions:
            if rng.random() < 0.5:
                a["calls"] = movers[rng.randrange(len(movers))]["name"]
                a["flip"] = rng.random() < 0.3
    constraint = None
    if rng.random() < 0.25:
        c = rng.randrange(n // 2, n)
        constraint = rng.choice([
            Pred(f"self.at <= {c}", lambda at, b, d, c=c: at <= c),
            Pred(f"!(self.b && self.at > {c // 2})", lambda at, b, d, c=c: not (b and at > c // 2))])
    return {"seed": seed, "n": n, "edges": len(edges), "actions": actions, "movers": movers,
            "constraint": constraint, "helper": False}


def conds_of(action):
    """The flattened conjuncts with their (require, part) keys, as the JSON numbers them."""
    out = []
    for ri, req in enumerate(action["requires"], 1):
        for pi, c in enumerate(req, 1):
            out.append(((ri, pi if len(req) > 1 else None), c))
    return out


def render(m, model_name="g", invariants=()):
    n = m["n"]
    lines = [f"struct State {{ at: 0..={n - 1}, b: Bool }}", "impl State {"]
    if m["helper"]:
        lines.append("    // A helper nothing calls, and comments: neither may move a goal id.")
        lines.append("    fn unused_helper(self) -> Bool { self.at == 0 }")
    lines.append("    action init() -> State { State { at: 0, b: false } }")
    acts = m["actions"]
    for a in acts:
        lines.append(f"    action {a['name']}(self, d: 0..={n - 1}) -> State {{")
        for req in a["requires"]:
            lines.append("        require " + " && ".join(c.text for c in req) + ";")
        if a.get("calls") and a.get("flip"):
            lines.append("        let s = Self { ..self, b: !self.b };")
            lines.append(f"        s.{a['calls']}(d)")
        elif a.get("calls"):
            lines.append(f"        self.{a['calls']}(d)")
        else:
            lines.append(f"        State {{ ..self, at: d, b: {a['b'].text} }}")
        lines.append("    }")
    for mv in m.get("movers", []):
        lines.append(f"    action {mv['name']}(self, d: 0..={n - 1}) -> State {{")
        for req in mv["requires"]:
            lines.append("        require " + " && ".join(c.text for c in req) + ";")
        lines.append(f"        State {{ ..self, at: d, b: {mv['b'].text} }}")
        lines.append("    }")
    branches = ", ".join(f"any d: 0..={n - 1} {{ self.{a['name']}(d) }}" for a in acts)
    lines.append(f"    action next(self) -> State {{ any {{ {branches} }} }}")
    for name, body in invariants:
        lines.append(f"    fn {name}(self) -> Bool {{ {body} }}")
    con = ""
    if m.get("constraint"):
        lines.append(f"    fn constraint(self) -> Bool {{ {m['constraint'].text} }}")
        con = " constraints = [State::constraint];"
    lines.append("}")
    lines.append(f"model g {{ init = State::init; next = State::next; deadlock = false;{con} }}")
    if invariants:
        inv = ", ".join(f"State::{name}" for name, _ in invariants)
        lines.append(f"model trap {{ init = State::init; next = State::next; deadlock = false;{con} "
                     f"invariants = [{inv}]; }}")
    return "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------------------
# The oracle.

class Oracle:
    """A BFS over `(at, b)`. An input is a *path*: a plain action, or an action that
    tail-calls a mover, whose requires then follow the caller's. A trace names a step by
    the innermost action (the mover), and an input named by either name of the chain is
    taken where some path with that name is enabled."""

    def __init__(self, m):
        self.m, self.n = m, m["n"]
        movers = {mv["name"]: mv for mv in m.get("movers", [])}
        self.paths = []  # (inner name, outer name, [(owner name, key, pred)], write)
        self.writes = []  # each path's write of b, as Spock text, in the order of paths
        for a in m["actions"]:
            conds = [(f"State::{a['name']}", k, c) for k, c in conds_of(a)]
            if a.get("calls") and a.get("flip"):
                # `let s = Self { ..self, b: !self.b }; s.mv(d)`: a call on a state the
                # action made is the action's own step, so the mover names nothing here and
                # its requires (read on `s`) are no goals of their own.
                mv = movers[a["calls"]]
                conds += [(None, k, flipped(c)) for k, c in conds_of(mv)]
                w = lambda at, b, d, f=mv["b"]: f(at, not b, d)
                self.paths.append((f"State::{a['name']}", f"State::{a['name']}", conds, w))
                self.writes.append(flipped(mv["b"]).text)
            elif a.get("calls"):
                mv = movers[a["calls"]]
                conds += [(f"State::{mv['name']}", k, c) for k, c in conds_of(mv)]
                self.paths.append((f"State::{mv['name']}", f"State::{a['name']}", conds, mv["b"]))
                self.writes.append(mv["b"].text)
            else:
                self.paths.append((f"State::{a['name']}", f"State::{a['name']}", conds, a["b"]))
                self.writes.append(a["b"].text)
        init = (0, False)
        self.dist = {init: 0}
        frontier = [init]
        while frontier:
            nxt = []
            for s in frontier:
                for t in self.successors(s):
                    if self.m.get("constraint") and not self.m["constraint"](t[0], t[1], 0):
                        continue
                    if t not in self.dist:
                        self.dist[t] = self.dist[s] + 1
                        nxt.append(t)
            frontier = nxt
        self.depth = max(self.dist.values())

    def path_enabled(self, path, s, d):
        """Requires run in order and stop at the first false one; one undefined before that
        is an error of the model, which the generator never writes."""
        at, b = s
        if not 0 <= d < self.n:
            return False
        for _, _, c in path[2]:
            v = c(at, b, d)
            if v is None:
                raise AssertionError(f"the generator wrote a require undefined at {s}, d={d}")
            if not v:
                return False
        return True

    def named(self, name):
        return [p for p in self.paths if name in (p[0], p[1])]

    def enabled(self, name, s, d):
        return any(self.path_enabled(p, s, d) for p in self.named(name))

    def step(self, name, s, d):
        """The successor of the input: every path of one name writes the same (a mover's
        write, or the action's own)."""
        at, b = s
        p = next(p for p in self.named(name) if self.path_enabled(p, s, d))
        return (d, bool(p[3](at, b, d)))

    def successors(self, s):
        for p in self.paths:
            for d in range(self.n):
                if self.path_enabled(p, s, d):
                    yield (d, bool(p[3](s[0], s[1], d)))

    def shortest(self, pred):
        """The least dist(s) over reachable s and d with pred(s, d), or None."""
        best = None
        for s, ds in self.dist.items():
            if best is not None and ds >= best:
                continue
            if any(pred(s, d) for d in range(self.n)):
                best = ds
        return best

    def owners(self):
        """Every action with requires of its own, and the plain actions and movers a step
        can be named by (a report names those no state takes)."""
        named = sorted({p[0] for p in self.paths})
        owners = sorted({o for p in self.paths for o, _, _ in p[2] if o} | set(named))
        return named, owners

    def goals(self):
        """{key: (status, form, inputs, pred, unique-cause inputs)}: inputs counts the probe
        or the action's step. A cut search can only report the unique-cause form, so the
        budget check compares searched depths with the last."""
        out = {}
        none = "unreachable_within_constraints" if self.m.get("constraint") else "unreachable"
        named, owners = self.owners()
        for name in named:
            # A step of the action is a witness only if its successor is in the constraints
            # (a stutter always is): coverage drops the steps they exclude, as upstream's
            # RFD0016 asks ("State and step constraints filter coverage just as they filter
            # search") and docs/rfds/F0001-fork-extensions.md states.
            def en(s, d, name=name):
                if not self.enabled(name, s, d):
                    return False
                if not self.m.get("constraint"):
                    return True
                t = self.step(name, s, d)
                return t == s or bool(self.m["constraint"](t[0], t[1], 0))
            ds = self.shortest(en)
            out[("action", name, None, None)] = (
                ("reached", None, ds + 1, en, ds + 1) if ds is not None
                else (none, None, None, en, None))
        for owner in owners:
            keys = []
            for p in self.paths:
                for o, k, _ in p[2]:
                    if o == owner and k not in keys:
                        keys.append(k)
            for key in keys:
                # Inside `Defined`, a goal is false wherever one of its conditions is
                # undefined. A mover's require is met along any caller's path.
                def form(s, d, short, owner=owner, key=key):
                    for p in self.paths:
                        conds = p[2]
                        hits = [i for i, (o, k, _) in enumerate(conds) if (o, k) == (owner, key)]
                        if not hits:
                            continue
                        i = hits[0]
                        rest = conds[:i] if short else conds[:i] + conds[i + 1:]
                        if conds[i][2](s[0], s[1], d) is False and \
                                all(c(s[0], s[1], d) is True for _, _, c in rest):
                            return True
                    return False
                uc = lambda s, d, f=form: f(s, d, False)
                sc = lambda s, d, f=form: f(s, d, True)
                du, dsc = self.shortest(uc), self.shortest(sc)
                if du is not None:
                    g = ("reached", "unique_cause", du + 1, uc, du + 1)
                elif dsc is not None:
                    g = ("reached", "short_circuit", dsc + 1, sc, None)
                else:
                    g = (none, None, None, uc, None)
                out[("guard", owner, key[0], key[1])] = g
        return out

    def replay_trace(self, trace):
        """Checks a JSON trace (init + steps) is a behavior; returns its last state or a why."""
        if not trace or trace[0]["state"] != {"at": 0, "b": False}:
            return None, "doesn't start at the initial state"
        s = (0, False)
        for i, st in enumerate(trace[1:], 1):
            name, args = st["action"], st.get("args") or []
            if not self.named(name) or len(args) != 1:
                return None, f"step {i}: unknown input {name}{args}"
            if not self.enabled(name, s, args[0]):
                return None, f"step {i}: {name}({args[0]}) is disabled at {s}"
            s = self.step(name, s, args[0])
            if st["state"] != {"at": s[0], "b": s[1]}:
                return None, f"step {i}: state {st['state']} but the model gives {s}"
        return s, None

    def replay_inputs(self, inputs, start=(0, False)):
        """Replays case inputs with expects; returns (state before the last input, why)."""
        s, before = start, start
        for i, inp in enumerate(inputs):
            a = inp["action"]
            args = inp.get("args") or []
            if not self.named(a) or len(args) != 1:
                return None, f"input {i}: unknown input {inp['action']}{args}"
            en = self.enabled(a, s, args[0])
            want = inp.get("expect", "taken")
            if want == "taken" and not en:
                return None, f"input {i}: {inp['action']}({args[0]}) expected taken, disabled at {s}"
            if want == "refused" and en:
                return None, f"input {i}: {inp['action']}({args[0]}) expected refused, enabled at {s}"
            before = s
            if en:
                s = self.step(a, s, args[0])
        return before, None

    def replays_from(self, inputs, s):
        for inp in inputs:
            a = inp["action"]
            d = (inp.get("args") or [None])[0]
            if not self.named(a) or d is None or not self.enabled(a, s, d):
                return False
            s = self.step(a, s, d)
        return True


# ---------------------------------------------------------------------------------------
# Running spock.

class Seed:
    def __init__(self, spock, root, seed, checks):
        self.spock, self.seed, self.checks = spock, seed, checks
        self.dir = os.path.join(root, f"seed-{seed}")
        shutil.rmtree(self.dir, ignore_errors=True)
        os.makedirs(self.dir)
        self.findings = []
        self.log = {"seed": seed}

    def bad(self, kind, *detail):
        self.findings.append((kind,) + tuple(str(x)[:300] for x in detail))

    def spock_run(self, args, name, env=None, want=(0,)):
        e = dict(os.environ)
        e.update(env or {})
        code, out, err = run([self.spock] + args, TIMEOUT, env=e)
        if code == "timeout":
            self.bad("TIMEOUT", name, " ".join(args))
        elif panicked(err):
            self.bad("CRASH", name, err.strip().splitlines()[-1] if err.strip() else "")
        elif want is not None and code not in want:
            self.bad("EXIT", name, f"exit {code}, wanted {want}", err.strip()[:200])
        return code, out, err

    def write_spec(self, m, name, invariants=()):
        path = os.path.join(self.dir, name)
        with open(path, "w") as f:
            f.write(render(m, invariants=invariants))
        return path

    def cover(self, spec, cases=None, env=None, extra=(), name="cover", want=(0,), workers=1):
        args = ["check", spec, "--model", "g", "--cover", "guards", "--json", "--no-cache",
                "--workers", str(workers)] + list(extra)
        if cases:
            args += ["--cases", cases]
        code, out, _ = self.spock_run(args, name, env, want)
        try:
            return json.loads(out), code
        except ValueError:
            if code != "timeout":
                self.bad("JSON", name, out[:200])
            return None, code


def goal_key(g, family):
    if family == "action":
        return ("action", g["action"], None, None)
    return ("guard", g["action"], g["require"], g["part"])


def all_goals(report):
    """Every goal of a cover report. Action goals left the trunk (Dec 8); an action no
    behavior takes is still named in `coverage.unreachable`, so it gets a goal of its own here
    with that status."""
    cov = report["coverage"]
    acts = [(goal_key(g, "action"), g) for g in cov.get("actions", [])]
    for status in UNREACHED:
        acts += [(("action", a, None, None), {"action": a, "status": status})
                 for a in cov.get(status, [])]
    return acts + [(goal_key(g, "guard"), g) for g in cov.get("guards", [])]


def scrub(v):
    """Drops what may differ between equal runs: times, the seen set's kind, paths."""
    if isinstance(v, dict):
        return {k: scrub(x) for k, x in v.items()
                if k not in ("seconds", "time", "elapsed", "seen_set", "dir", "file", "spec")
                and not k.endswith("_seconds")}
    if isinstance(v, list):
        return [scrub(x) for x in v]
    return v


def read_cases(d):
    out = {}
    if not os.path.isdir(d):
        return out
    for f in sorted(os.listdir(d)):
        if f.endswith(".json"):
            with open(os.path.join(d, f)) as fh:
                out[f] = scrub(json.load(fh))
    return out


def one(spock, root, seed, checks):
    S = Seed(spock, root, seed, checks)
    m = gen_model(seed)
    o = Oracle(m)
    want = o.goals()
    spec = S.write_spec(m, "g.spock")
    cases = os.path.join(S.dir, "cases")
    report, code = S.cover(spec, cases)
    reached = [k for k, g in want.items() if g[0] == "reached"]
    S.log.update(nodes=m["n"], edges=m["edges"], actions=len(m["actions"]),
                 requires=sum(len(conds_of(a)) for a in m["actions"] + m["movers"]),
                 reachable=len(o.dist), depth=o.depth,
                 fired=sum(1 for k in reached if k[0] == "action"),
                 guards_reached=sum(1 for k in reached if k[0] == "guard"),
                 short_circuit=sum(1 for g in want.values() if g[1] == "short_circuit"),
                 unreachable=sum(1 for g in want.values() if g[0] in UNREACHED),
                 constrained=int(bool(m["constraint"])),
                 map_reads=sum(1 for a in m["actions"] for r in a["requires"] for c in r if "]" in c.text),
                 movers=len(m["movers"]), tail_calls=sum(1 for a in m["actions"] if a.get("calls")),
                 calls_on_new_state=sum(1 for a in m["actions"] if a.get("flip")))
    # Action goals left the trunk (Dec 8): a report names only the actions no state takes.
    want = {k: g for k, g in want.items() if not (k[0] == "action" and g[0] == "reached")}
    if report is None:
        return S
    got = dict(all_goals(report))
    S.log["distinct"] = report.get("distinct")

    # cover: statuses, forms, lengths, traces.
    if report.get("distinct") != len(o.dist):
        S.bad("DISTINCT", f"spock {report.get('distinct')} oracle {len(o.dist)}")
    if set(got) != set(want):
        S.bad("GOALS", f"missing {sorted(set(want) - set(got))}", f"extra {sorted(set(got) - set(want))}")
    for key in sorted(set(got) & set(want), key=str):
        g, (status, form, length, pred, _) = got[key], want[key]
        if g.get("status", "reached") != status:
            S.bad("STATUS", key, f"spock {g.get('status')} oracle {status}")
            continue
        if status != "reached":
            continue
        if key[0] == "guard" and g.get("form") != form:
            S.bad("FORM", key, f"spock {g.get('form')} oracle {form}")
        trace = g.get("trace") or []
        last, why = o.replay_trace(trace)
        if why:
            S.bad("TRACE", key, why)
            continue
        if key[0] == "action":
            n_inputs = len(trace) - 1
            if trace[-1]["action"] != key[1]:
                S.bad("TRACE", key, f"ends in {trace[-1]['action']}")
        else:
            n_inputs = len(trace)  # the steps, then the probe
            probe = g.get("probe") or {}
            if probe.get("action") != key[1] or not pred(last, (probe.get("args") or [None])[0]):
                S.bad("PROBE", key, f"probe {probe} at {last} doesn't meet the goal")
        if n_inputs != length:
            S.bad("LENGTH", key, f"spock {n_inputs} inputs, oracle shortest {length}")

    if "cases" in checks:
        check_cases(S, o, want, got, cases)
    if "trap" in checks:
        check_trap(S, m, o, want)
    if "budget" in checks:
        check_budget(S, o, want, got, spec)
    if "rewrite" in checks:
        check_rewrites(S, m, report, cases)
    if "parity" in checks:
        check_parity(S, report, spec, cases)
    if "walk" in checks:
        check_walk(S, o, spec)
    return S


def check_cases(S, o, want, got, cases):
    manifest = os.path.join(cases, "goals.json")
    if not os.path.exists(manifest):
        S.bad("CASE", "no goals.json")
        return
    by_id = {g["id"]: k for k, g in got.items() if "id" in g}
    files = [f for f in os.listdir(cases) if f.endswith(".json") and f != "goals.json"]
    n_reached = sum(1 for k, g in got.items() if g.get("status", "reached") == "reached")
    if len(files) != n_reached:
        S.bad("CASE", f"{len(files)} case files for {n_reached} reached goals")
    for f in sorted(files):
        with open(os.path.join(cases, f)) as fh:
            case = json.load(fh)
        key = by_id.get(case.get("goal"))
        if key is None or f != f"{case.get('goal')}.json":
            S.bad("CASE", f, "names no goal of the run")
            continue
        status, form, length, pred, _ = want[key]
        inputs = case.get("inputs") or []
        before, why = o.replay_inputs(inputs)
        if why:
            S.bad("CASE", f, key, why)
            continue
        if len(inputs) != length:
            S.bad("CASE", f, key, f"{len(inputs)} inputs, oracle shortest {length}")
        last = inputs[-1] if inputs else {}
        if last.get("action") != key[1]:
            S.bad("CASE", f, key, f"ends in {last.get('action')}")
        elif key[0] == "guard" and (last.get("expect") != "refused" or not pred(before, last["args"][0])):
            S.bad("CASE", f, key, f"last input {last} at {before} isn't a probe of the goal")
        elif key[0] == "action" and last.get("expect") != "taken":
            S.bad("CASE", f, key, f"last input {last} isn't taken")
    S.spock_run(["cases", "check", cases], "cases-check")
    # Flip one expect in a copy: cases check must now refuse it (exit 21).
    if files:
        flipped = os.path.join(S.dir, "cases-flipped")
        shutil.rmtree(flipped, ignore_errors=True)
        shutil.copytree(cases, flipped)
        f = sorted(files)[S.seed % len(files)]
        with open(os.path.join(flipped, f)) as fh:
            case = json.load(fh)
        i = S.seed % len(case["inputs"])
        e = case["inputs"][i]["expect"]
        case["inputs"][i]["expect"] = "refused" if e == "taken" else "taken"
        with open(os.path.join(flipped, f), "w") as fh:
            json.dump(case, fh, indent=2)
        code, out, err = S.spock_run(["cases", "check", flipped], "cases-check-flipped", want=(21,))


def goal_text(o, key):
    """The goal as a Spock Bool over self and d (unique cause), for a trap invariant: over
    every path the goal can be met on, one for each caller of a mover."""
    alts = []
    for (inner, outer, conds, _), b in zip(o.paths, o.writes):
        if key[0] == "action":
            if inner == key[1]:
                en = " && ".join(c.pos for _, _, c in conds)
                con = o.m.get("constraint")
                if con:
                    # A step is a witness only if its successor is in the constraints: the
                    # constraint read on `State { ..self, at: d, b: <the write> }`. A stutter
                    # (same at and b) always is.
                    after = con.text.replace("self.b", "(__B__)").replace("self.at", "d")
                    after = after.replace("__B__", b)
                    stutter = f"(d == self.at && ({b}) == self.b)"
                    en = f"({en}) && ({stutter} || ({after}))"
                alts.append(en)
        elif any((own, k) == (key[1], (key[2], key[3])) for own, k, _ in conds):
            alts.append(" && ".join(c.neg if (own, k) == (key[1], (key[2], key[3])) else c.pos
                                    for own, k, c in conds))
    return " || ".join(f"({a})" for a in alts) or "false"


def trap_body(m, o, key):
    """`!(exists d { goal })`, at the states the constraints let in only: a goal is looked for at
    the states the search expands (RFD0016), while an invariant is also checked at a state the
    constraints exclude (RFD0001), so the trap leaves those out."""
    n = m["n"]
    body = f"!(exists d in 0..={n - 1} {{ {goal_text(o, key)} }})"
    if m.get("constraint"):
        body = f"!({m['constraint'].text}) || {body}"
    return body


def check_trap(S, m, o, want):
    n = m["n"]
    unreachable = [k for k, g in want.items() if g[0] in UNREACHED]
    invs = [(f"t{i}", trap_body(m, o, k)) for i, k in enumerate(unreachable)]
    if invs:
        spec = S.write_spec(m, "trap.spock", invs)
        S.spock_run(["check", spec, "--model", "trap", "--no-cache", "--workers", "1"], "trap-unreachable")
    # One reached unique-cause goal: its trap must fail at the witness's depth.
    uc = sorted((k for k, g in want.items() if g[0] == "reached" and g[1] != "short_circuit"), key=str)
    if uc:
        k = uc[S.seed % len(uc)]
        spec = S.write_spec(m, "trap-reached.spock",
                            [("t", trap_body(m, o, k))])
        code, out, err = S.spock_run(["check", spec, "--model", "trap", "--no-cache", "--workers", "1",
                                      "--json"], "trap-reached", want=(12,))
        try:
            states = len(json.loads(out)["trace"])
        except (ValueError, KeyError, TypeError):
            S.bad("TRAP", k, "no counterexample in the JSON")
            return
        # The violating state is the goal's state: as many states as the goal has inputs
        # (a guard's steps and its probe; an action's steps before its own).
        if states != want[k][2]:
            S.bad("TRAP", k, f"violated after {states} states, oracle {want[k][2]}")


def check_budget(S, o, want, got, spec):
    rng = random.Random(S.seed * 7 + 1)
    if len(o.dist) < 4:
        return
    budget = rng.randrange(1, len(o.dist) - 1)
    rep, code = S.cover(spec, extra=["--max-distinct", str(budget)], name="budget", want=(0, 20))
    S.log["budget"] = budget
    if rep is None:
        return
    for key, g in all_goals(rep):
        status = g.get("status", "reached")
        full = got.get(key)
        length = want[key][4] if key in want else None
        if status in UNREACHED:
            S.bad("BUDGET", key, f"called unreachable after a search cut at {budget}")
        elif status == "reached":
            if full is None or full.get("trace") != g.get("trace") or full.get("probe") != g.get("probe"):
                S.bad("BUDGET", key, f"witness at budget {budget} differs from the full search's")
            elif g.get("form", "unique_cause") != "unique_cause":
                S.bad("BUDGET", key, f"form {g.get('form')} given by a search cut at {budget}")
        elif status == "budget_exhausted":
            d = g.get("searched_depth")
            if not isinstance(d, int):
                S.bad("BUDGET", key, f"budget_exhausted without searched_depth: {d}")
            elif length is not None and length <= d:
                S.bad("BUDGET", key, f"searched_depth {d} but the oracle has a witness of {length} inputs")


def rewrites(m, rng):
    """Harmless rewrites: (name, spec text, whether the cases' inputs must stay identical).
    Reordering items and `next`'s branches are redteam/rewrite.py's R2 and R9; the helper
    and the always-true require are this model's own (the oracle knows the require's
    goal, which `require true` wouldn't exercise)."""
    out = []
    spec = rewrite.Closure({"g.spock": render(m)}, "g.spock")
    ctx = {"reserved": set(), "keys": set(), "model": "g"}
    for name, rule, same in (("reorder-items", rewrite.r2_reorder_items, True),
                             ("reorder-next", rewrite.r9_reorder_next, False)):
        r = rule(spec, rng, ctx)
        if r is not None:
            out.append((name, r.closure.files["g.spock"], same))
    r = copy.deepcopy(m)
    r["helper"] = True
    out.append(("helper", render(r), True))
    r = copy.deepcopy(m)
    called = {x.get("calls") for x in r["actions"] if not x.get("flip")}
    pool = r["actions"] + [mv for mv in r["movers"] if mv["name"] in called]
    a = pool[rng.randrange(len(pool))]
    a["requires"].insert(rng.randrange(len(a["requires"]) + 1), [always_pred(rng, m["n"])])
    out.append(("insert-require", render(r), True))
    return out


def check_rewrites(S, m, report, cases):
    rng = random.Random(S.seed * 7 + 2)
    base = {k: g for k, g in all_goals(report)}
    base_cases = read_cases(cases)
    for name, text, same_inputs in rewrites(m, rng):
        spec = os.path.join(S.dir, f"{name}.spock")
        with open(spec, "w") as f:
            f.write(text)
        cdir = os.path.join(S.dir, f"cases-{name}")
        rep, _ = S.cover(spec, cdir, name=name)
        if rep is None:
            continue
        now = {k: g for k, g in all_goals(rep)}
        if name == "insert-require":
            # The inserted require's own goal is new, and later requires of that action
            # shift by one; every other goal keeps its id. Match goals by id and text.
            ids_now = {g.get("id") for g in now.values()}
            for k, g in base.items():
                if g.get("id") not in ids_now:
                    S.bad("REWRITE", name, k, f"goal id {g['id']} is gone")
            if len(now) != len(base) + 1:
                S.bad("REWRITE", name, f"{len(now)} goals, wanted {len(base) + 1}")
        else:
            for k, g in base.items():
                h = now.get(k)
                if h is None or h.get("id") != g.get("id"):
                    S.bad("REWRITE", name, k, f"id {g.get('id')} -> {h and h.get('id')}")
                elif h.get("status") != g.get("status") or len(h.get("trace") or []) != len(g.get("trace") or []):
                    S.bad("REWRITE", name, k, "status or witness length changed")
        if same_inputs:
            now_cases = read_cases(cdir)
            for f, c in base_cases.items():
                if f == "goals.json":
                    continue
                if f not in now_cases:
                    S.bad("REWRITE", name, f, "case file gone")
                elif now_cases[f].get("inputs") != c.get("inputs"):
                    S.bad("REWRITE", name, f, "case inputs changed")


PARITY = [("workers3", {}, 3), ("vm", {"SPOCK_VM": "1"}, 1), ("plain-seen", {"SPOCK_PACK": "0"}, 1)]


def check_parity(S, report, spec, cases):
    base, base_cases = scrub(report), read_cases(cases)
    for name, env, workers in PARITY:
        cdir = os.path.join(S.dir, f"cases-{name}")
        rep, _ = S.cover(spec, cdir, env=env, name=name, workers=workers)
        if rep is None:
            continue
        if scrub(rep) != base:
            diff = [k for k in set(base) | set(scrub(rep)) if base.get(k) != scrub(rep).get(k)]
            S.bad("PARITY", name, f"JSON differs in {sorted(diff)}")
        if read_cases(cdir) != base_cases:
            S.bad("PARITY", name, "case files differ")


def check_walk(S, o, spec):
    if o.m.get("constraint"):
        # walk and reach refuse constraints (F0003): exit 150 with a typed refusal.
        for cmd in (["walk", spec, "--seed", "0", "--json"], ["reach", spec, "--inputs", os.devnull, "--json"]):
            code, out, err = S.spock_run(cmd, cmd[0] + "-constrained", want=(150,))
            try:
                if json.loads(out)["refused"]["kind"] != "constraints":
                    S.bad("WALK", cmd[0], "refused, but not for its constraints")
            except (ValueError, KeyError, TypeError):
                if cmd[0] == "walk":
                    S.bad("WALK", cmd[0], "no typed refusal for a model with constraints")
        return
    walks = []
    for _ in range(2):
        code, out, err = S.spock_run(["walk", spec, "--model", "g", "--seed", str(S.seed), "--steps", "40",
                                      "--json"], "walk")
        try:
            walks.append(json.loads(out))
        except ValueError:
            return
    if walks[0]["trace"] != walks[1]["trace"]:
        S.bad("WALK", "the same seed gave two walks")
    trace = walks[0]["trace"]
    S.log["walk"] = len(trace) - 1
    _, why = o.replay_trace(trace)
    if why:
        S.bad("WALK", why)
        return
    inputs = [{"action": t["action"], "args": t["args"]} for t in trace[1:]]
    path = os.path.join(S.dir, "walk.json")
    with open(path, "w") as f:
        json.dump(inputs, f)
    code, out, err = S.spock_run(["reach", spec, "--model", "g", "--inputs", path, "--json"], "reach")
    try:
        rep = json.loads(out)
    except ValueError:
        return
    paths = rep.get("paths") or []
    if len(paths) != len(inputs) + 1:
        S.bad("REACH", f"{len(paths)} places for {len(inputs)} inputs")
        return
    for i, p in enumerate(paths):
        if p is None:
            S.bad("REACH", i, "no path after a complete search")
            continue
        last, why = o.replay_trace(p)
        if why:
            S.bad("REACH", i, why)
            continue
        if not o.replays_from(inputs[i:], last):
            S.bad("REACH", i, f"the rest of the walk doesn't replay from {last}")
        best = min(d for s, d in o.dist.items() if o.replays_from(inputs[i:], s))
        if len(p) - 1 != best:
            S.bad("REACH", i, f"path of {len(p) - 1} steps, oracle shortest {best}")


def guarded(spock, root, seed, checks):
    """A bug in this script is a finding too, of its own kind, not a crash of the run."""
    try:
        return one(spock, root, seed, checks)
    except Exception as e:  # noqa: BLE001
        S = Seed.__new__(Seed)
        S.seed, S.findings, S.log = seed, [("HARNESS", f"{type(e).__name__}: {e}")], {"seed": seed}
        S.dir = os.path.join(root, f"seed-{seed}")
        return S


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("lo", type=int)
    ap.add_argument("hi", type=int)
    ap.add_argument("--jobs", type=int, default=1)
    ap.add_argument("--checks", default=",".join(CHECKS), help=f"subset of {','.join(CHECKS)}")
    ap.add_argument("--summary", action="store_true", help="print the exploration totals at the end")
    ap.add_argument("--keep", action="store_true", help="keep every seed's files, not only failing ones")
    add_common_args(ap, "graph_fuzz")
    a = ap.parse_args()
    checks = set(a.checks.split(","))
    isolate_cache()
    root = out_dir("graph_fuzz", a.out)
    logf = open(os.path.join(root, "log.jsonl"), "w")
    totals, bad = {}, 0
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for S in pool.map(lambda s: guarded(a.spock, root, s, checks), range(a.lo, a.hi)):
            S.log["findings"] = len(S.findings)
            logf.write(json.dumps(S.log) + "\n")
            logf.flush()
            for k, v in S.log.items():
                if isinstance(v, int) and k != "seed":
                    totals[k] = totals.get(k, 0) + v
            for f in S.findings:
                print(S.seed, *f, flush=True)
            bad += bool(S.findings)
            if not S.findings and not a.keep:
                shutil.rmtree(S.dir, ignore_errors=True)
    if a.summary:
        print(json.dumps({"seeds": a.hi - a.lo, "failing_seeds": bad, **totals}), flush=True)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
