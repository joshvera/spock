#!/usr/bin/env python3
"""Known-answer traces (RFD0008): `spock trace` against the reference semantics, written apart
from the engine over random graph models whose every step Python knows.

Each seed builds a model over `State { at: 0..=N-1, b: Bool }` with one or two initial
states and 2 to 4 actions `a<k>(self, d)` that move `at` to `d`, each with an edge set
(sometimes self-loops, which look like stutters), a post value of `b`, maybe a test of
`self.b`, some of them `hidden`, and maybe an invariant and a step property. Its traces are
walks of the model (hidden steps left out), shown partly (`at`, `b`, both or neither; the
action named or not; the argument given or `null`), then sometimes mutated (a value changed,
a line dropped, two swapped, a line added), and sometimes given refused inputs.

The oracle is RFD0008's reference semantics: layers of states, each closed under hidden
steps and checked, then stepped by the next line. Per trace it compares:

- BATCH: `spock trace --json`'s outcome kind and `matched` (and, with `--strict`, each
  refusal's verdict, `enabled` and `candidates`).
- DEPTH: `--depth-first` gives the same kind (without --strict, which it refuses).
- SESSION: the same lines pushed to `spock trace --session`, with `peek`s, `peeks`,
  `enabled`s, `enableds` and `mark`/`rewind` of random probes between them, which must
  answer as the oracle says and change nothing; `finish` gives the batch verdict; after a
  `reset` the same lines give the same answers.

usage: trace_oracle.py FROM TO [--jobs N] [--spock BIN] [--out DIR] [--checks batch,depth,session]"""
import argparse, concurrent.futures as cf, json, os, random, subprocess, sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import add_common_args, isolate_cache, out_dir, panicked  # noqa: E402

CHECKS = ["batch", "depth", "session", "logs", "product"]
TIMEOUT = 60


# ---------------------------------------------------------------------------------------
# Models: Spock text and a Python step relation, with no shared code.

def gen_model(seed):
    r = random.Random(seed)
    n = r.randint(3, 7)
    states = [(a, b) for a in range(n) for b in (False, True)]
    inits = r.sample(states, r.choice([1, 1, 2]))
    acts = []
    for k in range(r.randint(2, 4)):
        edges = set()
        for _ in range(r.randint(1, 2 * n)):
            src = r.randrange(n)
            dst = src if r.random() < 0.15 else r.randrange(n)
            edges.add((src, dst))
        acts.append({
            "name": f"a{k}",
            "edges": sorted(edges),
            # None: any b; else self.b must equal it.
            "need_b": r.choice([None, None, True, False]),
            # The post value of b: "t", "f", "same" or "flip".
            "post": r.choice(["t", "f", "same", "same", "flip"]),
            "hidden": False,
        })
    hid = r.choice([0, 0, 1, 1, 2])
    for a in r.sample(acts, min(hid, len(acts) - 1)):
        a["hidden"] = True
    inv = None
    if r.random() < 0.4:
        inv = (r.randrange(n), r.choice([True, False]))  # violated at at == X && b == B
    sp = None
    if r.random() < 0.3:
        sp = (r.randrange(n), r.randrange(n))  # violated by a step at X -> at Y
    return {"n": n, "inits": inits, "actions": acts, "inv": inv, "sp": sp}


def b_lit(v):
    return "true" if v else "false"


def render(m):
    n = m["n"]
    out = [f"struct State {{ at: 0..={n - 1}, b: Bool }}", "impl State {"]
    inits = ", ".join(f"State {{ at: {a}, b: {b_lit(b)} }}" for a, b in m["inits"])
    out.append(f"    action init() -> State {{ any {{ {inits} }} }}")
    for a in m["actions"]:
        out.append(f"    action {a['name']}(self, d: 0..={n - 1}) -> State {{")
        pairs = " || ".join(f"(self.at == {s} && d == {t})" for s, t in a["edges"])
        out.append(f"        require {pairs};")
        if a["need_b"] is not None:
            out.append(f"        require {'self.b' if a['need_b'] else '!self.b'};")
        post = {"t": "true", "f": "false", "same": "self.b", "flip": "!self.b"}[a["post"]]
        out.append(f"        State {{ at: d, b: {post} }}")
        out.append("    }")
    branches = ", ".join(f"any d: 0..={n - 1} {{ self.{a['name']}(d) }}" for a in m["actions"])
    out.append(f"    action next(self) -> State {{ any {{ {branches} }} }}")
    settings = ["init = State::init;", "next = State::next;", "deadlock = false;"]
    if m["inv"]:
        x, b = m["inv"]
        out.append(f"    fn inv(self) -> Bool {{ !(self.at == {x} && self.b == {b_lit(b)}) }}")
        settings.append("invariants = [State::inv];")
    if m["sp"]:
        x, y = m["sp"]
        out.append(f"    fn sp(self, next: State) -> Bool {{ !(self.at == {x} && next.at == {y}) }}")
        settings.append("step_properties = [State::sp];")
    hidden = [a["name"] for a in m["actions"] if a["hidden"]]
    if hidden:
        settings.append("hidden = [" + ", ".join(f"State::{h}" for h in hidden) + "];")
    out.append("}")
    out.append("model g { " + " ".join(settings) + " }")
    return "\n".join(out) + "\n"


