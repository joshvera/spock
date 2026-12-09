#!/usr/bin/env python3
"""Known-answer walks against goals (F0001 `check --cover guards --walk-seeds`): each walk's
claims checked against graph_fuzz's Python oracle, which shares no code with spock.

Per seed, graph_fuzz's model (redteam/testgen/graph_fuzz.py: actions, movers, requires whose
goals the oracle knows), sometimes with a trap invariant on a reachable state, walked with
seeds 0..K in four ways: `--walk-seeds` (full reports), `--walk-brief`, `SPOCK_GATES=0` and
`SPOCK_VM=1`; and `spock walk --uniform` for the walked states. It checks:

- SAME: every way takes the same actions, and reports the same `reached` and outcome; the
  states are `spock walk --uniform`'s, whose taken actions are the same.
- STEP: each walked step is a step of the model, and each `offered` list is the oracle's:
  every action enabled at that state, with its number of moves.
- STOP: `stopped` is `no_moves` exactly when nothing is enabled at the last state, else the
  step limit; with the trap, the walk stops `violated` at its first state that breaks it.
- REACHED: a goal is credited exactly when the walk visits a state where it holds (in its
  reported form: unique cause, or short circuit) for some argument; a full report's witness
  for a credited goal is a prefix of the walk that ends where the goal holds with its probe.

usage: walk_oracle.py FROM TO [--walks K] [--jobs N] [--spock BIN] [--out DIR]"""
import argparse, concurrent.futures as cf, json, os, random, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, ".."))
sys.path.insert(0, os.path.join(HERE, "..", "testgen"))
from common import add_common_args, isolate_cache, out_dir, panicked  # noqa: E402
import graph_fuzz as G  # noqa: E402

TIMEOUT = 120


class Seed:
    def __init__(self, spock, root, seed):
        self.spock, self.seed = spock, seed
        self.dir = os.path.join(root, f"seed-{seed}")
        os.makedirs(self.dir, exist_ok=True)
        self.found = []

    def bad(self, kind, *detail):
        self.found.append(f"seed {self.seed} {kind}: " + " ".join(str(x) for x in detail))

    def run(self, args, env=None):
        e = dict(os.environ)
        e.update(env or {})
        try:
            p = subprocess.run([self.spock, *args], capture_output=True, text=True, timeout=TIMEOUT, env=e)
        except subprocess.TimeoutExpired:
            self.bad("TIMEOUT", " ".join(args))
            return None, None
        if panicked(p.stderr):
            self.bad("PANIC", " ".join(args), p.stderr[-400:])
        return p.returncode, p.stdout


def lines(out):
    res = []
    for ln in (out or "").splitlines():
        try:
            res.append(json.loads(ln))
        except ValueError:
            pass
    return res


def holds(o, key, form, s):
    """Whether goal `key` holds at state s for some argument, in `form`."""
    pred_uc, pred_sc = o._forms[key]
    pred = pred_uc if form == "unique_cause" else pred_sc
    return any(pred(s, d) for d in range(o.n))


def forms(o):
    """{key: (unique-cause pred, short-circuit pred)} of every guard goal, as graph_fuzz's
    Oracle.goals builds them."""
    out = {}
    named, owners = o.owners()
    for owner in owners:
        keys = []
        for p in o.paths:
            for ow, k, _ in p[2]:
                if ow == owner and k not in keys:
                    keys.append(k)
        for key in keys:
            def form(s, d, short, owner=owner, key=key):
                for p in o.paths:
                    conds = p[2]
                    hits = [i for i, (ow, k, _) in enumerate(conds) if (ow, k) == (owner, key)]
                    if not hits:
                        continue
                    i = hits[0]
                    rest = conds[:i] if short else conds[:i] + conds[i + 1:]
                    if conds[i][2](s[0], s[1], d) is False and \
                            all(c(s[0], s[1], d) is True for _, _, c in rest):
                        return True
                return False
            out[("guard", owner, key[0], key[1])] = (lambda s, d, f=form: f(s, d, False),
                                                     lambda s, d, f=form: f(s, d, True))
    return out


def offered(o, s):
    """{action name: moves}: the oracle's enabled actions at s, each with its distinct
    arguments."""
    out = {}
    # A walk names a step by the innermost action, as a trace does: a mover a caller
    # tail-calls on `self`.
    for name in sorted({p[0] for p in o.paths}):
        # Stutters are never picked: a stutter is no input (F0003).
        k = sum(1 for d in range(o.n) if any(o.path_enabled(p, s, d) and (d, bool(p[3](s[0], s[1], d))) != s
                                             for p in o.paths if p[0] == name))
        if k:
            out[name] = k
    return out