class Model:
    def __init__(self, m):
        self.m = m
        self.n = m["n"]
        self.acts = {a["name"]: a for a in m["actions"]}

    def steps(self, s):
        """Every step from s: (action, d, t)."""
        at, b = s
        out = []
        for a in self.m["actions"]:
            if a["need_b"] is not None and b != a["need_b"]:
                continue
            for src, dst in a["edges"]:
                if src != at:
                    continue
                post = {"t": True, "f": False, "same": b, "flip": not b}[a["post"]]
                out.append((a["name"], dst, (dst, post)))
        return out

    def hidden_steps(self, s):
        return [st for st in self.steps(s) if self.acts[st[0]]["hidden"]]

    def inv_ok(self, s):
        return self.m["inv"] is None or s != self.m["inv"]

    def sp_ok(self, s, t):
        # A step property holds of stutters (RFD0001: [][P]_state): only a step that changes
        # the state is checked, a self-loop of an action included.
        return self.m["sp"] is None or s == t or (s[0], t[0]) != self.m["sp"]


# ---------------------------------------------------------------------------------------
# Lines: what a trace line saw, as JSON, and whether a step or a stutter matches it.

def seen_ok(line, t):
    st = line.get("state", {})
    if "at" in st and st["at"] != t[0]:
        return False
    if "b" in st and st["b"] != t[1]:
        return False
    return True


def step_matches(line, act, d, t):
    if not seen_ok(line, t):
        return False
    if "action" in line:
        if line["action"] != f"State::{act}":
            return False
        args = line.get("args")
        if args is not None and args[0] is not None and args[0] != d:
            return False
    return True


# ---------------------------------------------------------------------------------------
# The reference semantics (RFD0008 "Reference semantics"), for one trace.

class Ref:
    """Layers of states; `close` adds hidden-step closures, checking each state added and each
    hidden step against the invariant and step property."""

    def __init__(self, model):
        self.M = model

    def close(self, layer):
        """The closure, and the first problem found in it: None, "invariant" or "step_property"."""
        seen = set(layer)
        todo = list(layer)
        bad = set()
        for s in layer:
            if not self.M.inv_ok(s):
                bad.add("invariant")
        while todo:
            s = todo.pop()
            for act, d, t in self.M.hidden_steps(s):
                if not self.M.sp_ok(s, t):
                    bad.add("step_property")
                if t not in seen:
                    seen.add(t)
                    todo.append(t)
                    if not self.M.inv_ok(t):
                        bad.add("invariant")
        return seen, bad

    def step(self, closure, line):
        nxt, bad = set(), set()
        for s in closure:
            for act, d, t in self.M.steps(s):
                if step_matches(line, act, d, t):
                    if not self.M.sp_ok(s, t):
                        bad.add("step_property")
                    if not self.M.inv_ok(t):
                        bad.add("invariant")
                    nxt.add(t)
            if "action" not in line and seen_ok(line, s):
                # A stutter: s -> s. Step properties are of steps of next; a stutter is
                # checked as one too, which the comparison reports if spock disagrees.
                nxt.add(s)
        return nxt, bad

    def enabled(self, closure, line):
        """In how many states of `closure` a step of line's action and args exists."""
        k = 0
        for s in closure:
            if any(step_matches(line, a, d, t) for a, d, t in self.M.steps(s)):
                k += 1
        return k

    def run(self, lines):
        """The verdict: {kind, matched, kinds (every problem kind at that layer), strict: [...]}.
        `matched` counts the events matched, the initial line included."""
        first = lines[0]
        layer = {s for s in self.M.m["inits"] if seen_ok(first, s)}
        if not layer:
            return {"kind": "diverges", "matched": 0, "strict": []}
        if any(not self.M.inv_ok(s) for s in layer):
            return {"kind": "violation", "kinds": {"invariant"}, "matched": 0, "strict": []}
        self.most = 0
        matched = 1
        strict = []
        i = 1
        while True:
            closure, bad = self.close(layer)
            self.most = max(self.most, len(layer), len(closure))
            if bad:
                # A step's problem from this closure has as many events matched: either may be
                # the one reported.
                j = i
                while j < len(lines) and lines[j].get("refused"):
                    j += 1
                if j < len(lines):
                    bad = bad | self.step(closure, lines[j])[1]
                return {"kind": "violation", "kinds": bad, "matched": matched, "strict": strict}
            # Refused inputs after this point are judged in this closure.
            while i < len(lines) and lines[i].get("refused"):
                k = self.enabled(closure, lines[i])
                verdict = "failed" if k == len(closure) else ("passed" if k == 0 else "inconclusive")
                strict.append({"enabled": k, "candidates": len(closure), "verdict": verdict})
                if verdict == "failed":
                    return {"kind": "diverges", "matched": matched, "strict": strict, "refused": True}
                i += 1
            if i >= len(lines):
                if any(x["verdict"] == "inconclusive" for x in strict):
                    return {"kind": "inconclusive", "matched": matched, "strict": strict}
                return {"kind": "matches", "matched": matched, "strict": strict, "states": sum(1 for x in lines if not x.get("refused")),
                        "most": self.most}
            nxt, bad = self.step(closure, lines[i])
            if bad:
                return {"kind": "violation", "kinds": bad, "matched": matched, "strict": strict,
                        "in_step": True}
            if not nxt:
                return {"kind": "diverges", "matched": matched, "strict": strict}
            layer = nxt
            matched += 1
            i += 1

    def takes(self, pushed, line):
        """Whether a session takes `line` after `pushed` (which it took): the initial line when
        some initial state matches it; a later one when the last layer's closure and the step
        find no problem and some step matches. A layer's own closure is checked by the next
        push or by finish."""
        if not pushed:
            init = [s for s in self.M.m["inits"] if seen_ok(line, s)]
            return bool(init) and all(self.M.inv_ok(s) for s in init)
        layer = {s for s in self.M.m["inits"] if seen_ok(pushed[0], s)}
        for ln in pushed[1:] + [line]:
            closure, bad = self.close(layer)
            if bad:
                return False
            layer, bad = self.step(closure, ln)
            if bad or not layer:
                return False
        return True

    def layer_after(self, lines):
        """The closure after `lines` (none refused), or None if they don't match or violate."""
        layer = {s for s in self.M.m["inits"] if seen_ok(lines[0], s)}
        if not layer:
            return None
        for line in lines[1:]:
            closure, bad = self.close(layer)
            if bad:
                return None
            nxt, bad = self.step(closure, line)
            if bad or not nxt:
                return None
            layer = nxt
        closure, bad = self.close(layer)
        return None if bad else closure


# ---------------------------------------------------------------------------------------
# The product: the trace's reference semantics as a Spock model, judged by `spock check`.

def line_cond(line, at, b, d=None, act=None):
    """Spock text: the line matches a step of `act` with argument `d` to a state (at, b), or a
    stutter (act None) to it."""
    cs = []
    st = line.get("state", {})
    if "at" in st:
        cs.append(f"{at} == {st['at']}")
    if "b" in st:
        cs.append(f"{b} == {b_lit(st['b'])}")
    if act is None:
        if "action" in line:
            return "false"
    elif "action" in line:
        if line["action"] != f"State::{act}":
            return "false"
        args = line.get("args")
        if args and args[0] is not None:
            cs.append(f"{d} == {args[0]}")
    return " && ".join(cs) or "true"


def render_product(m, lines, checks):
    """Model `p` over State { at, b, pos }: a behavior of `p` is a behavior of the model that
    matches lines[0..=pos], plus hidden steps. `checks`: "model" keeps the model's invariant
    and step property (a stutter of the model's fields is no step of it); "done" checks only
    that pos never reaches the last line."""
    n, last = m["n"], len(lines) - 1
    out = [f"struct State {{ at: 0..={n - 1}, b: Bool, pos: 0..={last} }}", "impl State {"]
    inits = [(a, b) for a, b in m["inits"] if line_cond(lines[0], a, b) != "false"]
    first = [f"State {{ at: {a}, b: {b_lit(b)}, pos: 0 }}" for a, b in inits
             if eval_cond(lines[0], (a, b))]
    if not first:
        return None
    out.append(f"    action init() -> State {{ any {{ {', '.join(first)} }} }}")
    branches = []
    for a in m["actions"]:
        pairs = " || ".join(f"(self.at == {s} && d == {t})" for s, t in a["edges"])
        need = "" if a["need_b"] is None else f" && {'self.b' if a['need_b'] else '!self.b'}"
        post = {"t": "true", "f": "false", "same": "self.b", "flip": "!self.b"}[a["post"]]
        if a["hidden"]:
            out.append(f"    action {a['name']}_h(self, d: 0..={n - 1}) -> State {{")
            out.append(f"        require ({pairs}){need};")
            out.append(f"        State {{ at: d, b: {post}, pos: self.pos }}")
            out.append("    }")
            branches.append(f"any d: 0..={n - 1} {{ self.{a['name']}_h(d) }}")
        alts = [f"(self.pos == {j - 1} && {line_cond(lines[j], 'd', '(' + post + ')', 'd', a['name'])})"
                for j in range(1, last + 1)]
        alts = [x for x in alts if "false" not in x.split(" && ")[-1:] and x.find("&& false") < 0]
        if alts:
            out.append(f"    action {a['name']}(self, d: 0..={n - 1}) -> State {{")
            out.append(f"        require ({pairs}){need};")
            out.append(f"        require {' || '.join(alts)};")
            out.append(f"        State {{ at: d, b: {post}, pos: self.pos + 1 }}")
            out.append("    }")
            branches.append(f"any d: 0..={n - 1} {{ self.{a['name']}(d) }}")
    alts = [f"(self.pos == {j - 1} && {line_cond(lines[j], 'self.at', 'self.b')})"
            for j in range(1, last + 1) if "action" not in lines[j]]
    if alts:
        out.append("    action stutter(self) -> State {")
        out.append(f"        require {' || '.join(alts)};")
        out.append("        Self { ..self, pos: self.pos + 1 }")
        out.append("    }")
        branches.append("self.stutter()")
    if not branches:
        branches.append("self")
    out.append(f"    action next(self) -> State {{ any {{ {', '.join(branches)} }} }}")
    settings = ["init = State::init;", "next = State::next;", "deadlock = false;"]
    if checks == "model":
        if m["inv"]:
            x, b = m["inv"]
            out.append(f"    fn inv(self) -> Bool {{ !(self.at == {x} && self.b == {b_lit(b)}) }}")
            settings.append("invariants = [State::inv];")
        if m["sp"]:
            x, y = m["sp"]
            out.append(f"    fn sp(self, next: State) -> Bool {{ (self.at == next.at && self.b == next.b) "
                       f"|| !(self.at == {x} && next.at == {y}) }}")
            settings.append("step_properties = [State::sp];")
    else:
        out.append(f"    fn done(self) -> Bool {{ self.pos < {last} }}")
        settings.append("invariants = [State::done];")
    out.append("}")
    out.append("model p { " + " ".join(settings) + " }")
    return "\n".join(out) + "\n"