def one(spock, root, seed, walks):
    S = Seed(spock, root, seed)
    m = G.gen_model(seed)
    if m.get("constraint"):
        return S.found, {"seed": seed, "skipped": "constraints"}
    o = G.Oracle(m)
    o._goals = o.goals()
    o._forms = forms(o)
    r = random.Random(seed)
    trap = None
    invariants = ()
    if r.random() < 0.5:
        deep = [s for s, dd in o.dist.items() if dd >= 2]
        if deep:
            trap = r.choice(deep)
            invariants = (("trap", f"!(self.at == {trap[0]} && self.b == {'true' if trap[1] else 'false'})"),)
    # Model `trap` adds the invariant to `g`; the walks walk it, and the goals' ids come from
    # `g`, whose plain cover report a broken invariant doesn't stop.
    text = G.render(m, invariants=invariants)
    walked_model = "trap" if trap else "g"
    spec = os.path.join(S.dir, "g.spock")
    open(spec, "w").write(text)
    rng = f"0..{walks}"
    base = ["check", spec, "--model", walked_model, "--cover", "guards", "--json", "--walk-seeds", rng]
    runs = {}
    for name, extra, env in [("full", [], None), ("brief", ["--walk-brief"], None),
                             ("nogates", ["--walk-brief"], {"SPOCK_GATES": "0"}),
                             ("vm", ["--walk-brief"], {"SPOCK_VM": "1"})]:
        code, out = S.run(base + extra, env)
        runs[name] = lines(out)
        if len(runs[name]) != walks:
            S.bad("EXIT", name, code, f"{len(runs[name])} walk lines for {walks}", (out or "")[-300:])
            return S.found, {"seed": seed}
    # The cover report's goals: id -> (key, form).
    code, out = S.run(["check", spec, "--model", "g", "--cover", "guards", "--json"])
    rep = lines(out)
    ids = {}
    if rep and "coverage" in rep[-1]:
        for g in rep[-1]["coverage"].get("guards", []):
            ids[g["id"]] = (G.goal_key(g, "guard"), g.get("form"), g.get("status"))
    stats = {"seed": seed, "walks": walks, "steps": 0, "credited": 0, "violated": 0}
    for i in range(walks):
        full, brief = runs["full"][i], runs["brief"][i]
        if trap:
            # Ids are the walked model's: a model's settings are part of them.
            ids = {g["id"]: (G.goal_key(g, "guard"), g.get("form"), g.get("status"))
                   for g in full.get("coverage", {}).get("guards", [])}
        for name in ("nogates", "vm"):
            if runs[name][i] != brief:
                S.bad("SAME", name, "walk", i, json.dumps(runs[name][i])[:300], "vs", json.dumps(brief)[:300])
        if full.get("walk", {}).get("steps") != brief.get("walk", {}).get("steps"):
            S.bad("SAME", "brief vs full walk", i)
        reached = set(brief.get("reached") or [])
        full_reached = {g["id"] for g in full.get("coverage", {}).get("guards", []) if g.get("status") == "reached"}
        if full_reached != reached:
            S.bad("SAME", "walk", i, "full credits", sorted(full_reached - reached), "brief", sorted(reached - full_reached))
        code, out = S.run(["walk", spec, "--model", walked_model, "--seed", str(i), "--uniform", "--json"])
        try:
            w = json.loads(out)
        except (ValueError, TypeError):
            if trap is None:
                S.bad("WALK", "spock walk", i, code, (out or "")[-200:])
            continue
        trace = w["trace"]
        taken = [t["action"] for t in trace[1:]]
        steps = brief["walk"]["steps"]
        if taken != [st["taken"] for st in steps if st.get("taken")]:
            S.bad("SAME", "walk", i, "spock walk takes", taken, "check takes", [st.get("taken") for st in steps])
            continue
        states = [(t["state"]["at"], t["state"]["b"]) for t in trace]
        stats["steps"] += len(states) - 1
        # STEP: steps and offers.
        for k, st in enumerate(steps):
            if k >= len(states):
                break
            want = offered(o, states[k])
            got = {x["action"]: x["moves"] for x in st.get("offered", [])}
            if got != want:
                S.bad("STEP", "walk", i, "step", k, "at", states[k], "offered", got, "want", want)
                break
        for k in range(1, len(states)):
            a = trace[k]
            if not o.enabled(a["action"], states[k - 1], a["args"][0]) or \
                    o.step(a["action"], states[k - 1], a["args"][0]) != states[k]:
                S.bad("STEP", "walk", i, "step", k, "is no step of the model")
        # STOP.
        outcome = brief.get("outcome", {}).get("kind")
        stopped = brief["walk"].get("stopped")
        first_bad = next((k for k, s in enumerate(states) if s == trap), None)
        if first_bad is not None:
            stats["violated"] += 1
            if outcome != "violated" and stopped != "violated":
                S.bad("STOP", "walk", i, "visits the trap at", first_bad, "but outcome", outcome, "stopped", stopped)
            if len(states) - 1 != first_bad:
                S.bad("STOP", "walk", i, "goes on past the trap at", first_bad, "to", len(states) - 1)
            walked = states[:first_bad]  # goals at the violating state are not credited
        else:
            if outcome not in ("ok", None):
                S.bad("STOP", "walk", i, "outcome", outcome, "without visiting the trap")
            last_moves = offered(o, states[-1])
            if stopped == "no_moves" and last_moves:
                S.bad("STOP", "walk", i, "no_moves but", last_moves)
            if stopped != "no_moves" and not last_moves:
                S.bad("STOP", "walk", i, "stopped", stopped, "with no moves")
            walked = states
        # REACHED.
        stats["credited"] += len(reached)
        # The form the walk itself reports for a goal it credits; known since the Dec 8 review:
        # a walk may credit a goal's id in a weaker form than the full search's.
        walk_form = {g["id"]: g.get("form") for g in full.get("coverage", {}).get("guards", [])
                     if g.get("status") == "reached"}
        for gid, (key, form, status) in ids.items():
            if gid in walk_form and walk_form[gid] != form:
                stats["weaker_form"] = stats.get("weaker_form", 0) + 1
                form = walk_form[gid]
            if key not in o._forms:
                continue
            uc = any(holds(o, key, "unique_cause", s) for s in walked)
            sc = any(holds(o, key, "short_circuit", s) for s in walked)
            want = uc if form == "unique_cause" else sc
            if (gid in reached) != want:
                S.bad("REACHED", "walk", i, gid, key, form, "credited" if gid in reached else "not credited",
                      "unique-cause holds" if uc else ("only short-circuit holds" if sc else "holds nowhere"))
        unknown = reached - set(ids)
        if unknown:
            S.bad("REACHED", "walk", i, "credits ids the cover report lacks", sorted(unknown))
        for g in full.get("coverage", {}).get("guards", []):
            if g.get("status") != "reached" or "trace" not in g:
                continue
            wt = [(t["state"]["at"], t["state"]["b"]) for t in g["trace"]]
            if wt != walked[:len(wt)]:
                S.bad("REACHED", "walk", i, g["id"], "witness is not a prefix of the walk")
                continue
            key = G.goal_key(g, "guard")
            pr = g.get("probe")
            if key in o._forms and pr:
                f = o._forms[key][0 if g.get("form") == "unique_cause" else 1]
                if not f(wt[-1], pr["args"][0]):
                    S.bad("REACHED", "walk", i, g["id"], key, g.get("form"), "doesn't hold at the witness's end",
                          wt[-1], "with", pr)
    if not S.found:
        import shutil
        shutil.rmtree(S.dir, ignore_errors=True)
    return S.found, stats


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("start", type=int)
    ap.add_argument("end", type=int)
    ap.add_argument("--walks", type=int, default=10)
    ap.add_argument("--jobs", type=int, default=4)
    add_common_args(ap, "walk_oracle")
    a = ap.parse_args()
    isolate_cache()
    root = out_dir("walk_oracle", a.out)
    tot = {"seeds": 0, "walks": 0, "steps": 0, "credited": 0, "violated": 0, "skipped": 0, "weaker_form": 0}
    found = []
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        for f, st in ex.map(lambda s: one(a.spock, root, s, a.walks), range(a.start, a.end)):
            found += f
            tot["seeds"] += 1
            if "skipped" in st:
                tot["skipped"] += 1
            for k in ("walks", "steps", "credited", "violated", "weaker_form"):
                tot[k] += st.get(k, 0)
            for line in f:
                print(line, flush=True)
    tot["findings"] = len(found)
    print(json.dumps(tot))
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