def eval_cond(line, s):
    return seen_ok(line, s)


def product_check(S, m, lines, want, d, t):
    """`spock check` on the product decides the trace: a violation of the model's checks is
    the trace's violation; else pos reaching the last line is a match; else it diverges."""
    if len(lines) < 2:
        return
    verdicts = {}
    for checks in ("model", "done"):
        text = render_product(m, lines, checks)
        if text is None:
            verdicts[checks] = "no-init"
            continue
        path = os.path.join(d, f"p{t}-{checks}.spock")
        open(path, "w").write(text)
        try:
            p = subprocess.run([S.spock, "check", path, "--json", "--no-cache"], capture_output=True,
                               text=True, timeout=TIMEOUT)
            got = json.loads(p.stdout.strip().splitlines()[-1])
        except Exception as e:  # noqa: BLE001
            S.bad("PRODUCT", "check failed", path, repr(e)[:200])
            return
        verdicts[checks] = got.get("outcome", {}).get("kind")
    if verdicts["model"] == "no-init":
        prod = "diverges"
    elif verdicts["model"] in ("invariant", "step_property"):
        prod = "violation"
    elif verdicts["model"] != "ok":
        S.bad("PRODUCT", "model check", verdicts["model"], d)
        return
    elif verdicts["done"] == "invariant":
        prod = "matches"
    elif verdicts["done"] == "ok":
        prod = "diverges"
    else:
        S.bad("PRODUCT", "done check", verdicts["done"], d)
        return
    if prod != want["kind"]:
        S.bad("PRODUCT", f"t{t}", "spock check on the product says", prod, "the oracle says", want["kind"],
              verdicts, d)
    return prod


# ---------------------------------------------------------------------------------------
# Several logs (RFD0008 slice 3): the reference semantics over pairs of a state and a cut.

def logs_run(M, R, logs, preds):
    """`logs`: lists of lines, each log's first what it saw of the initial state. `preds[j][i]`:
    the (log, index) pairs line i of log j follows by edges (besides its log's order). Layers
    are by events matched; the verdict is the first problem or divergence."""
    k = len(logs)
    total = sum(len(l) for l in logs)
    # Edges that order an event before itself are an error.
    succ = {}
    for j, l in enumerate(logs):
        for i in range(len(l)):
            succ.setdefault((j, i), set())
            if i + 1 < len(l):
                succ[(j, i)].add((j, i + 1))
            for p in preds[j][i]:
                succ.setdefault(p, set()).add((j, i))
    color = {}

    def cyclic(v):
        color[v] = 1
        for w in succ.get(v, ()):
            if color.get(w) == 1 or (w not in color and cyclic(w)):
                return True
        color[v] = 2
        return False
    if any(v not in color and cyclic(v) for v in list(succ)):
        return {"kind": "error", "matched": 0}

    def ready(cut, j):
        i = cut[j]
        if i >= len(logs[j]):
            return False
        return all(cut[pj] > pi for pj, pi in preds[j][i])

    init = [s for s in M.m["inits"] if all(seen_ok(l[0], s) for l in logs)]
    if not init:
        return {"kind": "diverges", "matched": 0}
    if any(not M.inv_ok(s) for s in init):
        return {"kind": "violation", "kinds": {"invariant"}, "matched": 0}
    layer = {(s, tuple([1] * k)) for s in init}
    matched = k
    while True:
        bad = set()
        closed = set()
        for s, cut in layer:
            c, b = R.close({s})
            bad |= b
            closed |= {(t, cut) for t in c}
        if matched == total:
            if bad:
                return {"kind": "violation", "kinds": bad, "matched": matched}
            return {"kind": "matches", "matched": matched}
        # A closure's problem and a step's from the same layer have the same events matched:
        # either may be the one reported.
        nxt = set()
        for s, cut in closed:
            for j in range(k):
                if not ready(cut, j):
                    continue
                line = logs[j][cut[j]]
                after, b = R.step({s}, line)
                bad |= b
                c2 = cut[:j] + (cut[j] + 1,) + cut[j + 1:]
                nxt |= {(t, c2) for t in after}
        if bad:
            return {"kind": "violation", "kinds": bad, "matched": matched, "in_step": True}
        if not nxt:
            return {"kind": "diverges", "matched": matched}
        layer = nxt
        matched += 1


def gen_logs(r, M, lines):
    """Deal a trace's lines (after the first) to 2 or 3 logs, with sends/receives edges that the
    trace's own order keeps, and sometimes one it breaks."""
    k = r.choice([2, 2, 3])
    first = lines[0]
    logs = [[dict(first) if j == 0 else {"state": dict(r.choice([first["state"], {}]))}] for j in range(k)]
    where = []
    for line in lines[1:]:
        j = r.randrange(k)
        logs[j].append(dict(line))
        where.append((j, len(logs[j]) - 1))
    preds = [[[] for _ in l] for l in logs]
    ids = 0
    for _ in range(r.randint(0, 3)):
        if len(where) < 2:
            break
        a, b = sorted(r.sample(range(len(where)), 2))
        if r.random() < 0.15:
            a, b = b, a  # an edge the trace's order breaks
        (ja, ia), (jb, ib) = where[a], where[b]
        if ja == jb:
            continue
        ids += 1
        mid = f"m{ids}"
        logs[ja][ia].setdefault("sends", []).append(mid)
        logs[jb][ib].setdefault("receives", []).append(mid)
        preds[jb][ib].append((ja, ia))
    # Vector clocks without a log's own entry (each log counts its steps from 1): a line with
    # {"n<b>": k} follows lines 1..k of log b. k is what the trace's order says, sometimes less
    # (weaker), sometimes more (an order the run didn't take).
    if r.random() < 0.5:
        seen_upto = [0] * k
        for (j, i) in where:
            if r.random() < 0.5:
                clock = {}
                for b in range(k):
                    if b == j or len(logs[b]) < 2:
                        continue
                    kk = seen_upto[b]
                    x = r.random()
                    if x < 0.2 and kk > 0:
                        kk = r.randint(0, kk - 1)
                    elif x < 0.3:
                        kk = min(len(logs[b]) - 1, kk + 1)
                    if kk > 0:
                        clock[f"n{b}"] = kk
                        preds[j][i] += [(b, q) for q in range(1, kk + 1)]
                if clock:
                    logs[j][i]["clock"] = clock
            seen_upto[j] = i
    # Close the edges transitively with each log's order: ready() reads the direct ones, and a
    # cut always covers a log's prefix, so direct ones suffice.
    return logs, preds


# ---------------------------------------------------------------------------------------
# Traces.

def show(r, act, d, t, named_p):
    line = {}
    if r.random() < named_p:
        line["action"] = f"State::{act}"
        line["args"] = [d if r.random() < 0.8 else None]
    st = {}
    k = r.random()
    if k < 0.4:
        st = {"at": t[0], "b": t[1]}
    elif k < 0.6:
        st = {"at": t[0]}
    elif k < 0.75:
        st = {"b": t[1]}
    line["state"] = st
    return line


def gen_trace(r, M):
    s = r.choice(M.m["inits"])
    first = {"state": {"at": s[0], "b": s[1]} if r.random() < 0.7 else ({"at": s[0]} if r.random() < 0.5 else {})}
    lines = [first]
    named_p = r.choice([0.0, 0.5, 0.9, 1.0])
    for _ in range(r.randint(0, 8)):
        steps = M.steps(s)
        if not steps:
            break
        act, d, t = r.choice(steps)
        if not M.acts[act]["hidden"]:
            if r.random() < 0.1:
                lines.append({"state": {"at": s[0], "b": s[1]}})  # a stutter
            lines.append(show(r, act, d, t, named_p))
        s = t
    # Mutations.
    k = r.random()
    if k < 0.15 and len(lines) > 2:
        i = r.randrange(1, len(lines))
        lines[i] = dict(lines[i])
        lines[i]["state"] = {"at": r.randrange(M.n)}
    elif k < 0.25 and len(lines) > 2:
        del lines[r.randrange(1, len(lines))]
    elif k < 0.35 and len(lines) > 3:
        i = r.randrange(1, len(lines) - 1)
        lines[i], lines[i + 1] = lines[i + 1], lines[i]
    elif k < 0.45:
        a = r.choice(M.m["actions"])
        lines.insert(r.randint(1, len(lines)), {"action": f"State::{a['name']}", "args": [r.randrange(M.n)],
                                                "state": {}})
    return lines


def add_refusals(r, M, lines):
    out = [lines[0]]
    for line in lines[1:]:
        while r.random() < 0.3:
            a = r.choice(M.m["actions"])
            out.append({"refused": True, "action": f"State::{a['name']}", "args": [r.randrange(M.n)]})
        out.append(line)
    if r.random() < 0.5:
        a = r.choice(M.m["actions"])
        out.append({"refused": True, "action": f"State::{a['name']}", "args": [r.randrange(M.n)]})
    return out


def probe(r, M):
    """A random line to peek or ask `enabled` about."""
    a = r.choice(M.m["actions"])
    line = {"action": f"State::{a['name']}", "args": [r.randrange(M.n) if r.random() < 0.85 else None]}
    if r.random() < 0.3:
        line["state"] = {"at": r.randrange(M.n)}
    return line


# ---------------------------------------------------------------------------------------
# Running spock.

class Seed:
    def __init__(self, spock, root, seed, checks):
        self.spock, self.root, self.seed, self.checks = spock, root, seed, checks
        self.found = []

    def bad(self, kind, *detail):
        self.found.append(f"seed {self.seed} {kind}: " + " ".join(str(x) for x in detail))

    def trace(self, spec, path, extra=()):
        cmd = [self.spock, "trace", spec, path, "--json", *extra]
        try:
            p = subprocess.run(cmd, capture_output=True, text=True, timeout=TIMEOUT)
        except subprocess.TimeoutExpired:
            self.bad("TIMEOUT", " ".join(cmd))
            return None, None
        if panicked(p.stderr):
            self.bad("PANIC", " ".join(cmd), p.stderr[-400:])
        try:
            return json.loads(p.stdout.strip().splitlines()[-1]), p.returncode
        except Exception:
            self.bad("NOJSON", " ".join(cmd), p.returncode, p.stdout[-300:], p.stderr[-300:])
            return None, p.returncode


EXIT = {"matches": 0, "invariant": 12, "step_property": 13, "diverges": 14, "inconclusive": 18}


def behavior_ok(M, lines, beh, kind):
    """Whether `beh`, the report's behavior, is a behavior of the model; and, for a match,
    whether its logged steps match the trace's lines in order. Returns a reason, or None."""
    if not beh:
        return "empty behavior" if kind == "matches" else None
    st = lambda e: (e["state"]["at"], e["state"]["b"])
    if st(beh[0]) not in M.m["inits"]:
        return f"first state {beh[0]['state']} is not initial"
    for prev, e in zip(beh, beh[1:]):
        s, t = st(prev), st(e)
        if e["action"] is None:
            if s != t:
                return f"a stutter changes the state: {prev} -> {e}"
            continue
        name = e["action"].split("::")[-1]
        if not any(a == name and dd == e["args"][0] and tt == t for a, dd, tt in M.steps(s)):
            return f"no step {e['action']}({e['args']}) from {s} to {t}"
    if kind == "matches":
        logged = [e for e in beh if e.get("line") is not None]
        if [e["line"] for e in logged] != list(range(1, len(lines) + 1)):
            return f"lines {[e.get('line') for e in beh]} for {len(lines)} lines"
        for e, line in zip(logged[1:], lines[1:]):
            if e["action"] is None:
                if "action" in line or not seen_ok(line, st(e)):
                    return f"line {e['line']} stutter doesn't match {line}"
            elif not step_matches(line, e["action"].split("::")[-1], e["args"][0], st(e)):
                return f"line {e['line']} {e} doesn't match {line}"
        if not seen_ok(lines[0], st(logged[0])):
            return "first line doesn't match"
    return None


def judge(S, want, got, code, what, strict, M=None, lines=None, sizes=False):
    """Compare spock's JSON report with the oracle's verdict."""
    if got is None:
        return
    kind = got.get("outcome", {}).get("kind")
    wk = want["kind"]
    if wk == "violation":
        ok = kind in want["kinds"]
    else:
        ok = kind == wk
    if not ok:
        S.bad(what, "kind", kind, "want", wk, sorted(want.get("kinds", [])), "matched", got.get("matched"),
              "want", want["matched"])
        return
    if got.get("matched") != want["matched"]:
        S.bad(what, "matched", got.get("matched"), "want", want["matched"], "kind", kind)
    if M is not None and not any(x.get("refused") for x in lines):
        why = behavior_ok(M, lines, got.get("behavior"), wk)
        if why:
            S.bad(what, "behavior:", why)
    if sizes and wk == "matches":
        if (got.get("states"), got.get("most")) != (want["states"], want["most"]):
            S.bad(what, "states/most", got.get("states"), got.get("most"), "want", want["states"], want["most"])
    if strict and wk in ("matches", "diverges", "inconclusive"):
        gs = (got.get("strict") or {}).get("probes") or []
        if len(gs) != len(want["strict"]):
            S.bad(what, "strict count", len(gs), "want", len(want["strict"]), json.dumps(got.get("strict"))[:300])
        else:
            for g, w in zip(gs, want["strict"]):
                if (g.get("verdict"), g.get("enabled"), g.get("candidates")) != (w["verdict"], w["enabled"], w["candidates"]):
                    S.bad(what, "refusal", json.dumps(g), "want", json.dumps(w))
    if code is None:
        return
    if wk == "violation":
        if code not in (12, 13):
            S.bad(what, "exit", code, "for", kind)
    elif code != EXIT.get(wk, code):
        S.bad(what, "exit", code, "want", EXIT[wk])


class Sess:
    def __init__(self, S, spec):
        self.S = S
        self.p = subprocess.Popen([S.spock, "trace", spec, "--session"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.log = []

    def ask(self, req):
        self.log.append(req)
        self.p.stdin.write(json.dumps(req) + "\n")
        self.p.stdin.flush()
        out = self.p.stdout.readline()
        if not out:
            err = self.p.stderr.read()
            raise RuntimeError(f"session died: {err[-500:]}")
        return json.loads(out)

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=10)
        except Exception:
            self.p.kill()


def session_check(S, M, R, spec, lines, want, r, path):
    """Push `lines` (none refused) with probes between; then finish; then reset and again."""
    sess = Sess(S, spec)
    try:
        for rnd in range(2):
            pushed = []
            refused_at = None
            for i, line in enumerate(lines):
                # Probes from here, which must not change anything.
                if pushed and r.random() < 0.7:
                    closure = R.layer_after(pushed)
                    if closure is not None:
                        q = probe(r, M)
                        kind = r.choice(["peek", "enabled", "peeks", "enableds", "mark"])
                        if kind == "enabled":
                            a = S_enabled(R, closure, q)
                            got = sess.ask({"enabled": q})
                            check_enabled(S, got, a, q, pushed, path)
                        elif kind == "enableds":
                            qs = [probe(r, M) for _ in range(r.randint(1, 4))]
                            got = sess.ask({"enableds": qs})
                            ans = got.get("answers") or []
                            if len(ans) != len(qs):
                                S.bad("SESSION", "enableds answers", json.dumps(got)[:300])
                            for g, qq in zip(ans, qs):
                                check_enabled(S, g, S_enabled(R, closure, qq), qq, pushed, path, "enableds")
                        elif kind == "peek":
                            took = R.takes(pushed, q)
                            got = sess.ask({"peek": q})
                            check_took(S, got, took, R, pushed, q, path, "peek")
                        elif kind == "peeks":
                            qs = [probe(r, M) for _ in range(r.randint(1, 4))]
                            got = sess.ask({"peeks": qs})
                            ans = got.get("answers") or []
                            if len(ans) != len(qs):
                                S.bad("SESSION", "peeks answers", json.dumps(got)[:300])
                            for g, qq in zip(ans, qs):
                                took = R.takes(pushed, qq)
                                check_took(S, g, took, R, pushed, qq, path, "peeks")
                        elif kind == "mark":
                            sess.ask({"mark": True})
                            branch = [probe(r, M) for _ in range(r.randint(1, 3))]
                            cur = list(pushed)
                            for qq in branch:
                                took = R.takes(cur, qq)
                                got = sess.ask({"push": qq})
                                check_took(S, got, took, R, cur, qq, path, "branch push")
                                if took:
                                    cur.append(qq)
                            sess.ask({"rewind": True})
                want_took = R.takes(pushed, line)
                got = sess.ask({"push": line})
                check_took(S, got, want_took, R, pushed, line, path, "push")
                if not want_took:
                    refused_at = i
                    break
                pushed.append(line)
            got = sess.ask({"finish": True})
            if refused_at == 0:
                pass
            elif refused_at is None:
                judge(S, want, got, None if want["kind"] != "matches" else 0, f"SESSION finish (round {rnd})", False)
            else:
                # The session is as it was before the refused line: it matches what was pushed.
                w = R.run(pushed)
                judge(S, w, got, 0 if w["kind"] == "matches" else None, f"SESSION finish after refusal (round {rnd})", False)
            sess.ask({"reset": True})
    except Exception as e:  # noqa: BLE001
        S.bad("SESSION", "error", repr(e)[:400], "log", json.dumps(sess.log[-6:])[:800], path)
    finally:
        sess.close()


def S_enabled(R, closure, q):
    k = R.enabled(closure, q)
    holds = "all" if k == len(closure) else ("none" if k == 0 else "some")
    return {"holds": holds, "enabled": k, "candidates": len(closure)}


def check_enabled(S, got, want, q, pushed, path, what="enabled"):
    o = got.get("outcome", got)
    g = {k: o.get(k) for k in ("holds", "enabled", "candidates")}
    if g != want:
        S.bad("SESSION", what, json.dumps(q), "after", len(pushed), "lines: got", json.dumps(got)[:300],
              "want", json.dumps(want), path)


def check_took(S, got, want_took, R, pushed, q, path, what):
    kind = got.get("outcome", {}).get("kind")
    if want_took and kind != "took":
        S.bad("SESSION", what, json.dumps(q), "after", len(pushed), "lines: got", json.dumps(got)[:300],
              "want took", path)
    if not want_took and kind == "took":
        w = R.run(pushed + [q])
        S.bad("SESSION", what, json.dumps(q), "after", len(pushed), "lines: took, want", w["kind"], path)


def one(spock, root, seed, checks):
    S = Seed(spock, root, seed, checks)
    m = gen_model(seed)
    M = Model(m)
    R = Ref(M)
    d = os.path.join(root, f"seed-{seed}")
    os.makedirs(d, exist_ok=True)
    spec = os.path.join(d, "g.spock")
    open(spec, "w").write(render(m))
    r = random.Random(seed * 7919 + 1)
    stats = {"seed": seed, "traces": 0, "kinds": {}}
    for t in range(6):
        lines = gen_trace(r, M)
        strict = r.random() < 0.3
        if strict:
            lines = add_refusals(r, M, lines)
        want = R.run(lines)
        stats["traces"] += 1
        stats["kinds"][want["kind"]] = stats["kinds"].get(want["kind"], 0) + 1
        path = os.path.join(d, f"t{t}.jsonl")
        open(path, "w").write("".join(json.dumps(x) + "\n" for x in lines))
        if "product" in checks and not strict:
            product_check(S, m, lines, want, d, t)
        if "batch" in checks:
            got, code = S.trace(spec, path, ["--strict"] if strict else [])
            judge(S, want, got, code, f"BATCH {path}", strict, M, lines, sizes=True)
        if "depth" in checks and not strict:
            got, code = S.trace(spec, path, ["--depth-first"])
            judge(S, want, got, code, f"DEPTH {path}", False, M, lines)
        if "session" in checks and not strict:
            session_check(S, M, R, spec, lines, want, r, path)
    if "logs" in checks:
        for t in range(4):
            lines = gen_trace(r, M)
            if len(lines) < 3:
                continue
            logs, preds = gen_logs(r, M, lines)
            want = logs_run(M, R, logs, preds)
            stats["traces"] += 1
            stats["kinds"]["logs-" + want["kind"]] = stats["kinds"].get("logs-" + want["kind"], 0) + 1
            args = []
            for j, l in enumerate(logs):
                lp = os.path.join(d, f"l{t}-{j}.jsonl")
                open(lp, "w").write("".join(json.dumps(x) + "\n" for x in l))
                args += ["--log", f"n{j}={lp}"]
            for extra in ([], ["--depth-first"]):
                cmd = [spock, "trace", spec, *args, "--json", *extra]
                try:
                    p = subprocess.run(cmd, capture_output=True, text=True, timeout=TIMEOUT)
                except subprocess.TimeoutExpired:
                    S.bad("TIMEOUT", " ".join(cmd))
                    continue
                if panicked(p.stderr):
                    S.bad("PANIC", " ".join(cmd), p.stderr[-400:])
                try:
                    got = json.loads(p.stdout.strip().splitlines()[-1])
                except Exception:
                    S.bad("NOJSON", " ".join(cmd), p.returncode, p.stdout[-300:], p.stderr[-300:])
                    continue
                judge(S, want, got, p.returncode, f"LOGS{' depth' if extra else ''} {' '.join(args)}", False)
    if not S.found:
        import shutil
        shutil.rmtree(d, ignore_errors=True)
    return S.found, stats


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("start", type=int)
    ap.add_argument("end", type=int)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--checks", default=",".join(CHECKS))
    add_common_args(ap, "trace_oracle")
    a = ap.parse_args()
    isolate_cache()
    root = out_dir("trace_oracle", a.out)
    checks = set(a.checks.split(","))
    total, kinds, found = 0, {}, []
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        for f, st in ex.map(lambda s: one(a.spock, root, s, checks), range(a.start, a.end)):
            found += f
            total += st["traces"]
            for k, v in st["kinds"].items():
                kinds[k] = kinds.get(k, 0) + v
            for line in f:
                print(line, flush=True)
    print(json.dumps({"seeds": a.end - a.start, "traces": total, "verdicts": kinds, "findings": len(found)}))
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
